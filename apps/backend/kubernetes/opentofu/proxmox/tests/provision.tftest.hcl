mock_provider "proxmox" {
  mock_resource "proxmox_virtual_environment_file" {
    defaults = { id = "local:iso/mock-installer.iso" }
  }
}

variables {
  state_passphrase = "adapter-tests-only-00000000000000000000000000000000"
}

run "inputs" {
  command = apply
  module {
    source = "./tests/fixtures/inputs"
  }
}

run "new_vm_uses_reviewed_hardware_and_preserves_existing_nodes" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = run.inputs.proxmox
  }
  assert {
    condition     = toset(keys(proxmox_virtual_environment_vm.node)) == toset(["flow-lab-02"])
    error_message = "Only explicitly selected new nodes may be managed."
  }
  assert {
    condition = (
      proxmox_virtual_environment_vm.node["flow-lab-02"].bios == "ovmf" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].machine == "q35" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].boot_order == tolist(["scsi0", "ide2"]) &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].efi_disk[0].pre_enrolled_keys == false &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].agent[0].enabled == false &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].reboot_after_update == false
    )
    error_message = "The VM must boot UEFI, try the installed disk first and avoid guest-agent waits or automatic update reboots."
  }
  assert {
    condition = (
      proxmox_virtual_environment_vm.node["flow-lab-02"].cdrom[0].interface == "ide2" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].cdrom[0].file_id == "local:iso/flow-lab-02.iso"
    )
    error_message = "The preuploaded installer must be attached to the ide2 device in boot_order."
  }
  assert {
    condition = (
      proxmox_virtual_environment_vm.node["flow-lab-02"].cpu[0].cores == 4 &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].cpu[0].type == "x86-64-v3" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].memory[0].dedicated == 8192 &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].network_device[0].bridge == "vmbr1" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].network_device[0].model == "virtio" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].scsi_hardware == "virtio-scsi-single"
    )
    error_message = "VM resources must follow site.vm and use the selected bridge with virtio devices."
  }
  assert {
    condition = (
      { for disk in proxmox_virtual_environment_vm.node["flow-lab-02"].disk : disk.interface => disk.size } == { scsi0 = 80, scsi1 = 100 } &&
      { for disk in proxmox_virtual_environment_vm.node["flow-lab-02"].disk : disk.interface => disk.serial } == { scsi0 = "flow-lab-02-os", scsi1 = "flow-lab-02-data" } &&
      output.machines["flow-lab-02"].osDisk == "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0" &&
      output.machines["flow-lab-02"].dataDisk == "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1" &&
      length(proxmox_virtual_environment_file.installer) == 0
    )
    error_message = "Disk slots must match the QEMU by-id paths and retain per-node serials; preuploaded ISOs must not be managed as uploads."
  }
}

run "explicit_cpu_model_is_preserved_without_automatic_reboot" {
  command = plan
  variables {
    site = run.inputs.site
    proxmox = merge(run.inputs.proxmox, {
      machines = { flow-lab-02 = { vmId = 172, cpuType = "host", installerIsoId = "local:iso/flow-lab-02.iso" } }
    })
  }
  assert {
    condition = (
      proxmox_virtual_environment_vm.node["flow-lab-02"].cpu[0].type == "host" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].reboot_after_update == false
    )
    error_message = "The selected CPU model must be preserved; activating it requires separate node maintenance."
  }
}

run "reject_cpu_property_injection" {
  command = plan
  variables {
    site = run.inputs.site
    proxmox = merge(run.inputs.proxmox, {
      machines = { flow-lab-02 = { vmId = 172, cpuType = "host,flags=+avx", installerIsoId = "local:iso/flow-lab-02.iso" } }
    })
  }
  expect_failures = [var.proxmox]
}

run "local_iso_is_checksummed_and_never_overwrites" {
  command = plan
  variables {
    site = run.inputs.site
    proxmox = merge(run.inputs.proxmox, {
      machines = { flow-lab-02 = { vmId = 172, installerIsoPath = abspath("tests/fixtures/mock-installer.iso") } }
    })
  }
  assert {
    condition = (
      proxmox_virtual_environment_file.installer["flow-lab-02"].overwrite == false &&
      proxmox_virtual_environment_file.installer["flow-lab-02"].source_file[0].checksum == filesha256("tests/fixtures/mock-installer.iso") &&
      proxmox_virtual_environment_file.installer["flow-lab-02"].source_file[0].file_name == "flow-like-flow-lab-02-${substr(filesha256("tests/fixtures/mock-installer.iso"), 0, 16)}.iso" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].cdrom[0].interface == "ide2" &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].cdrom[0].file_id == proxmox_virtual_environment_file.installer["flow-lab-02"].id &&
      proxmox_virtual_environment_vm.node["flow-lab-02"].boot_order == tolist(["scsi0", "ide2"])
    )
    error_message = "ISO uploads must be checksummed, refuse overwrite and attach the resulting file to bootable ide2."
  }
}

run "reject_excluded_existing_node" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { excludedNodeNames = ["flow-lab-01", "flow-lab-02"] })
  }
  expect_failures = [var.proxmox]
}

run "reject_excluded_vm_id" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { excludedVmIds = [171, 172] })
  }
  expect_failures = [var.proxmox]
}

run "reject_duplicate_vm_ids" {
  command = plan
  variables {
    site = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { machines = {
      flow-lab-02 = { vmId = 172, installerIsoId = "local:iso/flow-lab-02.iso" }
      flow-lab-03 = { vmId = 172, installerIsoId = "local:iso/flow-lab-03.iso" }
    } })
  }
  expect_failures = [var.proxmox]
}

run "reject_unknown_node" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { machines = { typo = { vmId = 174, installerIsoId = "local:iso/typo.iso" } } })
  }
  expect_failures = [var.site]
}

run "reject_non_integer_vm_id" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { machines = { flow-lab-02 = { vmId = 172.5, installerIsoId = "local:iso/flow-lab-02.iso" } } })
  }
  expect_failures = [var.proxmox]
}

run "reject_http_endpoint" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { endpoint = "http://pve.example.test:8006/" })
  }
  expect_failures = [var.proxmox]
}

run "reject_endpoint_credentials" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { endpoint = "https://user:password@pve.example.test:8006/" })
  }
  expect_failures = [var.proxmox]
}

run "reject_two_iso_sources" {
  command = plan
  variables {
    site = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { machines = { flow-lab-02 = {
      vmId = 172, installerIsoPath = abspath("tests/fixtures/mock-installer.iso"), installerIsoId = "local:iso/flow-lab-02.iso"
    } } })
  }
  expect_failures = [var.proxmox]
}

run "reject_missing_iso" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { machines = { flow-lab-02 = { vmId = 172 } } })
  }
  expect_failures = [var.proxmox]
}

run "reject_uuid_node_adoption" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site    = merge(run.inputs.site, { nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, { rootUUID = "already-installed" }) : node] })
  }
  expect_failures = [var.site]
}

run "reject_wrong_disk_path" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, { nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, {
      storage = { mode = "managed", osDisk = "/dev/sda", dataDisk = "/dev/sdb" }
    }) : node] })
  }
  expect_failures = [var.site]
}

run "reject_small_os_disk" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, { nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, {
      vm = { vcpus = 4, memoryMiB = 8192, osDiskGiB = 8, dataDiskGiB = 100 }
    }) : node] })
  }
  expect_failures = [var.site]
}

run "reject_storage_role_without_data_disk" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, { nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, {
      storage = { mode = "managed", osDisk = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0", dataDisk = null }
      vm      = { vcpus = 4, memoryMiB = 8192, osDiskGiB = 40, dataDiskGiB = 0 }
    }) : node] })
  }
  expect_failures = [var.site]
}

run "worker_can_omit_data_disk" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, { nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, {
      roles   = ["worker"]
      storage = { mode = "managed", osDisk = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0", dataDisk = null }
      vm      = { vcpus = 4, memoryMiB = 8192, osDiskGiB = 40, dataDiskGiB = 0 }
    }) : node] })
  }
  assert {
    condition     = length(proxmox_virtual_environment_vm.node["flow-lab-02"].disk) == 1
    error_message = "Worker-only VMs may omit the separate data disk."
  }
}

run "unselected_physical_node_needs_no_vm_sizing" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, {
      nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-01" ? merge(node, { vm = null }) : node]
    })
  }
  assert {
    condition     = length(proxmox_virtual_environment_vm.node) == 1
    error_message = "An unselected physical machine must not need VM sizing."
  }
}

run "backup_vm_accepts_32_gib_os_disk" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, { nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, {
      roles = ["backup"]
      vm    = { vcpus = 2, memoryMiB = 4096, osDiskGiB = 32, dataDiskGiB = 150 }
    }) : node] })
  }
  assert {
    condition     = [for disk in proxmox_virtual_environment_vm.node["flow-lab-02"].disk : disk.size if disk.interface == "scsi0"] == [32]
    error_message = "The backup VM profile must support its 32 GiB OS disk."
  }
}

run "reject_data_disk_without_storage_role" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, {
      nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, { roles = ["worker"] }) : node]
    })
  }
  expect_failures = [var.site]
}

run "reject_selected_node_without_vm_sizing" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, {
      nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, { vm = null }) : node]
    })
  }
  expect_failures = [var.site]
}

run "reject_weak_state_passphrase" {
  command = plan
  variables {
    site             = run.inputs.site
    proxmox          = run.inputs.proxmox
    state_passphrase = "short"
  }
  expect_failures = [var.state_passphrase]
}

run "reject_duplicate_static_ip" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, {
      nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, { ipv4 = "10.50.0.71" }) : node]
    })
  }
  expect_failures = [var.site]
}

run "reject_invalid_endpoint_port" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { endpoint = "https://pve.example.test:65536/" })
  }
  expect_failures = [var.proxmox]
}

run "reject_invalid_exclusion_id" {
  command = plan
  variables {
    site    = run.inputs.site
    proxmox = merge(run.inputs.proxmox, { excludedVmIds = [171.5] })
  }
  expect_failures = [var.proxmox]
}

run "reject_nonexistent_serial_based_alias" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, { nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, {
      storage = {
        mode     = "managed"
        osDisk   = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_flow-lab-02-os"
        dataDisk = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_flow-lab-02-data"
      }
    }) : node] })
  }
  expect_failures = [var.site]
}

run "reject_swapped_disk_slots" {
  command = plan
  variables {
    proxmox = run.inputs.proxmox
    site = merge(run.inputs.site, { nodes = [for node in run.inputs.site.nodes : node.name == "flow-lab-02" ? merge(node, {
      storage = {
        mode     = "managed"
        osDisk   = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1"
        dataDisk = "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0"
      }
    }) : node] })
  }
  expect_failures = [var.site]
}
