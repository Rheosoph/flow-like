terraform {
  required_version = ">= 1.13.0, < 2.0.0"

  required_providers {
    proxmox = {
      source  = "bpg/proxmox"
      version = "0.125.1"
    }
  }

  backend "local" {}

  # Keep these names stable: encrypted state records the key provider identity.
  encryption {
    key_provider "pbkdf2" "state_key" {
      passphrase = var.state_passphrase
    }
    method "aes_gcm" "state_cipher" {
      keys = key_provider.pbkdf2.state_key
    }
    state {
      method   = method.aes_gcm.state_cipher
      enforced = true
    }
    plan {
      method   = method.aes_gcm.state_cipher
      enforced = true
    }
  }
}

provider "proxmox" {
  endpoint = var.proxmox.endpoint
  insecure = false
  # Authentication comes from PROXMOX_VE_API_TOKEN, never the public inventory.
}
