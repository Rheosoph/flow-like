{ lib, pkgs, node, ... }:
let
  managed = (node.storage.mode or "existing") == "managed";
in
lib.mkMerge [
  (lib.mkIf (lib.any (role: lib.elem role node.roles) [ "control-plane" "worker" ]) {
    # Every Kubernetes node needs the clients to attach volumes, even without storage replicas.
    services.openiscsi = {
      enable = true;
      name = "iqn.2026-05.local.flow-like:${node.name}";
    };
    environment.systemPackages = with pkgs; [
      bash curl findutils gnugrep gawk util-linux nfs-utils openiscsi cryptsetup lvm2
    ];
    boot.kernelModules = [ "iscsi_tcp" "dm_crypt" ];
  })
  (lib.mkIf (lib.elem "storage" node.roles) {
    assertions = [{
      assertion = managed || (node ? dataUUID && node.dataUUID != null
        && builtins.match "[0-9a-fA-F-]+" node.dataUUID != null
        && node.dataUUID != node.rootUUID && node.dataUUID != node.efiUUID);
      message = "A storage node needs a distinct existing ext4 data filesystem UUID.";
    }];
    fileSystems."/var/lib/longhorn" = lib.mkIf (!managed) {
      device = "/dev/disk/by-uuid/${node.dataUUID}";
      fsType = "ext4";
      options = [ "noatime" ];
    };
    # Refuse to start K3s on the root filesystem if the data disk is absent.
    systemd.services.k3s.unitConfig.RequiresMountsFor = [ "/var/lib/longhorn" ];
  })
]
