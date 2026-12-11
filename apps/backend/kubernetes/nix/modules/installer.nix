{ lib, pkgs, site, node, ... }:
{
  assertions = [
    {
      assertion = node.system == "x86_64-linux";
      message = "The Flow-Like installer currently supports x86_64 UEFI machines.";
    }
    {
      assertion = site.admin.sshAuthorizedKeys != [ ];
      message = "The installer needs at least one administrator SSH public key.";
    }
  ];

  image.baseName = lib.mkForce "flow-like-installer-${node.name}";
  isoImage.volumeID = "FLOWLIKE_INSTALL";
  isoImage.squashfsCompression = "zstd -Xcompression-level 6";
  console.keyMap = site.consoleKeyMap or "us";
  networking = {
    hostName = node.name;
    useDHCP = lib.mkForce false;
    enableIPv6 = false;
    networkmanager.enable = lib.mkForce false;
    interfaces.${node.interface} = {
      useDHCP = lib.mkForce false;
      mtu = site.network.mtu or 1500;
      ipv4.addresses = [{ address = node.ipv4; prefixLength = site.network.prefixLength; }];
    };
    defaultGateway = { address = site.network.gateway; interface = node.interface; };
    nameservers = site.network.dnsServers;
    firewall = {
      enable = true;
      allowedTCPPorts = lib.mkForce [ ];
      interfaces.${node.interface}.allowedTCPPorts = [ 22 ];
    };
  };

  services.openssh = {
    enable = true;
    openFirewall = false;
    settings = {
      PermitRootLogin = lib.mkForce "prohibit-password";
      PasswordAuthentication = lib.mkForce false;
      KbdInteractiveAuthentication = lib.mkForce false;
      AllowUsers = [ "root" ];
    };
  };
  users.users.root = {
    initialHashedPassword = lib.mkForce null;
    hashedPassword = "!";
    openssh.authorizedKeys.keys = site.admin.sshAuthorizedKeys;
  };
  users.users.nixos = {
    initialHashedPassword = lib.mkForce null;
    hashedPassword = "!";
  };
  # Physical console access remains available to diagnose an incorrect NIC or IP.
  services.getty.helpLine = lib.mkForce ''
    Flow-Like installer for ${node.name} (${node.ipv4}).
    SSH accepts administrator public keys as root; password login is disabled.
    Verify the host key before connecting:
      sudo ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
    Disk installation must be started explicitly from the controller.
  '';
  # Getty reads /run/issue.d after /etc/issue. Generate the fingerprint at boot,
  # after SSH creates this machine's private host key outside the Nix store.
  systemd.services.flow-like-installer-identity = {
    wantedBy = [ "multi-user.target" ];
    requires = [ "sshd-keygen.service" ];
    after = [ "sshd-keygen.service" ];
    serviceConfig = { Type = "oneshot"; RemainAfterExit = true; };
    script = ''
      mkdir -p /run/issue.d
      {
        printf 'SSH host fingerprint for ${node.name} (${node.ipv4}):\n'
        ${pkgs.openssh}/bin/ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
        printf '\n'
      } > /run/issue.d/flow-like-host-key.issue
    '';
  };
  systemd.services."getty@".after = [ "flow-like-installer-identity.service" ];
  systemd.services."serial-getty@".after = [ "flow-like-installer-identity.service" ];
  systemd.services.console-getty.after = [ "flow-like-installer-identity.service" ];
  services.qemuGuest.enable = true;
  environment.systemPackages = [ pkgs.python3 pkgs.jq ];
  environment.etc."flow-like-installer".text = builtins.toJSON {
    schemaVersion = 1;
    node = node.name;
    address = node.ipv4;
  };
  nix.settings.experimental-features = [ "nix-command" "flakes" ];
  system.stateVersion = "26.11";
}
