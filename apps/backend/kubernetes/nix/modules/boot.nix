{ lib, node, ... }:
let
  managed = (node.storage.mode or "existing") == "managed";
in
{
  assertions = [
    {
      assertion = node.system == "x86_64-linux";
      message = "The current host profiles support x86_64-linux with UEFI.";
    }
    {
      assertion = managed || (builtins.match "[0-9a-fA-F-]+" node.rootUUID != null
        && builtins.match "[0-9a-fA-F-]+" node.efiUUID != null
        && node.rootUUID != node.efiUUID);
      message = "Supply the existing root and EFI filesystem UUIDs.";
    }
  ];

  boot.loader.systemd-boot = { enable = true; configurationLimit = 10; };
  boot.loader.efi.canTouchEfiVariables = true;

  # These declarations only mount filesystems. Disk preparation is an explicit install step.
  fileSystems = lib.mkIf (!managed) {
    "/" = { device = "/dev/disk/by-uuid/${node.rootUUID}"; fsType = "ext4"; };
    "/boot" = {
      device = "/dev/disk/by-uuid/${node.efiUUID}";
      fsType = "vfat";
      options = [ "fmask=0077" "dmask=0077" ];
    };
  };
  swapDevices = [ ];
  services.fstrim.enable = lib.mkDefault true;
}
