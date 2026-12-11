{ lib, ... }:
{
  # Stand-in for detected physical hardware; filesystem ownership stays in boot.nix.
  boot.initrd.availableKernelModules = [ "xhci_pci" "ahci" "nvme" "sd_mod" ];
  networking.useDHCP = lib.mkDefault true;
  nixpkgs.hostPlatform = lib.mkDefault "x86_64-linux";
}
