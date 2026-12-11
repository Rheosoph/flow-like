{ lib, pkgs, site, node, ... }:
let
  isServer = lib.elem "control-plane" node.roles;
  isWorker = lib.elem "worker" node.roles;
  enabled = isServer || isWorker;
  bootstrap = node.name == site.cluster.bootstrapNode;
  peers = lib.filter (peer: lib.any (role: lib.elem role peer.roles) [ "control-plane" "worker" ]) site.nodes;
  endpoint = builtins.match "https://([A-Za-z0-9.-]+):6443" site.cluster.apiServer;
  # Kept out of the scheduler's allocatable, so Pods cannot be packed onto the
  # CPU and memory that the OS, K3s and (on servers) etcd and the API server use.
  reserved = if isServer then {
    system = "cpu=250m,memory=512Mi";
    kube = "cpu=250m,memory=768Mi";
  } else {
    system = "cpu=200m,memory=384Mi";
    kube = "cpu=100m,memory=256Mi";
  };
  gvisor = pkgs.callPackage ./gvisor-package.nix { };
  runscConfig = pkgs.writeText "flow-like-runsc.toml" ''
    binary_name = "${gvisor}/bin/runsc"
    [runsc_config]
      platform = "systrap"
      systemd-cgroup = "true"
  '';
  containerdTemplate = ''
    {{ template "base" . }}
    [plugins."io.containerd.cri.v1.runtime".containerd.runtimes.runsc]
      runtime_type = "io.containerd.runsc.v1"
    [plugins."io.containerd.cri.v1.runtime".containerd.runtimes.runsc.options]
      TypeUrl = "io.containerd.runsc.v1.options"
      ConfigPath = "${runscConfig}"
      SystemdCgroup = true
  '';
in
lib.mkIf enabled {
  assertions = [
    {
      assertion = lib.any (peer: peer.name == site.cluster.bootstrapNode
        && lib.elem "control-plane" peer.roles) site.nodes;
      message = "cluster.bootstrapNode must name a control-plane node in this site.";
    }
    {
      assertion = endpoint != null;
      message = "cluster.apiServer must be an HTTPS host or IPv4 address on port 6443.";
    }
    {
      assertion = builtins.match "/var/lib/[A-Za-z0-9/._-]+" site.cluster.tokenFile != null;
      message = "Keep the K3s token in a persistent runtime file under /var/lib, outside the Nix store.";
    }
  ];

  boot.kernelModules = [ "overlay" "br_netfilter" ];
  boot.kernel.sysctl = { "net.ipv4.ip_forward" = 1; "net.bridge.bridge-nf-call-iptables" = 1; };
  environment.systemPackages = [ gvisor ];
  environment.etc."flow-like/k3s-resolv.conf".text = lib.concatMapStrings
    (address: "nameserver ${address}\n") site.network.dnsServers;

  networking.firewall = {
    interfaces.${node.interface}.allowedTCPPorts = lib.optionals isServer [ 6443 ];
    # Peers need etcd, kubelet, Cilium VXLAN/health and storage traffic. Pod policy is enforced by Cilium.
    extraCommands = lib.concatMapStringsSep "\n" (address:
      "iptables -A nixos-fw -i ${lib.escapeShellArg node.interface} -s ${lib.escapeShellArg address} -j nixos-fw-accept"
    ) (map (peer: "${peer.ipv4}/32") peers)
      + "\niptables -A nixos-fw -s ${lib.escapeShellArg site.cluster.podCIDR} -j nixos-fw-accept";
  };

  services.k3s = {
    enable = true;
    package = pkgs.k3s_1_35;
    role = if isServer then "server" else "agent";
    clusterInit = isServer && bootstrap;
    serverAddr = if bootstrap then "" else site.cluster.apiServer;
    tokenFile = site.cluster.tokenFile;
    nodeName = node.name;
    nodeIP = node.ipv4;
    nodeLabel = lib.optional isWorker "flow-like.io/execution=true"
      ++ lib.optionals (lib.elem "storage" node.roles) [
        "flow-like.io/storage=true"
        "node.longhorn.io/create-default-disk=true"
      ]
      ++ lib.mapAttrsToList (key: value: "${key}=${value}") (node.labels or { });
    nodeTaint = lib.optional (!isWorker) "node-role.kubernetes.io/control-plane:NoSchedule"
      ++ (node.taints or [ ]);
    gracefulNodeShutdown.enable = true;
    containerdConfigTemplateV3 = containerdTemplate;
    disable = lib.optionals isServer [ "traefik" "servicelb" "local-storage" ];
    extraFlags = [
      "--resolv-conf=/etc/flow-like/k3s-resolv.conf"
      "--kubelet-arg=system-reserved=${reserved.system}"
      "--kubelet-arg=kube-reserved=${reserved.kube}"
    ]
      ++ lib.optionals isServer [
        "--flannel-backend=none"
        "--disable-network-policy"
        "--cluster-cidr=${site.cluster.podCIDR}"
        "--service-cidr=${site.cluster.serviceCIDR}"
        "--tls-san=${if endpoint == null then "invalid" else builtins.head endpoint}"
        "--secrets-encryption"
        "--write-kubeconfig-mode=0600"
        "--etcd-snapshot-schedule-cron \"0 */6 * * *\""
        "--etcd-snapshot-retention=8"
      ];
    manifests = lib.optionalAttrs bootstrap {
      flow-like-runsc.content = {
        apiVersion = "node.k8s.io/v1";
        kind = "RuntimeClass";
        metadata.name = "runsc";
        handler = "runsc";
        scheduling.nodeSelector."flow-like.io/execution" = "true";
      };
    };
  };

  systemd.tmpfiles.rules = [
    "d ${builtins.dirOf site.cluster.tokenFile} 0700 root root -"
  ];
  systemd.services.k3s = {
    path = [ gvisor pkgs.coreutils pkgs.util-linux ];
    restartTriggers = [ (pkgs.writeText "flow-like-containerd-v3.toml.tmpl" containerdTemplate) runscConfig ];
    preStart = ''
      # systemd mounts bpffs early as an API filesystem and forbids a corresponding .mount unit.
      if test "$(findmnt -rn -M /sys/fs/bpf -o FSTYPE)" != bpf; then
        echo 'K3s requires the systemd-managed BPF filesystem at /sys/fs/bpf.' >&2
        exit 1
      fi
      token=${lib.escapeShellArg site.cluster.tokenFile}
      if ! test -s "$token" || test "$(stat -c '%u:%a' "$token")" != '0:600'; then
        echo 'K3s requires a nonempty root-owned token file with mode 0600.' >&2
        exit 1
      fi
    '';
  };
}
