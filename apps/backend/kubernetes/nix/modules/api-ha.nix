{ config, lib, pkgs, site, node, ... }:
let
  virtual = site.cluster.apiVirtualIP or null;
  servers = lib.sort (a: b: a.name < b.name)
    (lib.filter (peer: lib.elem "control-plane" peer.roles) site.nodes);
  enabled = virtual != null && lib.elem "control-plane" node.roles;
  position = lib.lists.findFirstIndex (peer: peer.name == node.name) 0 servers;
  bootstrap = lib.findFirst (peer: peer.name == site.cluster.bootstrapNode) null servers;
  healthCheck = pkgs.writeShellScript "flow-like-api-ready" ''
    # Check this server with its runtime admin credentials, independently of the VIP.
    exec ${pkgs.coreutils}/bin/timeout 3s \
      ${config.services.k3s.package}/bin/k3s kubectl \
      --kubeconfig=/etc/rancher/k3s/k3s.yaml \
      --server=https://127.0.0.1:6443 --request-timeout=2s \
      get --raw=/readyz >/dev/null 2>&1
  '';
in
lib.mkIf enabled {
  assertions = [
    {
      assertion = lib.elem (lib.length servers) [ 3 5 ];
      message = "cluster.apiVirtualIP requires three or five control-plane nodes.";
    }
    {
      assertion = builtins.isInt virtual.routerId && virtual.routerId >= 1 && virtual.routerId <= 255;
      message = "Choose an explicit cluster.apiVirtualIP.routerId from 1 through 255, unique on this LAN.";
    }
    {
      assertion = !(lib.elem virtual.address ((map (peer: peer.ipv4) site.nodes)
        ++ [ site.network.gateway ] ++ site.network.dnsServers));
      message = "The API virtual IP must be reserved separately from nodes, gateway and upstream DNS.";
    }
    {
      assertion = bootstrap != null && lib.elem site.cluster.apiServer [
        "https://${bootstrap.ipv4}:6443" "https://${virtual.address}:6443"
      ];
      message = "Stage API failover with apiServer at the bootstrap IP, then select the tested virtual IP.";
    }
  ];

  # Stage the certificate SAN before moving clients or joining nodes to the VIP.
  services.k3s.extraFlags = lib.optional
    (site.cluster.apiServer != "https://${virtual.address}:6443")
    "--tls-san=${virtual.address}";

  services.keepalived = {
    enable = true;
    enableScriptSecurity = true;
    # k3s.nix already accepts peer traffic only from declared node IPs on this NIC.
    openFirewall = false;
    vrrpScripts.k3s-ready = {
      script = toString healthCheck;
      user = "root";
      group = "root";
      interval = 2;
      timeout = 4;
      rise = 2;
      fall = 2;
      # Zero weight makes failed readiness withdraw the address instead of merely
      # reducing election priority. Start in failure until readiness is observed.
      weight = 0;
      extraConfig = "init_fail";
    };
    vrrpInstances.flow-like-api = {
      interface = node.interface;
      state = "BACKUP";
      noPreempt = true;
      priority = 150 - 10 * position;
      virtualRouterId = virtual.routerId;
      unicastSrcIp = node.ipv4;
      unicastPeers = map (peer: peer.ipv4) (lib.filter (peer: peer.name != node.name) servers);
      virtualIps = [{ addr = "${virtual.address}/32"; dev = node.interface; }];
      trackScripts = [ "k3s-ready" ];
      extraConfig = ''
        advert_int 1
        check_unicast_src
        unicast_fault_no_peer
      '';
    };
  };
}
