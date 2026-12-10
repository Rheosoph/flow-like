locals {
  selected_nodes = { for node in var.site.nodes : node.name => node if contains(keys(var.proxmox.machines), node.name) }
  uploaded_isos  = { for name, machine in var.proxmox.machines : name => machine if machine.installerIsoPath != null }
}

resource "proxmox_virtual_environment_file" "installer" {
  for_each = local.uploaded_isos

  content_type = "iso"
  datastore_id = var.proxmox.isoDatastoreId
  node_name    = var.proxmox.nodeName
  overwrite    = false

  source_file {
    path      = each.value.installerIsoPath
    checksum  = filesha256(each.value.installerIsoPath)
    file_name = "flow-like-${each.key}-${substr(filesha256(each.value.installerIsoPath), 0, 16)}.iso"
  }

  lifecycle {
    prevent_destroy = true
  }
}

resource "proxmox_virtual_environment_vm" "node" {
  for_each = local.selected_nodes

  name        = each.key
  description = "FlowLike managed infrastructure. Install NixOS explicitly after reviewing the target disks."
  node_name   = var.proxmox.nodeName
  vm_id       = var.proxmox.machines[each.key].vmId
  tags        = ["flow-like", "nixos"]

  bios          = "ovmf"
  machine       = "q35"
  scsi_hardware = "virtio-scsi-single"
  # Empty OS disks fall through to the installer; installed disks boot first.
  boot_order = ["scsi0", "ide2"]
  started    = true
  on_boot    = true

  # Resizing a VM must not silently reboot a running cluster node.
  reboot_after_update                  = false
  stop_on_destroy                      = false
  delete_unreferenced_disks_on_destroy = false

  agent {
    enabled = false
  }
  cpu {
    cores = each.value.vm.vcpus
    type  = var.proxmox.machines[each.key].cpuType
  }
  memory {
    dedicated = each.value.vm.memoryMiB
    floating  = 0
  }
  efi_disk {
    datastore_id      = var.proxmox.datastoreId
    file_format       = "raw"
    type              = "4m"
    pre_enrolled_keys = false
  }
  # QEMU's by-id alias uses drive-scsi0; the installer checks serial separately.
  disk {
    datastore_id = var.proxmox.datastoreId
    interface    = "scsi0"
    size         = each.value.vm.osDiskGiB
    serial       = "${each.key}-os"
    file_format  = "raw"
    iothread     = true
    discard      = "on"
  }
  dynamic "disk" {
    for_each = each.value.vm.dataDiskGiB > 0 ? [each.value.vm.dataDiskGiB] : []
    content {
      datastore_id = var.proxmox.datastoreId
      interface    = "scsi1"
      size         = disk.value
      serial       = "${each.key}-data"
      file_format  = "raw"
      iothread     = true
      discard      = "on"
    }
  }
  cdrom {
    # Provider 0.125.1 attaches file_id; its deprecated enabled flag is unused.
    file_id   = var.proxmox.machines[each.key].installerIsoId != null ? var.proxmox.machines[each.key].installerIsoId : proxmox_virtual_environment_file.installer[each.key].id
    interface = "ide2"
  }
  network_device {
    bridge = var.proxmox.bridge
    model  = "virtio"
  }
  operating_system {
    type = "l26"
  }

  lifecycle {
    prevent_destroy = true
  }
}
