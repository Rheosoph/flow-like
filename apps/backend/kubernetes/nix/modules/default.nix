{ lib, site, node, ... }:
{
  imports = [ ./base.nix ./boot.nix ./k3s.nix ./api-ha.nix ./storage.nix ./backup.nix ./application-backup.nix ]
    ++ lib.optional ((node.hardwareProfile or "proxmox") == "proxmox") ./proxmox.nix;

  assertions = [
    {
      assertion = site.schemaVersion == 1;
      message = "Flow-Like requires site schemaVersion 1.";
    }
    {
      assertion = lib.elem (node.hardwareProfile or "proxmox") [ "generic" "proxmox" ];
      message = "hardwareProfile must be generic or proxmox.";
    }
    {
      assertion = lib.all (role: lib.elem role [ "control-plane" "worker" "storage" "backup" ]) node.roles
        && node.roles != [ ];
      message = "Assign at least one supported node role.";
    }
    {
      assertion = !(lib.elem "backup" node.roles) || node.roles == [ "backup" ];
      message = "A backup host must be separate from Kubernetes nodes.";
    }
    {
      assertion = !(lib.elem "storage" node.roles)
        || lib.any (role: lib.elem role node.roles) [ "control-plane" "worker" ];
      message = "A storage node must also join Kubernetes as a control-plane or worker node.";
    }
  ];
}
