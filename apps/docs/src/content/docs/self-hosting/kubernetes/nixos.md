---
title: NixOS cluster bootstrap
description: Install NixOS Kubernetes nodes, configure internal access, and prepare encrypted control-plane recovery.
sidebar:
  order: 11.5
---

Use one site inventory to install Flow-Like Kubernetes nodes on fresh VMs or
physical servers. OpenTofu can create the Proxmox VMs; supplied machines enter
the same installation flow once they boot a NixOS installer. Start with one
node and add capacity after measuring representative workloads.

The path is **inventory → machine and installer → inspect → install → platform
checks**. Disko declares the disk layout, and nixos-anywhere performs the selected
installation over SSH. You identify whole disks once; the managed workflow
partitions, formats and mounts them without copying filesystem UUIDs. Subsequent
OS changes use `nixos-rebuild`.

NixOS makes the installed OS repeatable. It still needs correct network facts,
console access and a trusted SSH identity for the first installation. Installing
the Nix package manager on an existing Ubuntu server does not replace its OS.
Agree on OS replacement before preparing that machine; keeping Ubuntu requires
a separate host setup. The [Flow-Like Helm installation](/self-hosting/kubernetes/installation/)
can use any cluster that meets its prerequisites.

These instructions cover the host, Kubernetes foundation, internal access,
encrypted control-plane backups and a bounded application recovery rehearsal.
Independent copies and whole-site disaster recovery require separate procedures.
The x86_64 UEFI Proxmox VE 9.1.1 lab has verified three Ready
control-plane/etcd nodes, preserved SSH identities, and gVisor execution with a
Longhorn volume replicated across three nodes. Its data marker survived Pod
replacement and a cordoned node reboot, including rescheduling to another node.
The backup host's boot, data mount, key-only SSH, encrypted control-plane archive
and archive extraction were also checked. An isolated fixture verified PostgreSQL
dump/restore, ownership and grants, volume archive comparison and guarded cleanup.
A representative application backup and restore remains a deployment acceptance
check. Disposable QEMU tests additionally cover ISO boot and the
managed disk layout; installation on generic physical servers remains untested.

## 1. Prepare the machine requirements and controller

The controller is the workstation or Linux machine from which you run the
commands. The target is the fresh machine being installed.

| Target requirement | First-node lab allocation |
| --- | --- |
| Architecture and boot | x86_64, UEFI, Secure Boot disabled |
| CPU and memory | 4 CPU cores or vCPU, 8 GiB RAM |
| Disks | Blank 80 GiB OS disk and separate blank 100 GiB data disk |
| Network | One interface with static IPv4 and a gateway in the same subnet |
| Access | Local, hypervisor or remote-management console; SSH from the controller |

The kubelet keeps part of each node out of the scheduler's allocatable resources,
so Pods cannot be packed onto what the OS and K3s use. A control-plane node,
which also runs etcd and the API server, reserves 500m CPU and 1.25 GiB, and a
worker reserves 300m CPU and 640 MiB. An 8 GiB, 4-CPU control-plane node then
offers Pods about 6.2 GiB and 3.5 CPUs. Applying the reservations to an
installed node restarts K3s; its running Pods keep running.

The OS disk holds Nix generations and the Kubernetes image cache, including old
images retained for rollback. The separate data disk holds Longhorn volumes.
Free space on the data disk cannot cover an OS disk shortage. The example reserves
80 GiB for the OS so image imports and upgrades have room to overlap. Changing
`vm.osDiskGiB` provisions a larger virtual disk; an existing machine also needs
its root partition and filesystem grown through a reviewed host procedure.

Confirm the address, prefix, gateway, DNS servers, interface and any network
VLAN. The inventory supports `/8` through `/30`; provider-specific `/32` routing
needs another network configuration. Host, Pod, Service, VPN and routed customer
networks must not overlap. The examples use `172.20.0.0/16` for Pods and
`172.21.0.0/16` for Services; verify both at the site.

Allow controlled outbound access to Nix package sources, release archives, Helm
repositories and container registries. The Kubernetes API uses internal TCP
port 6443. Workflow access to AI APIs and integrations is configured later.

For managed installation, use x86_64 Linux, ARM64 Linux or Apple Silicon macOS
with [Nix installed](https://nixos.org/download/). Building a boot ISO additionally
requires an x86_64 Linux builder. Run that build on a Linux controller, or configure
a [remote Nix builder](https://nix.dev/manual/nix/stable/advanced-topics/distributed-builds)
for your workstation. The installed OS is built on the target during installation.

From the repository root, enter the tool environment and check access to the
host tools:

```bash
nix --extra-experimental-features 'nix-command flakes' \
  develop "path:$PWD/apps/backend/kubernetes/nix"
python3 --version
ssh -V
openssl version
tofu version
helm version --short
kubectl version --client
```

The Proxmox module requires OpenTofu `>= 1.13.0, < 2.0.0`. Kubernetes is pinned to
1.35; use `kubectl` within one minor release, following the
[Kubernetes version policy](https://kubernetes.io/releases/version-skew-policy/#kubectl).

The examples below start a **new cluster**. To extend the installed lab, keep its
existing inventory and use the [expansion procedure](#routine-changes-and-expansion).
Choose the real node name and IP, then create separate configuration and private
state directories:

```bash
export FLOW_NODE=flow-lab-01
export FLOW_NODE_IP=10.50.0.71
export FLOW_SOURCE="$HOME/.config/flow-like/lab"
export FLOW_PRIVATE="$HOME/.local/state/flow-like/lab"
export FLOW_SITE="$FLOW_SOURCE/site.json"
export FLOW_BUNDLE="$FLOW_SOURCE/bundle-001"
export FLOW_SSH_KEY="$HOME/.ssh/flow-like-lab"
export FLOW_KNOWN_HOSTS="$FLOW_PRIVATE/known_hosts"
umask 077
install -d -m 0700 "$FLOW_SOURCE/hardware" "$FLOW_PRIVATE" "$(dirname "$FLOW_SSH_KEY")"
if ! test -f "$FLOW_SSH_KEY"; then
  ssh-keygen -t ed25519 -a 64 -f "$FLOW_SSH_KEY"
fi
if test -z "${SSH_AUTH_SOCK:-}"; then
  eval "$(ssh-agent -s)"
fi
ssh-add "$FLOW_SSH_KEY"
touch "$FLOW_KNOWN_HOSTS"
chmod 0600 "$FLOW_KNOWN_HOSTS"
cat "$FLOW_SSH_KEY.pub"
```

Load the key into the agent so installation can use noninteractive SSH even
when the private key has a passphrase. The source directory holds public
configuration. Tokens, kubeconfig, SSH trust, provider state and encryption keys
belong in the private directory or your secret
manager. Never put private credentials inside a Nix bundle: its source enters
the Nix store.

## 2. Create the site inventory

Choose `proxmox` for VMs created by the supplied provider module; use `generic`
for other machines. This creates an incomplete example and refuses to overwrite
an existing file:

```bash
export FLOW_HARDWARE_PROFILE=generic # Use proxmox for provider-created VMs.
python3 apps/backend/kubernetes/scripts/nixos.py init \
  --profile single --hardware-profile "$FLOW_HARDWARE_PROFILE" \
  --storage-mode managed --output "$FLOW_SITE"
```

Edit `site.json` with the actual network values, node name and administrator
public key in `admin.sshAuthorizedKeys`. The example's `10.50.0.71/24` address and
`ens18` interface are lab values. A single-node site uses the bootstrap node's
IP for `cluster.apiServer`. With three or five control-plane nodes, you can
configure the [optional API virtual IP](#optional-api-virtual-ip) below. Set
`consoleKeyMap` if the console should use a layout other than `us`. For generic
hardware, identify its NIC and disk IDs in step 3 before completing these fields:

```json
"storage": {
  "mode": "managed",
  "osDisk": "/dev/disk/by-id/REPLACE_WITH_BOOT_DISK",
  "dataDisk": "/dev/disk/by-id/REPLACE_WITH_DATA_DISK"
}
```

Use distinct whole-disk IDs, never a `-part1` path. Storage and backup roles need
the data disk; other roles use `null`. Managed nodes omit `rootUUID`, `efiUUID`
and `dataUUID`. The Proxmox example uses
`/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0` for the OS disk and the
corresponding `drive-scsi1` path for data. These paths locate the disk slots;
preflight separately checks `lsblk` serials against `<node-name>-os` and
`<node-name>-data` to verify the intended node and disk. Its `vm` fields set CPU,
memory and disk capacity.

### Optional API virtual IP

A virtual IP gives Kubernetes clients one internal address that can move between
healthy control-plane nodes. The NixOS module uses keepalived, which checks each
node's local authenticated `/readyz` endpoint before advertising the address.
It supports three or five control-plane nodes on the same Layer 2 network,
including physical servers and VMs from different providers. The LAN must allow
unicast VRRP, IP protocol 112, between those nodes and gratuitous ARP updates.
Networks that prohibit these need a separate API load-balancer adapter; this
module does not configure one.

Reserve an unused address outside DHCP allocation, distinct from node, gateway,
DNS and ingress addresses. Choose a router ID from 1 through 255 that is unique
on this LAN. Confirm both with the network administrator; inventory validation
cannot detect another device using them. The node firewall already accepts
traffic between the declared Kubernetes peers on the configured interface.

For a new three-node inventory, choose `--profile ha-lab` instead of `single`
in step 2. That example also includes a separate backup node. Fill every node's
network and disk settings, then add `apiVirtualIP` to its cluster settings. For
example, on the lab network:

```json
"cluster": {
  "name": "flow-lab",
  "bootstrapNode": "flow-lab-01",
  "apiServer": "https://10.50.0.75:6443",
  "apiVirtualIP": {"address": "10.50.0.75", "routerId": 75},
  "podCIDR": "172.20.0.0/16",
  "serviceCIDR": "172.21.0.0/16",
  "tokenFile": "/var/lib/flow-like/secrets/k3s-token"
}
```

A fresh installation can use the VIP as `apiServer` from the start. Install the
bootstrap node first and verify the VIP's TLS certificate and `/readyz` response
before joining the remaining nodes. The configured VIP is included in each API
server's certificate. A returning node does not preempt the healthy owner.

For an existing cluster, first add `apiVirtualIP` while keeping `apiServer` at
the bootstrap IP. Use the bounded updater one node at a time, then verify every
server's certificate for the VIP and test address transfer by stopping and
restarting only keepalived on its current owner. Confirm that exactly one node
owns the address and all API servers and cluster nodes remain healthy.

Changing existing clients to the VIP is a separate reviewed migration. It
includes the node inventory, operator kubeconfigs, Cilium's API endpoint and
owned platform markers, plus any site records that pin the API URL. Preserve
previous values and a current etcd snapshot before the change. The node updater
automates each NixOS change; the bootstrap helpers do not automatically reconcile
this complete endpoint migration. Prepare and review its Helm changes and
rollback before applying them.

Multiple VMs on one physical host still lose service together if that host or
its storage fails. Spread production nodes across the required physical failure
domains and test recovery against the customer's outage requirements.

## 3. Get the selected machine into its installer

Choose the relevant route. Both end with a verified SSH connection to a fresh
NixOS installer. Merely booting an ISO does not format disks.

### Proxmox: create the VM with OpenTofu

Use `hardwareProfile: "proxmox"` in the inventory. Node names must be at most
15 characters. The initial adapter targets Proxmox VE 9.x, following the pinned
[provider's compatibility policy](https://github.com/bpg/terraform-provider-proxmox/blob/v0.125.1/README.md#compatibility-promise).
Verify the server's `/api2/json/version` response before the first live plan.
The provider needs an existing bridge and datastores; it does not
create network infrastructure or configure VLANs. Its VM uses q35, OVMF without
Secure Boot, VirtIO SCSI disks and a VirtIO NIC.
The adapter defaults to the `x86-64-v3` CPU model, which exposes AVX and AVX2
to the executor. Every hypervisor that may run the VM must support this model.
Set `machines.<name>.cpuType` to override it. `host` exposes the physical CPU's
features, but requires compatible destination CPUs and microcode for live
migration. Review [Proxmox CPU types](https://pve.proxmox.com/pve-docs/chapter-qm.html#_cpu_type)
before choosing a model for a customer cluster. A backup-only VM can use a
lower baseline; execution nodes must pass the runtime checks below.

Changing a running VM's CPU model requires a full shutdown and start to expose
the new features. The module disables automatic reboots. Review the OpenTofu
plan, then maintain one Kubernetes node at a time: drain its workloads, shut
down and start the VM, verify CPU flags and node/storage health, and uncordon
it before proceeding. Preserve etcd quorum and respect PodDisruptionBudgets.
A guest reboot alone may leave the old QEMU CPU model active.

Validate the inventory and build a per-node ISO. This ISO contains the static
network and administrator public keys, so DHCP and console key pasting are
unnecessary. Run the build with an x86_64 Linux builder available:

```bash
export FLOW_BOOTSTRAP="$FLOW_SOURCE/bootstrap-001"
python3 apps/backend/kubernetes/scripts/nixos.py validate --config "$FLOW_SITE"
python3 apps/backend/kubernetes/scripts/nixos.py render \
  --config "$FLOW_SITE" --installer-only --output "$FLOW_BOOTSTRAP"
nix --extra-experimental-features 'nix-command flakes' build \
  "path:$FLOW_BOOTSTRAP#packages.x86_64-linux.installer-$FLOW_NODE" \
  --out-link "$FLOW_SOURCE/iso-$FLOW_NODE"
```

The image is `iso-$FLOW_NODE/iso/flow-like-installer-$FLOW_NODE.iso`. If you built
it on another controller, copy the image to the machine that runs OpenTofu.
Create `$FLOW_SOURCE/proxmox.json` with actual provider values and the absolute
local ISO path:

```json
{
  "endpoint": "https://pve.example.com:8006/",
  "nodeName": "pve",
  "bridge": "vmbr1",
  "datastoreId": "local-lvm",
  "isoDatastoreId": "local",
  "excludedNodeNames": [],
  "excludedVmIds": [],
  "machines": {
    "flow-lab-01": {
      "vmId": 171,
      "cpuType": "x86-64-v3",
      "installerIsoPath": "/absolute/path/flow-like-installer-flow-lab-01.iso"
    }
  }
}
```

Only names in `machines` are selected. For the existing lab, exclude
`flow-lab-01` and select a fresh node such as `flow-lab-02`; retain the first
node's UUID-based configuration. The workspace renderer also excludes existing
UUID nodes automatically. An ISO already uploaded to Proxmox can use
`"installerIsoId": "local:iso/node.iso"` instead of `installerIsoPath`.

Render the workspace, which makes no provider calls:

```bash
export FLOW_TOFU="$FLOW_PRIVATE/proxmox"
python3 apps/backend/kubernetes/scripts/machines.py provision \
  --config "$FLOW_SITE" --provider-config "$FLOW_SOURCE/proxmox.json" \
  --output "$FLOW_TOFU"
```

Have the Proxmox administrator create a dedicated `@pve` service user and a
privilege-separated API token. Assign the following scoped permissions to
**both the user and token**: their effective rights are the intersection of
both ACLs. This policy covers this module's VM creation and ISO upload operations;
other provider features may need different permissions.

| ACL path | Permissions |
| --- | --- |
| `/vms/<new-vm-id>`, once for each selected new VM ID | `VM.Allocate`, `VM.Audit`, `VM.PowerMgmt`, `VM.Config.CPU`, `VM.Config.Memory`, `VM.Config.Disk`, `VM.Config.Network`, `VM.Config.CDROM`, `VM.Config.HWType`, `VM.Config.Options` |
| `/storage/<datastoreId>` | `Datastore.AllocateSpace`, `Datastore.Audit` |
| `/storage/<isoDatastoreId>` | `Datastore.AllocateTemplate`, `Datastore.Audit` |
| `/nodes/<nodeName>` | `Sys.Audit` |
| `/sdn/zones/localnetwork/<bridge>` | `SDN.Use` for the selected ordinary Linux bridge |

Keep the VM ACLs on the explicit IDs being provisioned, with no global `/`
administrator grant. For an SDN-managed network, have its administrator identify
the corresponding network ACL path. See
[Proxmox permissions and API tokens](https://pve.proxmox.com/pve-docs/chapter-pveum.html#pveum_tokens).
Load the token into `PROXMOX_VE_API_TOKEN` from your secret manager, using the
provider's `user@realm!token-id=secret` format. Keep it out of the public inventory
and Nix source.

Using that token, read `/api2/json/version` and
`/api2/json/access/permissions?path=/vms/<new-vm-id>`. Check each selected ID's
effective rights. Query a protected existing VM's path too and confirm the token
has no VM rights there before running a plan.

<details>
<summary>Verify the provider's HTTPS identity</summary>

Obtain the issuing CA through an authenticated management channel and verify it
with the administrator before adding it to the controller's trust store. The
endpoint hostname must match a name in the server certificate. Verify DNS points
that hostname to the intended Proxmox server; certificate trust alone does not
establish the hostname match.

On macOS, the provider uses native certificate trust. If Apple's `curl` selects
LibreSSL and cannot see the trusted Keychain certificate, explicitly select its
native TLS backend for this GET request:

```bash
CURL_SSL_BACKEND=secure-transport /usr/bin/curl \
  --fail --silent --show-error --output /dev/null \
  --write-out 'HTTPS %{http_code}\n' 'https://pve.example.com:8006/'
```

Expect a successful HTTPS response. This checks certificate trust and hostname
verification, not API permissions. Use the same hostname in `proxmox.json`;
keep TLS verification enabled in both the check and provider.

</details>

Create and retain a separate state-encryption passphrase once:

```bash
(umask 077; set -o noclobber; openssl rand -hex 32 > "$FLOW_PRIVATE/tofu-state-key")
export TF_VAR_state_passphrase="$(cat "$FLOW_PRIVATE/tofu-state-key")"
tofu -chdir="$FLOW_TOFU" init
tofu -chdir="$FLOW_TOFU" plan -out=reviewed.tfplan
```

Review the saved plan for the selected new VM IDs, disk sizes, bridge and ISO
uploads. Only then apply that plan:

```bash
tofu -chdir="$FLOW_TOFU" apply reviewed.tfplan
```

The VM boots the installer automatically and displays its SSH host fingerprint
on the console. Compare that fingerprint with the SSH prompt before accepting
the host key. To inspect the address or redisplay the fingerprint, run
`ip -br address` or `sudo ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` there.

```bash
export FLOW_INSTALLER_USER=root
ssh -i "$FLOW_SSH_KEY" -o IdentitiesOnly=yes \
  -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -o StrictHostKeyChecking=ask \
  "root@$FLOW_NODE_IP" true
```

Keep the workspace, encrypted state and its backups, provider lock file and
encryption passphrase in your recovery plan. Store a recovery copy of the
passphrase independently. When using `installerIsoPath`, retain the original
ISO at that path. Later plans verify its checksum even when only VM settings
change. Recover a missing ISO from its existing Proxmox storage object and
check it against the checksum recorded in state before planning again.
Regenerating this owned workspace preserves state; it does not import
existing VMs or authorize deleting them. Use a fresh saved plan after any input
change. VM and uploaded-ISO resources prevent destruction, so replacing an ISO
or a VM setting that requires recreation needs separately reviewed maintenance.
That guard does not prevent disk or hardware changes within an existing VM;
review every planned change, including existing machines.

### Supplied machine: boot the NixOS minimal ISO

Boot the [NixOS 26.11 minimal ISO for Intel/AMD](https://nixos.org/download/), after
verifying its checksum against the official release. Use the console to observe
the interface and disks. For a German console keyboard, first run `sudo loadkeys de`.

```bash
nixos-version
uname -m
test -d /sys/firmware/efi
ip -br link
lsblk -o NAME,SIZE,MODEL,SERIAL,FSTYPE,MOUNTPOINTS
ls -l /dev/disk/by-id/
sudo nmtui
```

Expect NixOS 26.11, `x86_64` and an EFI directory. In `nmtui`, edit the actual
Ethernet connection, choose **IPv4 Manual**, and enter the address with prefix,
gateway and DNS. Activate it, then check `ip -br address`, `ip route` and
`getent hosts cache.nixos.org`. Match the disk IDs to their size, model and serial,
and finish the inventory. Do not select disks containing an existing OS or data.

Set a temporary password for the live `nixos` account and display its fingerprint:

```bash
passwd
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
```

On the controller, compare the SSH prompt with that console fingerprint before
accepting it. Transfer your public key using the temporary password, then test
key-only login:

```bash
export FLOW_INSTALLER_USER=nixos
ssh -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -o StrictHostKeyChecking=ask \
  -o PubkeyAuthentication=no -o PreferredAuthentications=password \
  "nixos@$FLOW_NODE_IP" \
  'umask 077; mkdir -p "$HOME/.ssh"; cat >> "$HOME/.ssh/authorized_keys"' \
  < "$FLOW_SSH_KEY.pub"
ssh -i "$FLOW_SSH_KEY" -o IdentitiesOnly=yes \
  -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -o StrictHostKeyChecking=yes \
  -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no "nixos@$FLOW_NODE_IP"
```

The live account has passwordless `sudo`. Its temporary password is not installed
on the final system. Keep console access until administrator SSH works after boot.
If you already know this machine's NIC and disk IDs, you can build the per-node
ISO shown above and use its key-only `root` login instead. That avoids configuring
the installer's network and SSH account manually.

## 4. Inspect the machine and render its configuration

From the controller, confirm SSH works without prompts, validate the completed
inventory and inspect the target:

```bash
ssh -i "$FLOW_SSH_KEY" -o IdentitiesOnly=yes -o BatchMode=yes \
  -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -o StrictHostKeyChecking=yes \
  "$FLOW_INSTALLER_USER@$FLOW_NODE_IP" true
python3 apps/backend/kubernetes/scripts/nixos.py validate --config "$FLOW_SITE"
python3 apps/backend/kubernetes/scripts/machines.py inspect \
  --config "$FLOW_SITE" --node "$FLOW_NODE" \
  --identity "$FLOW_SSH_KEY" --known-hosts "$FLOW_KNOWN_HOSTS" \
  --ssh-user "$FLOW_INSTALLER_USER" --hardware-dir "$FLOW_SOURCE/hardware"
```

Inspection checks the live installer, UEFI boot, configured IP and prefix, disk
identities, capacity and absence of partitions, signatures or mounts. It changes
nothing on the target. It captures detected drivers and hardware settings into
`<node-name>.nix`; review and retain this file for generic hosts. Proxmox hosts
use the supplied QEMU profile instead.

Render a complete bundle into a fresh output directory:

```bash
python3 apps/backend/kubernetes/scripts/nixos.py render \
  --config "$FLOW_SITE" --hardware-dir "$FLOW_SOURCE/hardware" \
  --output "$FLOW_BUNDLE"
```

The bundle contains the public inventory, hardware descriptions, OS modules and
pinned `flake.lock`. An `--installer-only` bundle is only for building boot media;
complete generic host installation requires the captured hardware configuration.

## 5. Review and install this node

For the first cluster node, create a token outside the bundle. This command
refuses to overwrite an existing token:

```bash
(umask 077; set -o noclobber; openssl rand -hex 32 > "$FLOW_PRIVATE/k3s-token")
python3 apps/backend/kubernetes/scripts/machines.py install \
  --bundle "$FLOW_BUNDLE" --node "$FLOW_NODE" \
  --identity "$FLOW_SSH_KEY" --known-hosts "$FLOW_KNOWN_HOSTS" \
  --ssh-user "$FLOW_INSTALLER_USER" --token-file "$FLOW_PRIVATE/k3s-token"
```

This preflight evaluates the NixOS configuration and prints the selected node,
disks to format and a plan hash. It makes no target changes. Check the disk
serials and capacities, then repeat the
command with **`--apply --confirm-plan HASH`**, replacing `HASH` with that exact
printed value. The hash binds the reviewed bundle and observed disks; changed
inputs require another review.

The explicit apply uses pinned
[Disko](https://github.com/nix-community/disko) and
[nixos-anywhere](https://github.com/nix-community/nixos-anywhere) to partition and
format the selected blank disks: a 1 GiB EFI partition, ext4 root and a separate
ext4 data filesystem for storage or backup roles. It builds and installs NixOS, preserves SSH host keys,
and saves the public bundle at `/etc/nixos`. It places the token in its runtime
path with root ownership and mode `0600`, outside the Nix store. Keep the
controller's source and lock file too. Backup-only hosts omit `--token-file`;
joining nodes need the existing full secure server token, described below.

The installer does not reboot. After success, reboot explicitly through the
console or the installer SSH session. Boot from the installed disk; Proxmox's
configured boot order already tries that disk first. Connect as the configured
administrator, `operator` by default:

```bash
ssh -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -o StrictHostKeyChecking=yes \
  -i "$FLOW_SSH_KEY" "operator@$FLOW_NODE_IP"
sudo systemctl status k3s --no-pager
sudo findmnt /var/lib/longhorn
sudo k3s kubectl get nodes -o wide
```

Those checks are for the first combined Kubernetes/storage node. On a backup-only
host, verify `sudo findmnt /var/lib/flow-like-backup`; it runs no K3s service and
does not join the cluster. Worker-only nodes have no administrative kubeconfig;
check their registration from the controller or an existing control-plane node.

Password and root SSH logins are disabled; the administrator uses its SSH key
and passwordless `sudo`. A node may remain `NotReady` until Cilium is installed.
The managed installer refuses partitioned disks and installed systems, including
partially completed attempts. Configuration evaluation runs before formatting;
the full OS build runs afterward, so download or build failures can leave a
partially installed target. Inspect an interrupted installation before any
recovery; rerunning the wrapper is not an automatic erase-and-retry operation.

## 6. Install and verify the cluster foundation

On the workstation, save the administrative kubeconfig outside the bundle:

```bash
export FLOW_KUBECONFIG="$FLOW_PRIVATE/kubeconfig"
(umask 077; set -o noclobber; ssh -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -i "$FLOW_SSH_KEY" "operator@$FLOW_NODE_IP" \
  sudo cat /etc/rancher/k3s/k3s.yaml > "$FLOW_KUBECONFIG")
kubectl --kubeconfig "$FLOW_KUBECONFIG" config set-cluster default \
  --server "https://$FLOW_NODE_IP:6443"
kubectl --kubeconfig "$FLOW_KUBECONFIG" config rename-context default flow-lab
```

Review the platform plan, using the inventory's Pod CIDR, then repeat with
`--apply`:

```bash
python3 apps/backend/kubernetes/scripts/bootstrap-platform.py \
  --kubeconfig "$FLOW_KUBECONFIG" --context flow-lab \
  --server "https://$FLOW_NODE_IP:6443" \
  --pod-cidr 172.20.0.0/16 --replicas 1
```

The helper installs pinned Cilium, Kyverno admission handling for Longhorn's
NixOS host paths, and Longhorn. It verifies the explicit cluster target and TLS
and refuses to adopt an existing unmanaged network. Use `longhorn-r1` explicitly
for application volumes; it is not a global default StorageClass.

Run the functional check with a fresh state filename:

```bash
python3 apps/backend/kubernetes/scripts/verify-foundation.py \
  --kubeconfig "$FLOW_KUBECONFIG" --context flow-lab \
  --server "https://$FLOW_NODE_IP:6443" \
  --state "$FLOW_PRIVATE/foundation-001.json" prepare
```

The check creates an isolated test namespace, a 1 GiB Longhorn volume and a
gVisor Deployment. It writes a random marker, replaces the Pod and checks the
same data. Its private state file records ownership and the original node's
identity. Keep that file and the test volume through the reboot check.

For a planned reboot, use the node named by `prepare`, which is `$FLOW_NODE` in
this single-node setup. Cordon it before rebooting:

```bash
k() { kubectl --kubeconfig "$FLOW_KUBECONFIG" --context flow-lab "$@"; }
k cordon "$FLOW_NODE"
```

Reboot through the console or run `sudo reboot` in the node's SSH session. Once
`k get nodes` responds again, wait for readiness and uncordon the node so
replacement workloads can start:

```bash
k wait --for=condition=Ready "node/$FLOW_NODE" --timeout=300s
k uncordon "$FLOW_NODE"
python3 apps/backend/kubernetes/scripts/verify-foundation.py \
  --kubeconfig "$FLOW_KUBECONFIG" --context flow-lab \
  --server "https://$FLOW_NODE_IP:6443" \
  --state "$FLOW_PRIVATE/foundation-001.json" verify --after-reboot
```

Verification requires a changed boot ID on the original node and the original
marker on the healthy volume. It never rewrites the marker. After it passes,
run the same helper with `cleanup` in place of `verify --after-reboot`; it removes
only its recorded test resources, including the retained Longhorn volume. Keep
the state file as a record and use a new filename for another test.

Prepare internal access and recovery below before deploying application data.
For the small lab, begin with one active execution and one warm slot and measure
memory use before increasing either.

## 7. Configure internal access

Reserve an unused LAN address for application ingress, separate from node
addresses and the Kubernetes API endpoint. MetalLB announces it through ARP, so
the selected nodes and interfaces must share a LAN segment that allows those
announcements. Routed cloud networks need their own load-balancer adapter.

Save a public `access.json` under `$FLOW_SOURCE`, replacing this example's
network, node names and domains with the site's values:

```json
{
  "schemaVersion": 1,
  "context": "flow-lab",
  "server": "https://10.50.0.71:6443",
  "ingress": {
    "address": "10.50.0.76",
    "networkCIDR": "10.50.0.0/24",
    "interfaces": ["ens18"],
    "nodes": ["flow-lab-01", "flow-lab-02", "flow-lab-03"],
    "replicas": 2
  },
  "dns": {
    "mode": "coredns-hosts",
    "names": ["app.flow-like.home.arpa", "api.flow-like.home.arpa", "s3.flow-like.home.arpa", "signaling.flow-like.home.arpa"]
  },
  "tls": {
    "mode": "private-ca",
    "namespace": "flow-like",
    "secretName": "flow-like-tls"
  }
}
```

For one node, select only that node and set `replicas` to `1`. For a customer
network, prefer existing internal DNS with `dns.mode: external` and a certificate
from the customer's PKI. `tls.mode: existing-secret` requires the matching TLS
Secret to exist in the application namespace and leaves its renewal to that PKI.

For a lab private CA, review the plan, create the signing key in a new private
directory, then apply:

```bash
python3 apps/backend/kubernetes/scripts/bootstrap-access.py --config "$FLOW_SOURCE/access.json"
python3 apps/backend/kubernetes/scripts/bootstrap-access.py --init-ca "$FLOW_PRIVATE/ingress-ca"
python3 apps/backend/kubernetes/scripts/bootstrap-access.py \
  --config "$FLOW_SOURCE/access.json" --kubeconfig "$FLOW_KUBECONFIG" \
  --ca-dir "$FLOW_PRIVATE/ingress-ca" --apply
```

This installs pinned MetalLB and Traefik releases, plus cert-manager for private
CA mode. It creates certificate and address-pool resources and optional Pod DNS
overrides. It does not create application Ingress objects. Use the plan's
`applicationValues` with the application's hostnames and TLS Secret when deploying
the [Helm chart](/self-hosting/kubernetes/helm/).

Complete these site-specific steps before signing in:

1. Make every listed hostname resolve to the ingress address on client devices.
   `coredns-hosts` changes Pod DNS only. Use internal DNS for shared deployments;
   a hosts-file entry is sufficient for a single lab workstation.
2. Verify the private CA fingerprint through a trusted channel, then install
   only `ca.crt` into the client OS/browser trust store. Keep `ca.key` private
   and recoverable. Trusting the CA does not configure DNS.
3. Set `global.trustBundle.configMapName: flow-like-trust` in application values
   for private CA mode. The helper supplies the public CA plus a pinned public
   root bundle; chart mounts and runtime execution Jobs can then trust internal
   HTTPS without losing public endpoint trust.
4. Allow browser and application access to the chosen identity provider. After
   deployment, check HTTPS using real hostnames and verify the certificate chain.
   Do not bypass certificate validation to complete a login test.

Administrative interfaces stay on localhost until the site supplies
authentication and access policy. For example, keep this command running and
open `http://127.0.0.1:8081` for Longhorn:

```bash
kubectl --kubeconfig "$FLOW_KUBECONFIG" --context flow-lab \
  -n longhorn-system port-forward --address 127.0.0.1 service/longhorn-frontend 8081:80
```

The Kubernetes control plane is managed through the private kubeconfig and
`kubectl`; no Kubernetes dashboard is installed by this procedure.
After deploying the application, use the [monitoring access commands](/self-hosting/kubernetes/monitoring/#access-the-monitoring-services)
and [RustFS console instructions](/self-hosting/kubernetes/monitoring/#access-the-rustfs-console)
to open its operational interfaces through localhost tunnels.

## 8. Enable control-plane backups

Install a separate backup-role node with its data disk mounted at
`/var/lib/flow-like-backup`. Verify its SSH host key through the console or another
trusted channel and add it to `$FLOW_KNOWN_HOSTS`. The source is the inventory's
`cluster.bootstrapNode`. Credentials and snapshot contents stay on the servers.

First generate the source's dedicated transfer key and backup password:

```bash
python3 apps/backend/kubernetes/scripts/backup-control-plane.py prepare \
  --config "$FLOW_SITE" --identity "$FLOW_SSH_KEY" \
  --known-hosts "$FLOW_KNOWN_HOSTS" --apply
```

Add this optional object at the top level of `site.json`. Use the printed public
transfer key, the backup server's verified Ed25519 host public key and an operator
public key whose private key is recoverable independently of the cluster:

```json
{
  "controlPlaneBackup": {
    "enabled": true,
    "targetNode": "flow-backup-01",
    "sshHostKey": "ssh-ed25519 REPLACE_WITH_VERIFIED_BACKUP_HOST_KEY",
    "sshClientPublicKey": "ssh-ed25519 REPLACE_WITH_GENERATED_TRANSFER_KEY",
    "recoveryRecipient": "ssh-ed25519 REPLACE_WITH_OPERATOR_PUBLIC_KEY",
    "dailyAt": "03:30",
    "keepDaily": 7,
    "keepWeekly": 4,
    "keepMonthly": 6,
    "checkDataPercent": 5
  }
}
```

Validate and render a fresh bundle, then follow
[routine changes](#routine-changes-and-expansion) to rebuild the backup target
first and source second. The target accepts the dedicated key only from the
source IP, restricts it to SFTP, and confines it to the backup data directory.
The source timer waits for explicit repository initialization.

Run these commands from the controller after both rebuilds:

```bash
for operation in init backup restore-check; do
  python3 apps/backend/kubernetes/scripts/backup-control-plane.py "$operation" \
    --config "$FLOW_SITE" --identity "$FLOW_SSH_KEY" \
    --known-hosts "$FLOW_KNOWN_HOSTS" --apply || break
done
```

Expect an encrypted Restic snapshot, then a verified restore directory under
`/var/lib/flow-like/control-plane-backup/restores/` on the source. It contains the
etcd snapshot, matching full K3s server token, public Nix configuration and a
checksum manifest. `restore-check` uses a new root-only directory and never
resets etcd or changes the live cluster. Inspect and remove old verification
directories after recording the result; they consume source disk space.

On the source, monitor the schedule and last result:

```bash
sudo systemctl list-timers 'flow-like-*'
sudo systemctl status flow-like-control-plane-backup.service
sudo journalctl -u flow-like-control-plane-backup.service --since yesterday
sudo journalctl -u flow-like-control-plane-backup-check.service --since -8d
```

The default schedule is 03:30 UTC with up to five minutes of jitter. Retention
keeps seven daily, four weekly and six monthly backups (`keepMonthly: 0` disables
the monthly tier). Each run checks repository metadata. A weekly job on Sundays at
05:00 UTC also downloads and decrypts a random `checkDataPercent` share (default
5%) of the stored data. All scheduled backup jobs on the source share one lock, so
a long run delays the next job instead of overlapping it. Repeat `restore-check`
after configuration changes and periodically to read and validate an actual
recovery archive. Alerting is not configured by this helper. It preserves
pre-existing local snapshots and bounds only its own local copies.

The backup host stores an age-encrypted copy of the Restic password at
`/var/lib/flow-like-backup/control-plane/escrow/restic-password.age`. After loss of
the source, the operator's matching SSH private key can decrypt that envelope
on a recovery controller or replacement server. Keep that key in independent
custody, then use Restic to restore an archive into a fresh private directory.
The target repository is `/var/lib/flow-like-backup/control-plane/repository`.
Follow the [K3s recovery procedure](https://docs.k3s.io/datastore/backup-restore)
with the restored token only after isolating the replacement cluster. This helper
automates archive verification, not destructive etcd recovery or join-token rotation.

### Use an external S3 or Azure backup repository

Both backup helpers can write directly to an external S3-compatible bucket or an
Azure Blob Storage container over HTTPS. Restic encrypts the database dump,
object-store files and recovery metadata on the source server before upload. The
cloud service receives only ciphertext and encrypted repository keys. A stolen
bucket or a compromised provider account cannot read the backups: the password
that unlocks those keys exists only on the source node and in an age envelope
that only the operator's offline private key decrypts. This selects the
destination of a backup; it does not mirror an existing SFTP repository.

Create a private bucket or container outside the cluster and use a separate one
from the application's locked storage. Restic deletes temporary lock objects even
when pruning is disabled, so a blanket Object Lock or container immutability
policy would block it. Provisioning and access policies remain operator steps;
the helpers do not create cloud accounts.

- **S3**: grant a dedicated identity bucket-location access, prefix-scoped
  listing, and object read, write and delete within its repository prefix. The
  [Restic S3 configuration](https://restic.readthedocs.io/en/stable/030_preparing_a_new_repo.html#s3-compatible-storage)
  describes provider endpoints and regions.
- **Azure**: create a StorageV2 account and a private container. Prefer a
  container-scoped SAS token with read, add, create, write, delete and list
  permissions and a planned expiry over the account key. Restic's
  [Azure backend](https://restic.readthedocs.io/en/stable/030_preparing_a_new_repo.html#microsoft-azure-blob-storage)
  always uses HTTPS. Set `endpointSuffix` only for sovereign clouds, such as
  `core.usgovcloudapi.net`; the default is `core.windows.net`.

The source holds credentials that can prune, so the repository is not immutable.
Provider-side blob versioning or soft delete adds a recovery window against a
compromised source without blocking Restic's own deletions.

For a new repository, replace the SFTP target fields with public coordinates:

```json
{
  "applicationBackup": {
    "enabled": true,
    "recoveryRecipient": "ssh-ed25519 REPLACE_WITH_OPERATOR_PUBLIC_KEY",
    "repository": {
      "type": "s3",
      "endpoint": "https://s3.eu-central-1.amazonaws.com",
      "bucket": "company-private-backups",
      "prefix": "flow-like/application",
      "region": "eu-central-1"
    }
  }
}
```

An Azure repository uses the storage account name, container and prefix:

```json
{
  "controlPlaneBackup": {
    "enabled": true,
    "recoveryRecipient": "ssh-ed25519 REPLACE_WITH_OPERATOR_PUBLIC_KEY",
    "repository": {
      "type": "azure",
      "accountName": "companybackups",
      "container": "flow-like-backups",
      "prefix": "flow-like/control-plane"
    }
  }
}
```

Use either structure for both backups, with distinct prefixes such as
`flow-like/application` and `flow-like/control-plane`, plus the normal
schedule/retention fields. The two repositories have separate passwords. A cloud
destination needs no backup-role VM, `targetNode`, `sshHostKey` or
`sshClientPublicKey`. Validation rejects credentials in these objects. A recorded
repository ID prevents silently switching an existing installation to another repository.
For a migration, retain the old repository, private directory and recovery copy;
plan and verify the replacement separately before changing a working schedule.
Do not delete `repository-id` to bypass a mismatch.

Run the relevant `prepare` command, then place cloud credentials **on the source
node**, outside `/etc/nixos` and Git. The file is `s3-credentials.json` or
`azure-credentials.json`, matching the repository type. For application backups,
create a private file without overwriting an existing file or symlink, then edit it:

```bash
sudo bash -c 'umask 077; set -o noclobber; test ! -L "$1" && : > "$1"' -- \
  /var/lib/flow-like/application-backup/private/s3-credentials.json
sudoedit /var/lib/flow-like/application-backup/private/s3-credentials.json
```

Enter one of these structures in the editor with the actual credentials:

```json
{
  "AWS_ACCESS_KEY_ID": "REPLACE_LOCALLY",
  "AWS_SECRET_ACCESS_KEY": "REPLACE_LOCALLY"
}
```

```json
{
  "AZURE_ACCOUNT_SAS": "REPLACE_LOCALLY"
}
```

S3 accepts an optional `AWS_SESSION_TOKEN` for temporary credentials. Azure needs
exactly one of `AZURE_ACCOUNT_SAS` or `AZURE_ACCOUNT_KEY`; the account name comes
from the public coordinates, and ambient Azure identities are never used. Renewing
temporary credentials and SAS tokens is an operator responsibility. For
control-plane backups use the corresponding
`/var/lib/flow-like/control-plane-backup/private/` directory. Only the Restic child
process receives these values. They are never command-line arguments, Nix store
inputs, Kubernetes Secrets or controller output. Use normal source-node SSH trust
for setup; the generated SFTP public key is unused for cloud repositories.

Render and update the source node, then use the same `init`, `backup` and
`restore-check` commands. Before relying on the first backup, keep an independent
offline copy of `private/restic-password.age` and the public repository coordinates.
Retain the matching operator SSH private key separately, offline and outside the
cloud account. For S3 and Azure, the helper keeps that encrypted password envelope
local and never uploads it. Losing both the source password and the independent
recovery copy makes the backup unusable. Never place the operator private key or
the decrypted password in the repository, bucket or container.

For recovery, decrypt the envelope locally with `age -d -i` on an isolated recovery
machine and write the result to a root-owned mode-0600 `restic-password` file.
Use the same coordinates and the recorded full snapshot or application-set ID.
The application `restore-check` reads the PostgreSQL dump and RustFS/Redis
volumes through the selected cloud transport and keeps restored services and
dispatch stopped. Retain the application resource allowlist with the recovery
instructions. These checks verify extraction and data contents; production
cutover and recovery of an entire independent site still require a separate rehearsal.

## 9. Prepare the application and identity provider

The [database helper](/self-hosting/kubernetes/scripts/#bootstrap-databasepy)
can provision PostgreSQL inside Kubernetes before installing Flow-Like. Start
with one instance and a 10 GiB volume for this lab; three instances provide a
separate database topology and require corresponding capacity. Choose the
prepared Longhorn StorageClass. Longhorn replicas do not provide PostgreSQL
failover, and neither layer replaces database backup.

Configure the two app registrations, delegated API permission and browser
callbacks using the shared [Microsoft Entra ID sign-in guide](/self-hosting/entra-id/).
Those identity steps apply to every deployment platform.

For this lab, copy `apps/backend/kubernetes/identity.example.json`, fill in the
public tenant, API and web application IDs and the four HTTPS origins, then use
[`prepare-application.py`](/self-hosting/kubernetes/scripts/#prepare-applicationpy).
It combines the identity, access and PostgreSQL inputs and preserves generated
credentials on repeat runs. Existing custom Hub configurations can use the
[shared authentication example](/self-hosting/entra-id/#5-configure-the-flow-like-hub).

Continue with [Flow-Like installation](/self-hosting/kubernetes/installation/),
using the runtime Hub file, database credentials, private ingress values and
pinned images that support these settings. Test login, an authenticated API
request, object upload/download and one representative workflow. Tenant consent,
DNS, client certificate trust and the first browser login remain manual steps.
After login, use the [first-administrator helper](/self-hosting/kubernetes/scripts/#bootstrap-adminpy)
to review and grant access to the intended account. The NATS browser connection
uses the API origin's `/nats` route and needs no additional hostname.

## 10. Prepare application backup and an isolated restore rehearsal

The application helper supports this lab's CloudNativePG PostgreSQL database,
single RustFS data volume and Redis data volume. It also encrypts the explicitly
selected Secrets, ConfigMaps, controller manifests and Helm values. Payloads
stream from the source node to a separate repository on the backup server or in
the cloud; the controller receives no backup payload or password.

| Mode | Writers | Consistency | Use |
| --- | --- | --- | --- |
| `hot` (default, nightly timer) | Keep running | PostgreSQL and Redis point-in-time; RustFS copied live | Daily recovery points without downtime |
| `cold` | Paused, then resumed | Whole set from one quiet moment | Maintenance windows, before upgrades or migrations |

A hot backup holds one exported PostgreSQL `REPEATABLE READ` snapshot: the row
counts used by the restore check and `pg_dump --snapshot` describe the same
instant. Redis writes a fresh `BGSAVE` RDB, packaged both as `dump.rdb` and as a
Redis 7 append-only base so the chart's AOF-enabled Redis loads it on restore.
RustFS files are read afterwards through a read-only reader Pod on the RustFS node.

RustFS has no snapshot API in this setup, so the hot copy is not atomic. Objects
written or replaced during the copy can be missing, from either version, or, for
multipart objects, internally inconsistent; objects deleted after the database
snapshot can be absent although rows still reference them. Copying objects after
the database keeps new rows from referencing objects that were never copied.
Pausing only RustFS would make uploads and runs fail for the whole copy, and an
S3 API export would need a separate restore format, so neither is the default.
Run a `cold` backup when you need a fully consistent object store, for example
before an upgrade, and keep one: retention always keeps the newest committed cold set.

Prepare a dedicated transfer identity on the source:

```bash
python3 apps/backend/kubernetes/scripts/backup-application.py prepare \
  --config "$FLOW_SITE" --identity "$FLOW_SSH_KEY" \
  --known-hosts "$FLOW_KNOWN_HOSTS" --apply
```

Add an `applicationBackup` object to `site.json` with `enabled`, `targetNode`,
`sshHostKey`, `sshClientPublicKey` and `recoveryRecipient`, using the same structure
as control-plane backup, or a [cloud repository](#use-an-external-s3-or-azure-backup-repository).
Use the newly printed transfer key; the two repositories must have different
transfer keys. Render and update the backup target first, then the source.
Initialize the repository:

```bash
python3 apps/backend/kubernetes/scripts/backup-application.py init \
  --config "$FLOW_SITE" --identity "$FLOW_SSH_KEY" \
  --known-hosts "$FLOW_KNOWN_HOSTS" --apply
```

Follow the [application backup helper](/self-hosting/kubernetes/scripts/#backup-applicationpy)
to derive the public resource allowlist from the exact Helm render, inspect live
resources, run a backup, and restore into a fresh namespace. Keep the rendered
manifest private because it can contain Secret values. Repeat configuration
review after changing chart values, image digests, database topology or credentials.

A backup copies only resources it can attribute to the release. Label any Secret
or ConfigMap you create by hand for the chart, such as an `existingSecret`, before
the next backup. Otherwise the run stops with "Allowlisted resource has no
recognized application ownership":

```bash
kubectl -n flow-like label secret my-provider-keys app.kubernetes.io/part-of=flow-like
```

To schedule hot backups, copy the reviewed allowlist into
`applicationBackup.application`. It holds only resource names, the cluster UID and
a digest-pinned image, and the source reads it from the Nix store. Schedule and
retention fields are optional:

```json
{
  "applicationBackup": {
    "enabled": true,
    "repository": { "type": "azure", "accountName": "companybackups", "container": "flow-like-backups", "prefix": "flow-like/application" },
    "dailyAt": "01:30",
    "keepDaily": 7,
    "keepWeekly": 4,
    "keepMonthly": 6,
    "checkDataPercent": 5,
    "application": "REPLACE_WITH_THE_JSON_OBJECT_WRITTEN_BY_CONFIGURE"
  }
}
```

Render and update the source. `flow-like-application-backup.timer` runs a hot
backup daily at `dailyAt` UTC (default 01:30, at least 60 minutes from the
control-plane time) and catches up after downtime. Without `application`, only
manual backups run. Each component is a separate Restic snapshot tagged with its
backup-set ID, and a set counts only once its completion manifest exists.
Retention applies `keepDaily`, `keepWeekly` and `keepMonthly` to whole committed
sets after each successful backup. It never splits a set, always keeps the newest
committed set and the newest cold set, and removes interrupted sets once a newer
set has committed. A weekly job reads `checkDataPercent` of the repository data.

```bash
sudo systemctl list-timers 'flow-like-application-backup*'
sudo journalctl -u flow-like-application-backup.service --since yesterday
```

A failed hot run pauses nothing and leaves its journal under
`/var/lib/flow-like/application-backup/operations/`; the next run removes a
leftover reader Pod. Active runs and autoscalers are allowed during hot backups.
A replaced controller or volume, or a changed allowlisted Secret or ConfigMap,
fails that night's set. Rehearse any committed set with `restore-check`.

The rehearsal creates fresh volumes in an explicit single-replica StorageClass,
starts an isolated PostgreSQL instance and compares table row counts and archived
file contents. Application services, integrations and restored Redis queues stay
stopped. Network policies deny ingress and egress. Inspect the result, then use
the recorded restore-operation ID for guarded cleanup. Reserve space for the
source data plus these temporary restore volumes before starting.

Prometheus and Grafana can remain running when explicitly excluded. Their Helm
configuration and referenced Secrets are included, but their PVC contents are
excluded: historical metrics and changes made only in Grafana's local database
will be lost. There is no point-in-time database recovery between backups or
automatic promotion of a restored application. Adjust retention after measuring
backup growth and recovery time.

## Routine changes and expansion

Change the controller's inventory and render a fresh bundle. Use the update
helper for an installed machine; the installation helper refuses existing targets.

```bash
export FLOW_BUNDLE="$FLOW_SOURCE/bundle-002"
export FLOW_UPDATE_PLAN="$FLOW_SOURCE/flow-lab-01-update-002.json"
python3 apps/backend/kubernetes/scripts/nixos.py validate --config "$FLOW_SITE"
python3 apps/backend/kubernetes/scripts/nixos.py render \
  --config "$FLOW_SITE" --hardware-dir "$FLOW_SOURCE/hardware" --output "$FLOW_BUNDLE"
python3 apps/backend/kubernetes/scripts/update-nixos.py plan \
  --bundle "$FLOW_BUNDLE" --node flow-lab-01 \
  --identity "$FLOW_SSH_KEY" --known-hosts "$FLOW_KNOWN_HOSTS" \
  --plan "$FLOW_UPDATE_PLAN"
```

The plan builds one node without activating it. Review its old and new system
paths and configuration differences. The helper limits the evaluation process
to 2 GiB and requests one build job with one core; the memory limit does not
cover builds delegated to the Nix daemon. Run complete flake checks on a controller
or in CI, rather than evaluating every host on a running 8 GiB cluster node.

Apply the reviewed plan:

```bash
python3 apps/backend/kubernetes/scripts/update-nixos.py apply \
  --bundle "$FLOW_BUNDLE" --node flow-lab-01 \
  --identity "$FLOW_SSH_KEY" --known-hosts "$FLOW_KNOWN_HOSTS" \
  --plan "$FLOW_UPDATE_PLAN"
```

The helper refuses changed source or target identity, arms a five-minute rollback,
and tests the new system. It checks SSH, every control-plane API and node readiness
before saving the boot default and accepted source under `/etc/nixos`. It keeps
the previous source and system for recovery. Update one node at a time and inspect
the result before continuing. Network, disk and role migrations require a separate
procedure with console access. NixOS rollback changes the OS configuration;
it does not reverse database or volume writes. Repeat the functional storage and
sandbox check after runtime or storage changes.

For three nodes, keep each lab machine at 4 vCPU, 8 GiB RAM and 80 GiB plus
100 GiB disks. Retain the existing inventory and add each fresh node with its
address, managed disk IDs and final roles. For a change from one to three
control-plane nodes, add both new entries before validation; the inventory
requires one, three or five control-plane nodes. Installation still selects one
machine at a time. Do not change an installed UUID node
to managed storage. Keep previously OpenTofu-managed machines in `machines` and
add the new entries. Keep previously unmanaged nodes, such as the installed
UUID-based `flow-lab-01`, excluded. Render the same workspace and review its
OpenTofu plan before creating new VMs. Supplied machines skip provisioning.
Follow steps 3 and 4 for each new node, then apply the expanded inventory to
existing nodes so their firewalls accept the new peers. Install the new nodes
using step 5 with the full secure token from
`/var/lib/rancher/k3s/server/token`, transferred outside the bundle. That token
includes the CA hash needed to authenticate the join. See
[K3s token types](https://docs.k3s.io/cli/token).

Add fresh nodes with their intended roles. Converting a registered node requires
draining workloads, reconciling its labels and taints, and evacuating Longhorn
replicas before removing storage. K3s retains removed labels and applies taint
flags only during registration. See
[node labels and taints](https://docs.k3s.io/cli/agent#node-labels-and-taints-for-agents).

After three storage nodes are healthy, platform bootstrap with `--replicas 3`
creates `longhorn-r3` for new volumes. Existing volumes need a separate replica
change and rebuild. Inventory edits take effect only through the corresponding
provisioning, installation or rebuild action. Removing an entry does not drain
a node or remove an etcd member. The OpenTofu resources prevent destruction;
decommissioning and storage migration require a separate reviewed procedure.

## Existing-filesystem installation fallback

<details>
<summary>Prepare and install a node using filesystem UUIDs</summary>

Use this path when you need the existing UUID-based layout or cannot run Nix on
the controller. It needs Python 3, OpenSSH and OpenSSL on the controller; the
installer supplies Nix. Prepare the controller's directories and SSH key, then follow
[the supplied-machine ISO and SSH steps](#supplied-machine-boot-the-nixos-minimal-iso).
Skip the managed inventory, inspect and install commands. The following recipe
creates its own `site-existing.json`; existing installed nodes continue to use
rebuilds rather than this installation procedure.

### Prepare the disks and capture hardware

Run this section in the installer shell. It is for **fresh disks that may be
erased**. Match the size, model and serial to the intended machine before
assigning device paths. Prefer stable `/dev/disk/by-id/` paths. Do not copy a
`/dev/sda` or `/dev/sdb` assumption from another server.

```bash
export FLOW_OS_DISK=/dev/disk/by-id/REPLACE_WITH_BOOT_DISK
export FLOW_DATA_DISK=/dev/disk/by-id/REPLACE_WITH_DATA_DISK
lsblk -o NAME,SIZE,MODEL,SERIAL,FSTYPE,MOUNTPOINTS "$FLOW_OS_DISK" "$FLOW_DATA_DISK"
```

The next block partitions and formats the selected disks. Its checks require two
different whole disks without partitions, filesystem signatures or mounts. It
discovers the new EFI and root partitions and checks their parent disk before
formatting. If any check fails, stop and inspect the disks. Do not remove the
checks to reuse an existing installation.

```bash
(
  set -euo pipefail
  sudo mkdir -p /mnt
  test -z "$(ls -A /mnt)"
  if mountpoint -q /mnt; then
    echo '/mnt is already mounted; stop and inspect the existing target.' >&2
    exit 1
  fi
  FLOW_OS_REAL="$(readlink -f "$FLOW_OS_DISK")"
  FLOW_DATA_REAL="$(readlink -f "$FLOW_DATA_DISK")"
  test "$FLOW_OS_REAL" != "$FLOW_DATA_REAL"
  check_blank() {
    test -b "$1"
    FLOW_FSTYPE="$(lsblk -dnro FSTYPE "$1")"
    FLOW_MOUNTS="$(lsblk -dnro MOUNTPOINTS "$1")"
    FLOW_SIGNATURES="$(sudo wipefs --no-act --noheadings --output TYPE "$1")"
    test -z "$FLOW_FSTYPE$FLOW_MOUNTS$FLOW_SIGNATURES"
  }
  for disk in "$FLOW_OS_REAL" "$FLOW_DATA_REAL"; do
    test "$(lsblk -dnro TYPE "$disk")" = disk
    test "$(lsblk -nrpo NAME "$disk" | wc -l)" -eq 1
    check_blank "$disk"
  done
  sudo parted --script "$FLOW_OS_REAL" mklabel gpt
  sudo parted --script "$FLOW_OS_REAL" mkpart ESP fat32 1MiB 1025MiB
  sudo parted --script "$FLOW_OS_REAL" set 1 esp on
  sudo parted --script "$FLOW_OS_REAL" mkpart root ext4 1025MiB 100%
  sudo udevadm settle
  FLOW_EFI_PARTITION="$(lsblk -nrpo NAME,PARTLABEL "$FLOW_OS_REAL" | awk '$2 == "ESP" {print $1}')"
  FLOW_ROOT_PARTITION="$(lsblk -nrpo NAME,PARTLABEL "$FLOW_OS_REAL" | awk '$2 == "root" {print $1}')"
  test "$FLOW_EFI_PARTITION" != "$FLOW_ROOT_PARTITION"
  for partition in "$FLOW_EFI_PARTITION" "$FLOW_ROOT_PARTITION"; do
    test "$(lsblk -dnro TYPE "$partition")" = part
    FLOW_PARENT="$(lsblk -dnro PKNAME "$partition")"
    test "$(readlink -f "/dev/$FLOW_PARENT")" = "$FLOW_OS_REAL"
    check_blank "$partition"
  done
  sudo mkfs.fat -F 32 -n boot "$FLOW_EFI_PARTITION"
  sudo mkfs.ext4 -L nixos -i 8192 "$FLOW_ROOT_PARTITION"
  sudo mkfs.ext4 -m 0 -L longhorn "$FLOW_DATA_REAL"
  sudo mount "$FLOW_ROOT_PARTITION" /mnt
  sudo mkdir -p /mnt/boot /mnt/var/lib/longhorn
  sudo mount "$FLOW_EFI_PARTITION" /mnt/boot
  sudo mount "$FLOW_DATA_REAL" /mnt/var/lib/longhorn
)
for mountpoint in /mnt /mnt/boot /mnt/var/lib/longhorn; do
  findmnt --mountpoint "$mountpoint"
done
lsblk -f
```

The layout uses a 1 GiB EFI partition, ext4 root, an ext4 data disk and no swap.
Record the root, EFI and data **filesystem UUIDs**. The installation helper
checks these against the mounted filesystems; it never partitions or formats
disks. A backup-only host uses `/mnt/var/lib/flow-like-backup` for its data mount
instead of `/mnt/var/lib/longhorn`.

For the generic profile, return to a workstation terminal and capture this
machine's hardware description:

```bash
ssh -i "$FLOW_SSH_KEY" -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" "nixos@$FLOW_NODE_IP" \
  'sudo nixos-generate-config --show-hardware-config --no-filesystems --root /mnt' \
  > "$FLOW_SOURCE/hardware/$FLOW_NODE.nix"
```

This records detected drivers and hardware settings. Filesystem declarations
come from the inventory, so the capture deliberately excludes them. Keep one
hardware file per generic node. The explicit Proxmox profile uses its supplied
QEMU configuration and does not require this file.

### Render and install the existing-filesystem configuration

On the workstation, create a separate inventory for these prepared filesystems:

```bash
export FLOW_SITE="$FLOW_SOURCE/site-existing.json"
python3 apps/backend/kubernetes/scripts/nixos.py init \
  --profile single --hardware-profile generic --storage-mode existing \
  --output "$FLOW_SITE"
```

Edit `site-existing.json` with the observed network and disk values. Supply the SSH
public key in `admin.sshAuthorizedKeys`, and set `consoleKeyMap` if the installed
console should use a layout other than `us`. A single-node site uses the
bootstrap IP; three or five control-plane nodes can use the
[optional API virtual IP](#optional-api-virtual-ip). Use the same Pod and Service
ranges throughout the cluster.

```bash
python3 apps/backend/kubernetes/scripts/nixos.py validate --config "$FLOW_SITE"
python3 apps/backend/kubernetes/scripts/nixos.py render \
  --config "$FLOW_SITE" --hardware-dir "$FLOW_SOURCE/hardware" \
  --output "$FLOW_BUNDLE"
scp -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -i "$FLOW_SSH_KEY" -r "$FLOW_BUNDLE" "nixos@$FLOW_NODE_IP:flow-like-nixos"
```

Rendering requires a new output directory. The bundle contains the site,
hardware modules, reusable OS modules and `flake.lock`. Review it before use.
For this first node, generate a join token outside the bundle and transfer it
separately. The creation command refuses to overwrite an existing token:

```bash
(umask 077; set -o noclobber; openssl rand -hex 32 > "$FLOW_PRIVATE/k3s-token")
scp -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -i "$FLOW_SSH_KEY" "$FLOW_PRIVATE/k3s-token" "nixos@$FLOW_NODE_IP:k3s-token"
```

In the installer shell, review the installation plan:

```bash
sudo nix --extra-experimental-features 'nix-command flakes' \
  run "path:$HOME/flow-like-nixos#install-node" -- \
  --node flow-lab-01 --token-file "$HOME/k3s-token"
```

The helper checks the architecture, UEFI boot, configured IP, target mounts and
UUIDs, and that the target has no existing `/etc/nixos`. Once those match, repeat
with `--apply`:

```bash
sudo nix --extra-experimental-features 'nix-command flakes' \
  run "path:$HOME/flow-like-nixos#install-node" -- \
  --node flow-lab-01 --token-file "$HOME/k3s-token" --apply
```

It evaluates the flake, saves the public source under `/mnt/etc/nixos`, installs
the runtime token with root ownership and mode `0600`, preserves this machine's
SSH host keys, and runs `nixos-install`. It does not reboot. Keep the workstation
copy of the source and lock file. For a backup-only host, omit `--token-file`.

After success, run `sudo poweroff`, detach the ISO and boot the installed disk.
From the workstation, log in with the configured administrator, `operator` by
default:

```bash
ssh -o UserKnownHostsFile="$FLOW_KNOWN_HOSTS" -i "$FLOW_SSH_KEY" "operator@$FLOW_NODE_IP"
sudo systemctl status k3s --no-pager
sudo findmnt /var/lib/longhorn
sudo k3s kubectl get nodes -o wide
```

Password and root SSH logins are disabled; the administrator uses its SSH key
and passwordless `sudo`. The node can remain `NotReady` until Cilium is installed.

After the node boots, continue with
[cluster foundation checks](#6-install-and-verify-the-cluster-foundation).

</details>

## Recovery and customer deployment limits

An optional API virtual IP supports three or five control-plane nodes on a shared
Layer 2 LAN; see [optional API virtual IP](#optional-api-virtual-ip). Multiple VMs
on one physical host still share that host's failure modes. Size document
processing and concurrency from representative customer workloads.

K3s takes local etcd snapshots every six hours and retains eight scheduled
snapshots. They contain Kubernetes state, not application volume contents.
Preserve the matching server token with the snapshots and export encrypted
copies to independent storage. See
[K3s backup and restore](https://docs.k3s.io/datastore/backup-restore).

The scheduled backup covers etcd and its recovery token. The separate cold
application helper covers the database, RustFS and Redis data, and an explicit
allowlist of application configuration and credentials. Its isolated rehearsal
checks a completed backup set on the existing cluster. Rebuilding an entire site,
restoring into a replacement cluster and resuming integrations still require
an operator recovery procedure and a representative customer rehearsal.
Reconcile uncertain queued work before enabling outbound integrations, because
restored work may already have caused an external effect. A backup VM on the same
host can support a rehearsal; retain an encrypted copy on separate hardware or
removable media for host or storage-pool loss.

The source can delete older Restic snapshots as part of retention. Protect a
separate copy from source credentials if recovery must cover a compromised
cluster. Copy the complete repository and escrow envelope together while backup
and pruning are stopped, and test that copy using the independently held key.
Define the site's acceptable data loss and recovery time only after a timed
application restore rehearsal.

## Troubleshooting

| Symptom | Check or next action |
| --- | --- |
| SSH cannot connect to the installer | Console IP, route and DNS; correct `root` account for the per-node ISO or `nixos` for the stock ISO; selected key and independently verified host fingerprint |
| Interactive SSH works but `inspect` fails | Load the private key with `ssh-add "$FLOW_SSH_KEY"` and test `BatchMode=yes`; the helper cannot prompt for a key passphrase |
| Managed preflight fails | Correct live NixOS installer, UEFI boot, IP and prefix, distinct whole-disk IDs and genuinely blank disks; an existing OS is deliberately refused |
| ISO build needs `x86_64-linux` | Use an x86_64 Linux controller or configure a Linux remote builder; an ARM or macOS controller alone cannot build this image |
| Install failed during downloads | Repair network or DNS and inspect the target mounts and installation stage. The managed wrapper refuses partially formatted disks. For the prepared-filesystem fallback, retained source can be resumed with `sudo nixos-install --no-root-passwd --flake path:/mnt/etc/nixos#flow-lab-01` |
| Installer refuses an existing `/etc/nixos` | Use the resume command for an interrupted initial install or the rebuild procedure for an installed machine |
| K3s fails to start | `sudo journalctl -u k3s -b`; data mount; root-owned nonempty token with mode `0600`; `findmnt -rn -M /sys/fs/bpf -o FSTYPE` must show `bpf` |
| Node is `NotReady` before platform installation | Install Cilium with the platform helper; the host profile disables Flannel |
| Runtime or storage verification fails | Retain evidence and inspect Pod and volume events. After a successful `prepare`, fix the cause and rerun `verify`. If `prepare` itself failed, use `cleanup` and prepare again with a fresh state filename |
| Network change loses SSH | Use the console or prior boot generation, correct the inventory and rebuild; manual emergency changes alone do not update the declared configuration |

The host profile includes the complete, SHA-256-pinned
[gVisor 20261116.0 runtime bundle](https://github.com/gvisor/gvisor/releases/tag/release-20261116.0),
its shim and required helpers. Its `systrap` platform works without nested
hardware virtualization. Keep that bundle intact when upgrading and run the
functional check; a successful Nix build or an existing RuntimeClass alone does
not establish that a sandbox starts.
