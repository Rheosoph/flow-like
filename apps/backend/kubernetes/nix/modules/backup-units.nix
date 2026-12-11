{ lib, pkgs }:
{
  conditions = base: settings: [
    "${base}/private/restic-password"
    "${base}/private/repository-id"
    (if settings ? repository then "${base}/private/${settings.repository.type}-credentials.json"
     else "${base}/private/ssh_key")
  ];

  # Scheduled jobs share one host-wide lock: a long run delays the next job instead of overlapping it.
  job = { name, description, exec, conditions, onCalendar, kubernetes ? true }: {
    services.${name} = {
      inherit description;
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ] ++ lib.optional kubernetes "k3s.service";
      requires = lib.optional kubernetes "k3s.service";
      unitConfig.ConditionPathExists = conditions;
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${pkgs.util-linux}/bin/flock --wait 14400 /run/flow-like-backup.lock ${exec}";
        # ProtectHome hides /root; kubectl and Helm caches go to the private /tmp.
        Environment = [ "HOME=/tmp" ];
        User = "root";
        UMask = "0077";
        PrivateTmp = true;
        ProtectHome = true;
        NoNewPrivileges = true;
        TimeoutStartSec = "10h";
      };
    };
    timers.${name} = {
      wantedBy = [ "timers.target" ];
      timerConfig = {
        OnCalendar = onCalendar;
        RandomizedDelaySec = "5m";
        Persistent = true;
      };
    };
  };
}
