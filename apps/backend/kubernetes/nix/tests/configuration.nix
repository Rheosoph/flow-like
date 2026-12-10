{ nixpkgs, mkHost, mkHostWithHardware, mkInstaller }:
let
  lib = nixpkgs.lib;
  pkgs = nixpkgs.legacyPackages.x86_64-linux;
  site = import ./site.nix;
  hosts = map (node: (mkHost site node).config) site.nodes;
  first = builtins.elemAt hosts 0;
  joining = builtins.elemAt hosts 1;
  worker = builtins.elemAt hosts 2;
  backup = builtins.elemAt hosts 3;
  backupSite = site // {
    controlPlaneBackup = {
      enabled = true;
      targetNode = "test-backup";
      sshHostKey = builtins.head site.admin.sshAuthorizedKeys;
      sshClientPublicKey = builtins.head site.admin.sshAuthorizedKeys;
    };
    applicationBackup = backupSite.controlPlaneBackup;
  };
  backupSource = (mkHost backupSite (builtins.head site.nodes)).config;
  backupTarget = (mkHost backupSite (builtins.elemAt site.nodes 3)).config;
  cloudSite = site // {
    controlPlaneBackup = {
      enabled = true;
      repository = {
        type = "s3";
        endpoint = "https://s3.example.test";
        bucket = "private-backups";
        prefix = "test/control-plane";
        region = "eu-central-1";
      };
    };
    applicationBackup = {
      enabled = true;
      dailyAt = "01:15";
      repository = {
        type = "azure";
        accountName = "flowbackups01";
        container = "flow-like-backups";
        prefix = "test/application";
      };
      application = {
        schemaVersion = 1;
        server = site.cluster.apiServer;
        namespace = "flow-like";
      };
    };
  };
  serialized = unit: lib.hasInfix "/bin/flock --wait 14400 /run/flow-like-backup.lock " unit.serviceConfig.ExecStart;
  cloudSource = (mkHost cloudSite (builtins.head site.nodes)).config;
  cloudBackupHost = (mkHost cloudSite (builtins.elemAt site.nodes 3)).config;
  volumeClient = (mkHost site ((builtins.elemAt site.nodes 2) // { roles = [ "worker" ]; })).config;
  generic = (mkHostWithHardware {
    inherit site;
    node = (builtins.head site.nodes) // { hardwareProfile = "generic"; };
    hardwareModule = ./generic-hardware.nix;
  }).config;
  managedNode = node: (builtins.removeAttrs node [ "rootUUID" "efiUUID" "dataUUID" ]) // {
    storage = {
      mode = "managed";
      osDisk = "/dev/disk/by-id/scsi-evaluation-os";
      dataDisk = if lib.any (role: lib.elem role node.roles) [ "storage" "backup" ]
        then "/dev/disk/by-id/scsi-evaluation-data" else null;
    };
  };
  managedHosts = map (node: (mkHost site (managedNode node)).config) site.nodes;
  managedStorage = builtins.head managedHosts;
  managedControlPlane = builtins.elemAt managedHosts 1;
  managedBackup = builtins.elemAt managedHosts 3;
  managedGeneric = (mkHostWithHardware {
    inherit site;
    node = managedNode ((builtins.head site.nodes) // { hardwareProfile = "generic"; });
    hardwareModule = ./generic-hardware.nix;
  }).config;
  # Building an ISO must not require captured hardware or any filesystem UUIDs.
  installer = (mkInstaller site (managedNode ((builtins.head site.nodes) // {
    hardwareProfile = "generic";
  }))).config;
  checked = lib.all (host: host.system.build.toplevel.drvPath != "")
    (hosts ++ [ volumeClient generic managedGeneric backupSource backupTarget cloudSource cloudBackupHost ] ++ managedHosts);
in
assert checked;
assert first.services.k3s.clusterInit;
assert first.services.qemuGuest.enable;
assert !generic.services.qemuGuest.enable;
assert lib.elem "nvme" generic.boot.initrd.availableKernelModules;
assert !(lib.elem "virtio_balloon" generic.boot.initrd.kernelModules);
assert generic.fileSystems."/".device == first.fileSystems."/".device;
assert generic.boot.loader.systemd-boot.enable;
assert first.services.k3s.token == "";
assert first.services.k3s.tokenFile == site.cluster.tokenFile;
assert !(first.systemd.units ? "sys-fs-bpf.mount");
assert !(lib.elem "sys-fs-bpf.mount" first.systemd.services.k3s.requires);
assert !joining.services.k3s.clusterInit;
assert joining.services.k3s.serverAddr == site.cluster.apiServer;
assert worker.services.k3s.role == "agent";
assert lib.elem "--kubelet-arg=kube-reserved=cpu=250m,memory=768Mi" first.services.k3s.extraFlags;
assert lib.elem "--kubelet-arg=system-reserved=cpu=200m,memory=384Mi" worker.services.k3s.extraFlags;
assert volumeClient.services.openiscsi.enable;
assert !(volumeClient.fileSystems ? "/var/lib/longhorn");
assert !backup.services.k3s.enable;
assert !first.networking.useDHCP;
assert first.services.openssh.settings.PasswordAuthentication == false;
assert first.fileSystems."/var/lib/longhorn".device == "/dev/disk/by-uuid/22222222-2222-4222-8222-222222222222";
assert lib.elem "/var/lib/longhorn" first.systemd.services.k3s.unitConfig.RequiresMountsFor;
assert backup.fileSystems ? "/var/lib/flow-like-backup";
assert !(first.systemd.services ? flow-like-control-plane-backup);
assert backupSource.systemd.services.flow-like-control-plane-backup.serviceConfig.UMask == "0077";
assert backupSource.systemd.timers.flow-like-control-plane-backup.timerConfig.OnCalendar == "*-*-* 03:30:00 UTC";
assert lib.elem "/var/lib/flow-like/control-plane-backup/private/restic-password"
  backupSource.systemd.services.flow-like-control-plane-backup.unitConfig.ConditionPathExists;
assert !(backupTarget.systemd.services ? flow-like-control-plane-backup);
assert lib.elem "operator" backupTarget.services.openssh.settings.AllowUsers;
assert lib.elem "flow-backup" backupTarget.services.openssh.settings.AllowUsers;
assert lib.hasInfix "ForceCommand internal-sftp" backupTarget.services.openssh.extraConfig;
assert lib.hasPrefix ''from="192.0.2.11",restrict '' (builtins.head backupTarget.users.users.flow-backup.openssh.authorizedKeys.keys);
assert !backupTarget.services.k3s.enable;
assert !(cloudBackupHost.users.users ? flow-backup);
assert !(cloudBackupHost.users.users ? flow-app-backup);
assert !(cloudSource.environment.etc ? "flow-like/control-plane-backup-known-hosts");
assert !(cloudSource.environment.etc ? "flow-like/application-backup-known-hosts");
assert lib.elem "/var/lib/flow-like/control-plane-backup/private/s3-credentials.json"
  cloudSource.systemd.services.flow-like-control-plane-backup.unitConfig.ConditionPathExists;
assert !(lib.elem "/var/lib/flow-like/control-plane-backup/private/ssh_key"
  cloudSource.systemd.services.flow-like-control-plane-backup.unitConfig.ConditionPathExists);
assert lib.elem "/var/lib/rancher/k3s/server"
  backupSource.systemd.services.flow-like-control-plane-backup.unitConfig.RequiresMountsFor;
assert lib.all serialized (with backupSource.systemd.services; [
  flow-like-control-plane-backup flow-like-control-plane-backup-check flow-like-application-backup-check ]);
assert backupSource.systemd.timers.flow-like-control-plane-backup-check.timerConfig.OnCalendar == "Sun *-*-* 05:00:00 UTC";
assert !(lib.elem "k3s.service" backupSource.systemd.services.flow-like-control-plane-backup-check.requires);
assert !(backupSource.systemd.timers ? flow-like-application-backup);
assert !(first.systemd.services ? flow-like-control-plane-backup-check);
assert !(first.systemd.services ? flow-like-application-backup-check);
assert serialized cloudSource.systemd.services.flow-like-application-backup;
assert lib.hasInfix "flow-like-application-backup backup --mode hot --application-config /nix/store/"
  cloudSource.systemd.services.flow-like-application-backup.serviceConfig.ExecStart;
assert cloudSource.systemd.timers.flow-like-application-backup.timerConfig.OnCalendar == "*-*-* 01:15:00 UTC";
assert cloudSource.systemd.timers.flow-like-application-backup.timerConfig.Persistent;
assert lib.elem "k3s.service" cloudSource.systemd.services.flow-like-application-backup.requires;
assert lib.elem "/var/lib/flow-like/application-backup/private/azure-credentials.json"
  cloudSource.systemd.services.flow-like-application-backup.unitConfig.ConditionPathExists;
assert lib.elem "/var/lib/flow-like/application-backup/private/azure-credentials.json"
  cloudSource.systemd.services.flow-like-application-backup-check.unitConfig.ConditionPathExists;
assert !(cloudBackupHost.systemd.services ? flow-like-application-backup);
assert managedStorage.disko.devices.disk.os.device == "/dev/disk/by-id/scsi-evaluation-os";
assert managedStorage.disko.devices.disk.os.content.partitions.ESP.size == "1G";
assert managedStorage.fileSystems."/".fsType == "ext4";
assert lib.hasPrefix "/dev/disk/by-partlabel/flow-" managedStorage.fileSystems."/".device;
assert managedStorage.fileSystems."/boot".fsType == "vfat";
assert managedStorage.fileSystems ? "/var/lib/longhorn";
assert lib.elem "/var/lib/longhorn" managedStorage.systemd.services.k3s.unitConfig.RequiresMountsFor;
assert !(managedControlPlane.disko.devices.disk ? data);
assert !(managedControlPlane.fileSystems ? "/var/lib/longhorn");
assert managedBackup.fileSystems ? "/var/lib/flow-like-backup";
assert !(managedBackup.fileSystems ? "/var/lib/longhorn");
assert !managedGeneric.services.qemuGuest.enable;
assert managedStorage.system.build.diskoScript.drvPath != "";
assert !(managedStorage.systemd.services ? disko);
assert !(managedStorage.system.activationScripts ? disko);
assert installer.system.build.isoImage.drvPath != "";
assert installer.isoImage.makeEfiBootable;
assert installer.fileSystems."/".fsType == "tmpfs";
assert installer.fileSystems."/iso".fsType == "iso9660";
assert !installer.networking.useDHCP;
assert !installer.networking.networkmanager.enable;
assert installer.networking.interfaces.ens18.ipv4.addresses == [{ address = "192.0.2.11"; prefixLength = 24; }];
assert installer.services.openssh.settings.PasswordAuthentication == false;
assert installer.services.openssh.settings.KbdInteractiveAuthentication == false;
assert installer.services.openssh.settings.PermitRootLogin == "prohibit-password";
assert installer.services.openssh.settings.AllowUsers == [ "root" ];
assert installer.users.users.root.hashedPassword == "!";
assert installer.users.users.nixos.hashedPassword == "!";
assert installer.users.users.root.openssh.authorizedKeys.keys == site.admin.sshAuthorizedKeys;
assert installer.environment.etc ? "flow-like-installer";
assert lib.elem "flow-like-installer-identity.service" installer.systemd.services."getty@".after;
assert lib.elem "sshd-keygen.service" installer.systemd.services.flow-like-installer-identity.requires;
assert !installer.services.k3s.enable;
assert !installer.services.openiscsi.enable;
assert !(installer.fileSystems ? "/var/lib/longhorn");
assert !(installer.environment.etc ? "rancher/k3s/config.yaml");
pkgs.runCommand "flow-like-nixos-configuration-check" { } ''
  touch "$out"
''
