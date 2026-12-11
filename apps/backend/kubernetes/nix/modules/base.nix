{ lib, pkgs, site, node, ... }:
{
  assertions = [
    {
      assertion = builtins.match "[a-z][a-z0-9-]*" node.name != null;
      message = "Use a lowercase DNS label as the node name.";
    }
    {
      assertion = builtins.match "[a-z_][a-z0-9_-]*" site.admin.user != null
        && site.admin.user != "root" && site.admin.sshAuthorizedKeys != [ ];
      message = "Supply a non-root administrator and at least one SSH public key.";
    }
    {
      assertion = site.network.prefixLength >= 1 && site.network.prefixLength <= 30
        && site.network.dnsServers != [ ];
      message = "Static networking requires a prefix length and DNS servers.";
    }
  ];

  console.keyMap = site.consoleKeyMap or "us";

  networking = {
    hostName = node.name;
    useDHCP = false;
    enableIPv6 = false;
    interfaces.${node.interface} = {
      useDHCP = false;
      mtu = site.network.mtu;
      ipv4.addresses = [{ address = node.ipv4; inherit (site.network) prefixLength; }];
    };
    defaultGateway = { address = site.network.gateway; interface = node.interface; };
    nameservers = site.network.dnsServers;
    firewall = {
      enable = true;
      # Cilium routes pod traffic through interfaces other than its ingress interface.
      checkReversePath = "loose";
      interfaces.${node.interface}.allowedTCPPorts = [ 22 ];
    };
  };

  services.openssh = {
    enable = true;
    openFirewall = false;
    settings = {
      PasswordAuthentication = false;
      KbdInteractiveAuthentication = false;
      PermitRootLogin = "no";
      AllowUsers = [ site.admin.user ];
    };
  };
  users.mutableUsers = false;
  users.users.root.hashedPassword = "!";
  users.users.${site.admin.user} = {
    isNormalUser = true;
    extraGroups = [ "wheel" ];
    hashedPassword = "!";
    openssh.authorizedKeys.keys = site.admin.sshAuthorizedKeys;
  };
  security.sudo.wheelNeedsPassword = false;

  environment.systemPackages = with pkgs; [ curl jq git openssl vim ];
  services.timesyncd.enable = true;
  nix.settings.experimental-features = [ "nix-command" "flakes" ];
  nix.settings.trusted-users = [ "root" "@wheel" ];
  nix.gc = { automatic = true; dates = "weekly"; options = "--delete-older-than 30d"; };
  system.stateVersion = "26.11";
}
