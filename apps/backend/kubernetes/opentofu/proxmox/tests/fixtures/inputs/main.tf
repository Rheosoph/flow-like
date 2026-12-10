terraform {
  required_providers {
    proxmox = {
      source = "bpg/proxmox"
    }
  }
}

output "site" {
  value = {
    schemaVersion = 1
    nodes = [
      {
        name            = "flow-lab-01"
        system          = "x86_64-linux"
        hardwareProfile = "generic"
        roles           = ["control-plane", "worker", "storage"]
        ipv4            = "10.50.0.71"
        rootUUID        = "existing-root-uuid"
        efiUUID         = "existing-efi-uuid"
        dataUUID        = "existing-data-uuid"
        storage         = null
        vm              = { vcpus = 4, memoryMiB = 8192, osDiskGiB = 80, dataDiskGiB = 100 }
      },
      {
        name            = "flow-lab-02"
        system          = "x86_64-linux"
        hardwareProfile = "proxmox"
        roles           = ["control-plane", "worker", "storage"]
        ipv4            = "10.50.0.72"
        rootUUID        = null
        efiUUID         = null
        dataUUID        = null
        storage = {
          mode     = "managed"
          osDisk   = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0"
          dataDisk = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1"
        }
        vm = { vcpus = 4, memoryMiB = 8192, osDiskGiB = 80, dataDiskGiB = 100 }
      },
      {
        name            = "flow-lab-03"
        system          = "x86_64-linux"
        hardwareProfile = "proxmox"
        roles           = ["control-plane", "worker", "storage"]
        ipv4            = "10.50.0.73"
        rootUUID        = null
        efiUUID         = null
        dataUUID        = null
        storage = {
          mode     = "managed"
          osDisk   = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0"
          dataDisk = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1"
        }
        vm = { vcpus = 4, memoryMiB = 8192, osDiskGiB = 80, dataDiskGiB = 100 }
      }
    ]
  }
}

output "proxmox" {
  value = {
    endpoint          = "https://pve.example.test:8006/"
    nodeName          = "pve"
    datastoreId       = "local-lvm"
    excludedNodeNames = ["flow-lab-01"]
    excludedVmIds     = [171]
    machines          = { flow-lab-02 = { vmId = 172, installerIsoId = "local:iso/flow-lab-02.iso" } }
  }
}
