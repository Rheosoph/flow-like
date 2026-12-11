output "machines" {
  description = "Provisioned VM identities and intended static addresses. OS installation remains an explicit separate step."
  value = {
    for name, node in local.selected_nodes : name => {
      vmId      = proxmox_virtual_environment_vm.node[name].vm_id
      nodeName  = var.proxmox.nodeName
      ipv4      = node.ipv4
      osDisk    = node.storage.osDisk
      dataDisk  = node.storage.dataDisk
      bootOrder = proxmox_virtual_environment_vm.node[name].boot_order
      installer = proxmox_virtual_environment_vm.node[name].cdrom[0].file_id
    }
  }
}
