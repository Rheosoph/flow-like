variable "state_passphrase" {
  description = "Recovery passphrase supplied through TF_VAR_state_passphrase. Keep an independent recovery copy."
  type        = string
  sensitive   = true
  ephemeral   = true
  nullable    = false

  validation {
    condition     = length(var.state_passphrase) >= 32
    error_message = "TF_VAR_state_passphrase must contain at least 32 characters."
  }
}

variable "site" {
  description = "Public site inventory. Only names explicitly selected in proxmox.machines are provisioned."
  type = object({
    schemaVersion = number
    nodes = list(object({
      name            = string
      system          = string
      hardwareProfile = optional(string, "generic")
      roles           = list(string)
      ipv4            = string
      rootUUID        = optional(string)
      efiUUID         = optional(string)
      dataUUID        = optional(string)
      storage = optional(object({
        mode     = string
        osDisk   = optional(string)
        dataDisk = optional(string)
      }))
      vm = optional(object({
        vcpus       = number
        memoryMiB   = number
        osDiskGiB   = number
        dataDiskGiB = number
      }))
    }))
  })
  nullable = false

  validation {
    condition     = var.site.schemaVersion == 1
    error_message = "Only site schemaVersion 1 is supported."
  }
  validation {
    condition     = length(distinct([for node in var.site.nodes : node.name])) == length(var.site.nodes)
    error_message = "Site node names must be unique."
  }
  validation {
    condition     = length(distinct([for node in var.site.nodes : node.ipv4])) == length(var.site.nodes)
    error_message = "Site node IPv4 addresses must be unique."
  }
  validation {
    condition     = alltrue([for name in keys(var.proxmox.machines) : contains([for node in var.site.nodes : node.name], name)])
    error_message = "Every selected machine name must exist in the site inventory."
  }
  validation {
    condition = alltrue([
      for node in var.site.nodes : (
        node.hardwareProfile == "proxmox" && node.system == "x86_64-linux" &&
        can(regex("^[a-z]([a-z0-9-]{0,13}[a-z0-9])?$", node.name)) &&
        node.rootUUID == null && node.efiUUID == null && node.dataUUID == null &&
        try(node.storage.mode == "managed", false)
      ) if contains(keys(var.proxmox.machines), node.name)
    ])
    error_message = "Provisioned nodes must be fresh x86_64-linux Proxmox nodes with managed storage, no UUIDs and names of 1 to 15 lowercase letters, digits or hyphens."
  }
  validation {
    condition = alltrue([
      for node in var.site.nodes : try((
        try(node.storage.osDisk == "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0", false) &&
        (node.vm.dataDiskGiB > 0 ?
          try(node.storage.dataDisk == "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1", false) :
        try(node.storage.dataDisk == null, false))
      ), false) if contains(keys(var.proxmox.machines), node.name)
    ])
    error_message = "Managed osDisk/dataDisk paths must use the QEMU by-id aliases ending in drive-scsi0 and drive-scsi1 respectively. The installer separately verifies <name>-os/data serials. Omit dataDisk when dataDiskGiB is zero."
  }
  validation {
    condition = alltrue([
      for node in var.site.nodes : try((
        node.vm.vcpus >= 2 && node.vm.vcpus <= 128 && floor(node.vm.vcpus) == node.vm.vcpus &&
        node.vm.memoryMiB >= 2048 && node.vm.memoryMiB <= 1048576 && node.vm.memoryMiB % 128 == 0 &&
        node.vm.osDiskGiB >= 32 && node.vm.osDiskGiB <= 4096 && floor(node.vm.osDiskGiB) == node.vm.osDiskGiB &&
        node.vm.dataDiskGiB >= 0 && node.vm.dataDiskGiB <= 65536 && floor(node.vm.dataDiskGiB) == node.vm.dataDiskGiB &&
        ((contains(node.roles, "storage") || contains(node.roles, "backup")) == (node.vm.dataDiskGiB > 0))
      ), false) if contains(keys(var.proxmox.machines), node.name)
    ])
    error_message = "VMs require integer vcpus 2..128, memory 2048..1048576 MiB in multiples of 128, OS disk 32..4096 GiB and data disk 0..65536 GiB. A data disk is required only for storage/backup nodes."
  }
  validation {
    condition = alltrue([
      for node in var.site.nodes : can(cidrhost("${node.ipv4}/32", 0)) && can(regex("^[0-9.]+$", node.ipv4))
      if contains(keys(var.proxmox.machines), node.name)
    ])
    error_message = "Provisioned nodes require a valid static IPv4 address."
  }
}

variable "proxmox" {
  description = "Non-secret Proxmox connection and explicit new-machine selection. Existing nodes and VM IDs must be excluded."
  type = object({
    endpoint          = string
    nodeName          = string
    bridge            = optional(string, "vmbr1")
    datastoreId       = string
    isoDatastoreId    = optional(string, "local")
    excludedNodeNames = list(string)
    excludedVmIds     = optional(list(number), [])
    machines = map(object({
      vmId             = number
      cpuType          = optional(string, "x86-64-v3")
      installerIsoPath = optional(string)
      installerIsoId   = optional(string)
    }))
  })
  nullable = false

  validation {
    condition = (
      can(regex("^https://[A-Za-z0-9][A-Za-z0-9.-]*(:[0-9]{1,5})?/?$", var.proxmox.endpoint)) &&
      try(tonumber(regex(":([0-9]+)/?$", var.proxmox.endpoint)[0]), 443) >= 1 &&
      try(tonumber(regex(":([0-9]+)/?$", var.proxmox.endpoint)[0]), 443) <= 65535
    )
    error_message = "Proxmox endpoint must use HTTPS with a hostname or IPv4 address and optional port, without credentials or /api2/json."
  }
  validation {
    condition = alltrue([
      for value in [var.proxmox.nodeName, var.proxmox.bridge, var.proxmox.datastoreId, var.proxmox.isoDatastoreId] :
      can(regex("^[A-Za-z][A-Za-z0-9._-]{0,62}$", value))
    ])
    error_message = "Node, bridge and datastore names must start with a letter and contain only letters, digits, dot, underscore or hyphen."
  }
  validation {
    condition     = length(var.proxmox.machines) > 0
    error_message = "Select at least one new machine."
  }
  validation {
    condition = (
      alltrue([for name in var.proxmox.excludedNodeNames : can(regex("^[a-z]([a-z0-9-]{0,61}[a-z0-9])?$", name))]) &&
      alltrue([for id in var.proxmox.excludedVmIds : id >= 100 && id <= 999999999 && floor(id) == id])
    )
    error_message = "Exclusions require valid node names and integer VM IDs from 100 through 999999999."
  }
  validation {
    condition = (
      length(setintersection(toset(keys(var.proxmox.machines)), toset(var.proxmox.excludedNodeNames))) == 0 &&
      alltrue([for machine in values(var.proxmox.machines) : !contains(var.proxmox.excludedVmIds, machine.vmId)])
    )
    error_message = "Selected machines intersect excluded node names or VM IDs. Existing machines must not be adopted."
  }
  validation {
    condition = (
      alltrue([for machine in values(var.proxmox.machines) : machine.vmId >= 100 && machine.vmId <= 999999999 && floor(machine.vmId) == machine.vmId]) &&
      length(distinct([for machine in values(var.proxmox.machines) : machine.vmId])) == length(var.proxmox.machines)
    )
    error_message = "Selected VM IDs must be unique integers from 100 through 999999999. Check the Proxmox host for existing allocations before apply."
  }
  validation {
    condition = alltrue([
      for machine in values(var.proxmox.machines) :
      can(regex("^[A-Za-z][A-Za-z0-9._-]{0,62}$", machine.cpuType))
    ])
    error_message = "cpuType must be a Proxmox CPU model name, such as x86-64-v3 or host. Confirm that every destination host supports it."
  }
  validation {
    condition = alltrue([
      for machine in values(var.proxmox.machines) :
      (machine.installerIsoPath != null) != (machine.installerIsoId != null)
    ])
    error_message = "Each machine needs exactly one installerIsoPath or installerIsoId."
  }
  validation {
    condition = alltrue([
      for machine in values(var.proxmox.machines) : machine.installerIsoPath == null ? true :
      (can(regex("^/[^\\r\\n]+[.]iso$", machine.installerIsoPath)) && fileexists(machine.installerIsoPath))
    ])
    error_message = "installerIsoPath must be an absolute path to an existing local .iso file. Build the node installer first."
  }
  validation {
    condition = alltrue([
      for machine in values(var.proxmox.machines) : machine.installerIsoId == null ? true :
      can(regex("^[A-Za-z][A-Za-z0-9._-]*:iso/[A-Za-z0-9._-]+[.]iso$", machine.installerIsoId))
    ])
    error_message = "installerIsoId must be a preuploaded Proxmox ISO ID such as local:iso/flow-lab-02.iso."
  }
}
