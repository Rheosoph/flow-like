{ lib, pkgs, config, site, node, ... }:
let
  managed = (node.storage.mode or "existing") == "managed";
  settings = site.controlPlaneBackup or { enabled = false; };
  enabled = settings.enabled or false;
  cloud = settings ? repository;
  source = builtins.head (builtins.filter (host: host.name == site.cluster.bootstrapNode) site.nodes);
  targets = builtins.filter (host: host.name == (settings.targetNode or "") && host.roles == [ "backup" ]) site.nodes;
  target = if targets == [ ] then null else builtins.head targets;
  isSource = enabled && node.name == source.name;
  isTarget = enabled && !cloud && target != null && node.name == target.name;
  units = import ./backup-units.nix { inherit lib pkgs; };
  base = "/var/lib/flow-like/control-plane-backup";
  runtimeConfig = pkgs.writeText "flow-like-control-plane-backup.json" (builtins.toJSON ({
    cluster = site.cluster.name;
    sourceNode = source.name;
    targetIP = if target == null then "" else target.ipv4;
    recoveryRecipient = settings.recoveryRecipient or (builtins.head site.admin.sshAuthorizedKeys);
    keepDaily = settings.keepDaily or 7;
    keepWeekly = settings.keepWeekly or 4;
    keepMonthly = settings.keepMonthly or 6;
    checkDataPercent = settings.checkDataPercent or 5;
  } // lib.optionalAttrs cloud { repository = settings.repository; }));
  helper = pkgs.writeShellApplication {
    name = "flow-like-control-plane-backup";
    runtimeInputs = [ pkgs.python3 pkgs.restic pkgs.age pkgs.openssh config.services.k3s.package ];
    text = ''
      export FLOW_BACKUP_REPOSITORY=${./backup-repository.py}
      exec python3 ${./control-plane-backup.py} --config ${runtimeConfig} "$@"
    '';
  };
in
lib.mkMerge [
  (lib.mkIf (lib.elem "backup" node.roles) {
    assertions = [{
      assertion = managed || (node ? dataUUID && node.dataUUID != null
        && builtins.match "[0-9a-fA-F-]+" node.dataUUID != null
        && node.dataUUID != node.rootUUID && node.dataUUID != node.efiUUID);
      message = "A backup host needs a distinct existing ext4 data filesystem UUID.";
    }];
    fileSystems."/var/lib/flow-like-backup" = lib.mkIf (!managed) {
      device = "/dev/disk/by-uuid/${node.dataUUID}";
      fsType = "ext4";
      options = [ "noatime" ];
    };
    environment.systemPackages = [ pkgs.restic pkgs.age ];
  })
  (lib.mkIf enabled {
    assertions = [
      { assertion = cloud || (target != null && target.name != source.name);
        message = "Control-plane backups require a separate backup-role target host."; }
      { assertion = cloud || (settings ? sshHostKey && settings ? sshClientPublicKey);
        message = "Control-plane backups require verified public SSH host and transfer keys."; }
    ];
  })
  (lib.mkIf isSource {
    environment.systemPackages = [ helper ];
    environment.etc."flow-like/control-plane-backup-known-hosts" = lib.mkIf (!cloud) {
      text = "${target.ipv4} ${settings.sshHostKey}\n";
    };
    systemd = lib.mkMerge [
      {
        tmpfiles.rules = [
          "d ${base} 0700 root root -"
          "d ${base}/private 0700 root root -"
          "d ${base}/cache 0700 root root -"
        ];
        services.flow-like-control-plane-backup.unitConfig.RequiresMountsFor = [ "/var/lib/rancher/k3s/server" "/etc/nixos" ];
      }
      (units.job {
        name = "flow-like-control-plane-backup";
        description = "Encrypted K3s recovery backup";
        exec = "${helper}/bin/flow-like-control-plane-backup backup";
        conditions = units.conditions base settings;
        onCalendar = "*-*-* ${settings.dailyAt or "03:30"}:00 UTC";
      })
      (units.job {
        name = "flow-like-control-plane-backup-check";
        description = "Read a random part of the encrypted K3s recovery repository";
        exec = "${helper}/bin/flow-like-control-plane-backup check";
        conditions = units.conditions base settings;
        onCalendar = "Sun *-*-* 05:00:00 UTC";
        kubernetes = false;
      })
    ];
  })
  (lib.mkIf isTarget {
    users.groups.flow-backup = { };
    users.users.flow-backup = {
      isSystemUser = true;
      group = "flow-backup";
      home = "/";
      shell = pkgs.bashInteractive;
      openssh.authorizedKeys.keys = [ ''from="${source.ipv4}",restrict ${settings.sshClientPublicKey}'' ];
    };
    services.openssh.settings.AllowUsers = [ "flow-backup" ];
    services.openssh.extraConfig = ''
      Match User flow-backup
        ChrootDirectory /var/lib/flow-like-backup/control-plane
        ForceCommand internal-sftp -d /repository -u 077
        PermitTTY no
        AllowTcpForwarding no
        AllowAgentForwarding no
        X11Forwarding no
      Match all
    '';
    systemd.tmpfiles.rules = [
      "d /var/lib/flow-like-backup/control-plane 0755 root root -"
      "d /var/lib/flow-like-backup/control-plane/repository 0700 flow-backup flow-backup -"
      "d /var/lib/flow-like-backup/control-plane/escrow 0700 flow-backup flow-backup -"
    ];
    systemd.services.sshd.unitConfig.RequiresMountsFor = [ "/var/lib/flow-like-backup" ];
  })
]
