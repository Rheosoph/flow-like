{ lib, node, ... }:
let
  storage = node.storage;
  dataDisk = storage.dataDisk or null;
  needsData = lib.any (role: lib.elem role node.roles) [ "storage" "backup" ];
  dataMount = if lib.elem "backup" node.roles then "/var/lib/flow-like-backup" else "/var/lib/longhorn";
  wholeDisk = device: builtins.isString device
    && builtins.match "/dev/disk/by-id/[A-Za-z0-9._:+-]+" device != null
    && builtins.match ".*-part[0-9]+" device == null;
  # Distinct labels prevent ambiguity when disks from another node are attached for recovery.
  labelPrefix = "flow-${builtins.substring 0 16 (builtins.hashString "sha256" node.name)}";
in
{
  assertions = [
    {
      assertion = storage.mode == "managed" && wholeDisk storage.osDisk;
      message = "Managed installation requires a whole OS disk under /dev/disk/by-id/.";
    }
    {
      assertion = !(node ? rootUUID || node ? efiUUID || node ? dataUUID);
      message = "Managed disks generate their filesystems; omit rootUUID, efiUUID and dataUUID.";
    }
    {
      assertion = if needsData then wholeDisk dataDisk && dataDisk != storage.osDisk
        else dataDisk == null;
      message = "Storage and backup roles require a distinct dataDisk; other roles must omit it or use null.";
    }
  ];

  # Disko exposes installation scripts. No activation service runs them during rebuilds.
  disko.devices.disk = {
    os = {
      type = "disk";
      device = storage.osDisk;
      content = {
        type = "gpt";
        partitions = {
          ESP = {
            label = "${labelPrefix}-efi";
            size = "1G";
            type = "EF00";
            content = {
              type = "filesystem";
              format = "vfat";
              mountpoint = "/boot";
              mountOptions = [ "fmask=0077" "dmask=0077" ];
            };
          };
          root = {
            label = "${labelPrefix}-root";
            size = "100%";
            content = {
              type = "filesystem";
              format = "ext4";
              mountpoint = "/";
              extraArgs = [ "-i" "8192" ];
            };
          };
        };
      };
    };
  } // lib.optionalAttrs needsData {
    data = {
      type = "disk";
      device = dataDisk;
      content = {
        type = "gpt";
        partitions.data = {
          label = "${labelPrefix}-data";
          size = "100%";
          content = {
            type = "filesystem";
            format = "ext4";
            mountpoint = dataMount;
            mountOptions = [ "noatime" ];
            extraArgs = [ "-m" "0" ];
          };
        };
      };
    };
  };
}
