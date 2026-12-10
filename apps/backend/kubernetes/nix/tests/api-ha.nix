{ nixpkgs, mkHost }:
let
  lib = nixpkgs.lib;
  pkgs = nixpkgs.legacyPackages.x86_64-linux;
  site = import ./site.nix;
  first = (mkHost site (builtins.head site.nodes)).config;
  apiSite = site // {
    cluster = site.cluster // { apiVirtualIP = { address = "192.0.2.15"; routerId = 75; }; };
    nodes = map (entry: if entry.name == "test-03"
      then entry // { roles = [ "control-plane" ] ++ entry.roles; } else entry) site.nodes;
  };
  apiStage = (mkHost apiSite (builtins.head apiSite.nodes)).config;
  apiMoved = (mkHost (apiSite // {
    cluster = apiSite.cluster // { apiServer = "https://192.0.2.15:6443"; };
  }) (builtins.elemAt apiSite.nodes 1)).config;
  apiBackup = (mkHost apiSite (builtins.elemAt apiSite.nodes 3)).config;
in
assert !first.services.keepalived.enable;
assert !apiBackup.services.keepalived.enable;
assert apiStage.services.keepalived.enable;
assert !apiStage.services.keepalived.openFirewall;
assert apiStage.services.keepalived.enableScriptSecurity;
assert apiStage.services.keepalived.vrrpScripts.k3s-ready.user == "root";
assert apiStage.services.keepalived.vrrpScripts.k3s-ready.weight == 0;
assert apiStage.services.keepalived.vrrpScripts.k3s-ready.extraConfig == "init_fail";
assert apiStage.services.keepalived.vrrpInstances.flow-like-api.state == "BACKUP";
assert apiStage.services.keepalived.vrrpInstances.flow-like-api.noPreempt;
assert apiStage.services.keepalived.vrrpInstances.flow-like-api.unicastSrcIp == "192.0.2.11";
assert apiStage.services.keepalived.vrrpInstances.flow-like-api.unicastPeers == [ "192.0.2.12" "192.0.2.13" ];
assert (builtins.head apiStage.services.keepalived.vrrpInstances.flow-like-api.virtualIps).addr == "192.0.2.15/32";
assert apiStage.services.keepalived.vrrpInstances.flow-like-api.trackScripts == [ "k3s-ready" ];
assert apiStage.services.keepalived.vrrpInstances.flow-like-api.virtualRouterId == 75;
assert !(lib.elem "k3s.service" apiStage.systemd.services.keepalived.requires);
assert lib.elem "--tls-san=192.0.2.15" apiStage.services.k3s.extraFlags;
assert lib.elem "--tls-san=192.0.2.15" apiMoved.services.k3s.extraFlags;
assert apiMoved.services.k3s.serverAddr == "https://192.0.2.15:6443";
pkgs.runCommand "flow-like-api-ha-check" { } ''
  touch "$out"
''
