{ lib, pkgs, config, site, node, ... }:
let
  settings = site.applicationBackup or { enabled = false; };
  enabled = settings.enabled or false;
  cloud = settings ? repository;
  scheduled = settings ? application;
  source = builtins.head (builtins.filter (host: host.name == site.cluster.bootstrapNode) site.nodes);
  targets = builtins.filter (host: host.name == (settings.targetNode or "") && host.roles == [ "backup" ]) site.nodes;
  target = if targets == [ ] then null else builtins.head targets;
  units = import ./backup-units.nix { inherit lib pkgs; };
  base = "/var/lib/flow-like/application-backup";
  runtimeConfig = pkgs.writeText "flow-like-application-backup.json" (builtins.toJSON ({
    cluster = site.cluster.name;
    sourceNode = source.name;
    targetIP = if target == null then "" else target.ipv4;
    sshUser = "flow-app-backup";
    knownHosts = "/etc/flow-like/application-backup-known-hosts";
    recoveryRecipient = settings.recoveryRecipient or (builtins.head site.admin.sshAuthorizedKeys);
    keepDaily = settings.keepDaily or 7;
    keepWeekly = settings.keepWeekly or 4;
    keepMonthly = settings.keepMonthly or 6;
    checkDataPercent = settings.checkDataPercent or 5;
  } // lib.optionalAttrs cloud { repository = settings.repository; }));
  # Public allowlist only: resource names, identities and a digest-pinned reader image.
  applicationConfig = pkgs.writeText "flow-like-application-allowlist.json" (builtins.toJSON (settings.application or { }));
  helper = pkgs.writeShellApplication {
    name = "flow-like-application-backup";
    runtimeInputs = [ pkgs.python3 pkgs.restic pkgs.age pkgs.openssh pkgs.kubernetes-helm config.services.k3s.package ];
    text = ''
      export FLOW_BACKUP_TRANSPORT=${./control-plane-backup.py}
      export FLOW_BACKUP_REPOSITORY=${./backup-repository.py}
      export FLOW_BACKUP_RESTORE=${./application-restore.py}
      exec python3 ${./application-backup.py} --transport-config ${runtimeConfig} "$@"
    '';
  };
in
lib.mkMerge [
  (lib.mkIf enabled {
    assertions = [{
      assertion = cloud || (target != null && target.name != source.name);
      message = "Application backups require a separate backup-role host.";
    }];
  })
  (lib.mkIf (enabled && node.name == source.name) {
    environment.systemPackages = [ helper ];
    environment.etc."flow-like/application-backup-known-hosts" = lib.mkIf (!cloud) {
      text = "${target.ipv4} ${settings.sshHostKey}\n";
    };
    systemd = lib.mkMerge [
      {
        tmpfiles.rules = [
          "d ${base} 0700 root root -"
          "d ${base}/private 0700 root root -"
          "d ${base}/cache 0700 root root -"
          "d ${base}/operations 0700 root root -"
        ];
      }
      (lib.mkIf scheduled (units.job {
        name = "flow-like-application-backup";
        description = "Encrypted hot application backup";
        exec = "${helper}/bin/flow-like-application-backup backup --mode hot --application-config ${applicationConfig}";
        conditions = units.conditions base settings;
        onCalendar = "*-*-* ${settings.dailyAt or "01:30"}:00 UTC";
      }))
      (units.job {
        name = "flow-like-application-backup-check";
        description = "Read a random part of the encrypted application backup repository";
        exec = "${helper}/bin/flow-like-application-backup check";
        conditions = units.conditions base settings;
        onCalendar = "Sun *-*-* 05:00:00 UTC";
        kubernetes = false;
      })
    ];
  })
  (lib.mkIf (enabled && !cloud && target != null && node.name == target.name) {
    users.groups.flow-app-backup = { };
    users.users.flow-app-backup = {
      isSystemUser = true;
      group = "flow-app-backup";
      home = "/";
      shell = pkgs.bashInteractive;
      openssh.authorizedKeys.keys = [ ''from="${source.ipv4}",restrict ${settings.sshClientPublicKey}'' ];
    };
    services.openssh.settings.AllowUsers = [ "flow-app-backup" ];
    services.openssh.extraConfig = ''
      Match User flow-app-backup
        ChrootDirectory /var/lib/flow-like-backup/application
        ForceCommand internal-sftp -d /repository -u 077
        PermitTTY no
        AllowTcpForwarding no
        AllowAgentForwarding no
        X11Forwarding no
      Match all
    '';
    systemd.tmpfiles.rules = [
      "d /var/lib/flow-like-backup/application 0755 root root -"
      "d /var/lib/flow-like-backup/application/repository 0700 flow-app-backup flow-app-backup -"
      "d /var/lib/flow-like-backup/application/escrow 0700 flow-app-backup flow-app-backup -"
    ];
    systemd.services.sshd.unitConfig.RequiresMountsFor = [ "/var/lib/flow-like-backup" ];
  })
]
