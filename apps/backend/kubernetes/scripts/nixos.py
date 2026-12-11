#!/usr/bin/env python3
"""Validate public host settings and render a self-contained NixOS flake."""

import argparse
import base64
import ipaddress
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import sys
from urllib.parse import urlsplit

SOURCE = Path(__file__).resolve().parents[1] / "nix"


def runtime_module(name, filename):
    # Rendered bundles copy nix/modules verbatim, so importing its helpers must not leave bytecode there.
    spec = importlib.util.spec_from_file_location(name, SOURCE / "modules" / filename)
    module = importlib.util.module_from_spec(spec)
    previous, sys.dont_write_bytecode = sys.dont_write_bytecode, True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = previous
    return module


backup_repository = runtime_module("backup_repository", "backup-repository.py")
application_backup = runtime_module("application_backup_allowlist", "application-backup.py")
ROLES = {"control-plane", "worker", "storage", "backup"}
BACKUP_DEFAULTS = {"controlPlaneBackup": "03:30", "applicationBackup": "01:30"}
NAME = re.compile(r"[a-z][a-z0-9-]{0,61}[a-z0-9]$|[a-z]$")
UUID = re.compile(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}$")
EFI_UUID = re.compile(r"[0-9a-fA-F]{4}-[0-9a-fA-F]{4}$")
NODE_LABEL_KEY = re.compile(r"flow-like\.io/[a-z0-9](?:[-a-z0-9]{0,61}[a-z0-9])?$")
NODE_LABEL_VALUE = re.compile(r"[A-Za-z0-9](?:[-A-Za-z0-9_.]{0,61}[A-Za-z0-9])?$")
MODULE_NODE_LABELS = {"flow-like.io/execution", "flow-like.io/storage"}
TAINT_EFFECTS = {"NoSchedule", "PreferNoSchedule", "NoExecute"}


def fields(value, required, optional=(), location="config"):
    if not isinstance(value, dict):
        raise ValueError(f"{location} must be an object")
    if set(value) - set(required) - set(optional):
        raise ValueError(f"{location} contains unsupported fields; keep credentials outside the manifest")
    missing = set(required) - set(value)
    if missing:
        raise ValueError(f"{location} is missing: {', '.join(sorted(missing))}")


def integer(value, low, high, location):
    if type(value) is not int or not low <= value <= high:
        raise ValueError(f"{location} must be an integer from {low} to {high}")


def address(value, location):
    try:
        result = ipaddress.IPv4Address(value) if isinstance(value, str) else None
    except ipaddress.AddressValueError:
        result = None
    if result is None or result.is_unspecified or result.is_loopback or result.is_multicast or result.is_link_local or int(result) == 0xFFFFFFFF:
        raise ValueError(f"{location} must be a usable IPv4 address")
    return result


def cidr(value, location):
    try:
        result = ipaddress.IPv4Network(value, strict=True) if isinstance(value, str) else None
    except (ipaddress.AddressValueError, ipaddress.NetmaskValueError, ValueError):
        result = None
    private_networks = (ipaddress.IPv4Network("10.0.0.0/8"), ipaddress.IPv4Network("172.16.0.0/12"), ipaddress.IPv4Network("192.168.0.0/16"))
    if result is None or not 12 <= result.prefixlen <= 24 or not any(result.subnet_of(private) for private in private_networks):
        raise ValueError(f"{location} must be a private IPv4 network with a /12 through /24 prefix")
    return result


def ssh_key(value):
    if not isinstance(value, str) or "\n" in value or "\r" in value:
        raise ValueError("admin.sshAuthorizedKeys must contain single-line SSH public keys")
    parts = value.split()
    allowed = {"ssh-ed25519", "ssh-rsa", "ecdsa-sha2-nistp256", "sk-ssh-ed25519@openssh.com", "sk-ecdsa-sha2-nistp256@openssh.com"}
    try:
        if len(parts) < 2 or parts[0] not in allowed:
            raise ValueError()
        blob = base64.b64decode(parts[1], validate=True)
        offset = 0

        def field():
            nonlocal offset
            if offset + 4 > len(blob):
                raise ValueError()
            length = int.from_bytes(blob[offset:offset + 4], "big")
            offset += 4
            if length == 0 or offset + length > len(blob):
                raise ValueError()
            result = blob[offset:offset + length]
            offset += length
            return result

        if field().decode("ascii") != parts[0]:
            raise ValueError()
        if "ed25519" in parts[0]:
            if len(field()) != 32:
                raise ValueError()
        elif "ecdsa" in parts[0]:
            if field() != b"nistp256":
                raise ValueError()
            point = field()
            if len(point) != 65 or point[0] != 4:
                raise ValueError()
        else:
            exponent, modulus = field(), field()
            if int.from_bytes(exponent, "big") < 3 or int.from_bytes(modulus, "big").bit_length() < 2048:
                raise ValueError()
        if parts[0].startswith("sk-"):
            field()  # FIDO keys include their application string.
        if offset != len(blob):
            raise ValueError()
    except (ValueError, UnicodeError):
        raise ValueError("admin.sshAuthorizedKeys must contain SSH public keys, without authorized_keys options") from None


def node_scheduling(node, name):
    if ("labels" in node or "taints" in node) and not {"control-plane", "worker"}.intersection(node["roles"]):
        raise ValueError(f"{name}: labels and taints apply only to Kubernetes nodes")
    labels = node.get("labels", {})
    if not isinstance(labels, dict) or any(
            not isinstance(key, str) or not NODE_LABEL_KEY.fullmatch(key) or key in MODULE_NODE_LABELS
            or not isinstance(value, str) or not NODE_LABEL_VALUE.fullmatch(value) for key, value in labels.items()):
        raise ValueError(f"{name}.labels must map flow-like.io/ keys, other than execution and storage, to Kubernetes label values")
    taints = node.get("taints", [])
    if not isinstance(taints, list) or len(taints) != len(set(map(str, taints))):
        raise ValueError(f"{name}.taints must be a list of distinct taints")
    for taint in taints:
        key, separator, rest = taint.partition("=") if isinstance(taint, str) else ("", "", "")
        value, colon, effect = rest.rpartition(":")
        if (not separator or not colon or not NODE_LABEL_KEY.fullmatch(key) or not NODE_LABEL_VALUE.fullmatch(value)
                or effect not in TAINT_EFFECTS):
            raise ValueError(f"{name}.taints entries must be flow-like.io/KEY=VALUE:NoSchedule, PreferNoSchedule or NoExecute")


def validate(site):
    fields(site, ("schemaVersion", "cluster", "network", "admin", "nodes"), ("consoleKeyMap", "controlPlaneBackup", "applicationBackup"))
    if type(site["schemaVersion"]) is not int or site["schemaVersion"] != 1:
        raise ValueError("schemaVersion must be 1")
    console_keymap = site.get("consoleKeyMap", "us")
    if not isinstance(console_keymap, str) or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}", console_keymap):
        raise ValueError("consoleKeyMap must name a Linux console keymap, such as us or de")
    cluster, network, admin = site["cluster"], site["network"], site["admin"]
    fields(cluster, ("name", "bootstrapNode", "apiServer", "podCIDR", "serviceCIDR", "tokenFile"), ("apiVirtualIP",), location="cluster")
    fields(network, ("prefixLength", "gateway", "dnsServers", "mtu"), location="network")
    fields(admin, ("user", "sshAuthorizedKeys"), location="admin")
    if not isinstance(cluster["name"], str) or not NAME.fullmatch(cluster["name"]):
        raise ValueError("cluster.name must be a lowercase DNS label")
    if not isinstance(admin["user"], str) or not re.fullmatch(r"[a-z][a-z0-9_-]{0,30}", admin["user"]) or admin["user"] in {"root", "nobody", "nixos"}:
        raise ValueError("admin.user must name a dedicated, non-root administrator")
    if not isinstance(admin["sshAuthorizedKeys"], list) or not admin["sshAuthorizedKeys"]:
        raise ValueError("admin.sshAuthorizedKeys needs at least one SSH public key")
    for key in admin["sshAuthorizedKeys"]:
        ssh_key(key)
    # This value is a target-side runtime path, never a Nix path literal or secret.
    token = cluster["tokenFile"]
    if not isinstance(token, str) or not re.fullmatch(r"/var/lib/[a-zA-Z0-9_./-]+", token) or ".." in token.split("/") or token.endswith("/"):
        raise ValueError("cluster.tokenFile must be an absolute persistent runtime file path under /var/lib")
    integer(network["prefixLength"], 8, 30, "network.prefixLength")
    integer(network["mtu"], 1280, 9000, "network.mtu")
    gateway = address(network["gateway"], "network.gateway")
    if not isinstance(network["dnsServers"], list) or not network["dnsServers"]:
        raise ValueError("network.dnsServers needs at least one upstream IPv4 DNS server")
    for server in network["dnsServers"]:
        address(server, "network.dnsServers")
    pod_network = cidr(cluster["podCIDR"], "cluster.podCIDR")
    service_network = cidr(cluster["serviceCIDR"], "cluster.serviceCIDR")
    if pod_network.overlaps(service_network):
        raise ValueError("Pod and service networks overlap")
    dns_ips = {address(server, "network.dnsServers") for server in network["dnsServers"]}
    if any(ip in pod_network or ip in service_network for ip in dns_ips):
        raise ValueError("Upstream DNS servers must be outside the pod and service networks")
    try:
        api = urlsplit(cluster["apiServer"])
        if api.scheme != "https" or api.port != 6443 or api.username or api.password or api.path or api.query or api.fragment:
            raise ValueError()
        api_ip = address(api.hostname, "cluster.apiServer")
    except (ValueError, TypeError, AttributeError):
        raise ValueError("cluster.apiServer must be https://STATIC_IPV4:6443") from None
    nodes = site["nodes"]
    if not isinstance(nodes, list) or not nodes:
        raise ValueError("nodes needs at least one machine")
    names, ips, control_planes = set(), set(), []
    for node in nodes:
        fields(node, ("name", "system", "roles", "ipv4", "interface"), ("vm", "hardwareProfile", "storage", "rootUUID", "efiUUID", "dataUUID", "labels", "taints"), "node")
        name = node["name"]
        if not isinstance(name, str) or not NAME.fullmatch(name) or name in names:
            raise ValueError("Every node needs a unique lowercase DNS label")
        names.add(name)
        if node["system"] != "x86_64-linux":
            raise ValueError(f"{name}: the current host profiles support x86_64-linux")
        if node.get("hardwareProfile", "proxmox") not in ("generic", "proxmox"):
            raise ValueError(f"{name}: hardwareProfile must be generic or proxmox")
        roles = node["roles"]
        if not isinstance(roles, list) or not roles or any(not isinstance(role, str) or role not in ROLES for role in roles) or len(roles) != len(set(roles)):
            raise ValueError(f"{name}: roles must be distinct supported roles")
        if ("backup" in roles and len(roles) != 1) or ("storage" in roles and "worker" not in roles) or (not {"control-plane", "worker", "backup"}.intersection(roles)):
            raise ValueError(f"{name}: backup must be separate; storage requires worker")
        if "control-plane" in roles:
            control_planes.append(node)
        ip = address(node["ipv4"], f"{name}.ipv4")
        subnet = ipaddress.IPv4Network(f"{ip}/{network['prefixLength']}", strict=False)
        if ip in ips or ip in {gateway, subnet.network_address, subnet.broadcast_address}:
            raise ValueError(f"{name}: node IP is duplicated or reserved")
        ips.add(ip)
        if gateway not in subnet or gateway in {subnet.network_address, subnet.broadcast_address} or api_ip not in subnet:
            raise ValueError(f"{name}: gateway and API address must be in the node subnet")
        if subnet.overlaps(pod_network) or subnet.overlaps(service_network):
            raise ValueError(f"{name}: node subnet overlaps the pod or service network")
        if not isinstance(node["interface"], str) or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,14}", node["interface"]):
            raise ValueError(f"{name}: interface must be the name observed in the installer")
        node_scheduling(node, name)
        needs_data = bool({"storage", "backup"}.intersection(roles))
        if "storage" in node:
            storage = node["storage"]
            fields(storage, ("mode", "osDisk", "dataDisk"), location=f"{name}.storage")
            if storage["mode"] != "managed":
                raise ValueError(f"{name}.storage.mode must be managed; existing filesystems use UUID fields")
            if any(field in node for field in ("rootUUID", "efiUUID", "dataUUID")):
                raise ValueError(f"{name}: managed disks and existing UUID mounts cannot be combined")
            for field in ("osDisk", "dataDisk") if needs_data else ("osDisk",):
                value = storage[field]
                if (not isinstance(value, str) or not re.fullmatch(r"/dev/disk/by-id/[A-Za-z0-9_.:+-]+", value)
                        or re.search(r"-part[0-9]+$", value) or "CHANGE_ME" in value):
                    raise ValueError(f"{name}.storage.{field} must identify a whole disk under /dev/disk/by-id")
            if needs_data and storage["osDisk"] == storage["dataDisk"]:
                raise ValueError(f"{name}: OS and data disks must be distinct")
            if not needs_data and storage["dataDisk"] is not None:
                raise ValueError(f"{name}: dataDisk is only supported for storage or backup roles")
        else:
            fields(node, ("name", "system", "roles", "ipv4", "interface", "rootUUID", "efiUUID", "dataUUID"), ("vm", "hardwareProfile", "labels", "taints"), "node")
            for field, pattern in (("rootUUID", UUID), ("efiUUID", EFI_UUID)):
                if not isinstance(node[field], str) or not pattern.fullmatch(node[field]):
                    raise ValueError(f"{name}.{field} must be the existing filesystem UUID")
            if needs_data:
                if not isinstance(node["dataUUID"], str) or not UUID.fullmatch(node["dataUUID"]) or node["dataUUID"].lower() == node["rootUUID"].lower():
                    raise ValueError(f"{name}.dataUUID must identify a separate ext4 data filesystem")
            elif node["dataUUID"] is not None:
                raise ValueError(f"{name}: dataUUID is only supported for storage or backup roles")
        if "vm" in node:
            vm = node["vm"]
            fields(vm, ("vcpus", "memoryMiB", "osDiskGiB", "dataDiskGiB"), location=f"{name}.vm")
            for field, low, high in (("vcpus", 2, 256), ("memoryMiB", 2048, 1048576), ("osDiskGiB", 32, 4096), ("dataDiskGiB", 0, 65536)):
                integer(vm[field], low, high, f"{name}.vm.{field}")
            if needs_data != (vm["dataDiskGiB"] > 0):
                raise ValueError(f"{name}: VM data disk capacity must match the node's storage role")
    if len(control_planes) not in {1, 3, 5}:
        raise ValueError("Use 1 control plane for the first lab or 3/5 for etcd quorum")
    if ips.intersection(dns_ips):
        raise ValueError("Upstream DNS must run outside these hosts so it is available during bootstrap")
    if not isinstance(cluster["bootstrapNode"], str) or cluster["bootstrapNode"] not in {node["name"] for node in control_planes}:
        raise ValueError("cluster.bootstrapNode must name a control-plane node")
    bootstrap_node = next(node for node in control_planes if node["name"] == cluster["bootstrapNode"])
    api_addresses = {bootstrap_node["ipv4"]}
    if "apiVirtualIP" in cluster:
        virtual = cluster["apiVirtualIP"]
        fields(virtual, ("address", "routerId"), location="cluster.apiVirtualIP")
        virtual_ip = address(virtual["address"], "cluster.apiVirtualIP.address")
        integer(virtual["routerId"], 1, 255, "cluster.apiVirtualIP.routerId")
        if len(control_planes) not in {3, 5}:
            raise ValueError("An API virtual IP requires three or five control-plane nodes")
        if virtual_ip not in subnet or virtual_ip in ips | dns_ips | {gateway, subnet.network_address, subnet.broadcast_address}:
            raise ValueError("The API virtual IP must be an unused address in the node subnet, distinct from nodes, gateway and DNS")
        api_addresses.add(str(virtual_ip))
    if str(api_ip) not in api_addresses:
        raise ValueError("The API address must be the bootstrap node's IP or its explicitly configured API virtual IP")
    if api_ip == gateway or api_ip in {subnet.network_address, subnet.broadcast_address}:
        raise ValueError("The API address is reserved")
    for backup_name in ("controlPlaneBackup", "applicationBackup"):
        backup = site.get(backup_name)
        if backup is not None:
            scheduling = ("dailyAt", "keepDaily", "keepWeekly", "keepMonthly", "checkDataPercent")
            if backup_name == "applicationBackup":
                scheduling += ("application",)
            fields(backup, ("enabled",), ("targetNode", "sshHostKey", "sshClientPublicKey", "recoveryRecipient", "repository") + scheduling, backup_name)
            if "repository" in backup and backup["repository"] is None:
                raise ValueError(f"{backup_name}.repository must be an S3 or Azure configuration object")
            remote = backup_repository.validate(backup.get("repository"))
            if remote and any(key in backup for key in ("targetNode", "sshHostKey", "sshClientPublicKey")):
                raise ValueError(f"{backup_name}: choose either a cloud repository or an SFTP target")
            if type(backup["enabled"]) is not bool:
                raise ValueError(f"{backup_name}.enabled must be a boolean")
            if backup["enabled"]:
                if not remote:
                    fields(backup, ("enabled", "targetNode", "sshHostKey", "sshClientPublicKey"), ("recoveryRecipient",) + scheduling, backup_name)
                    targets = [node for node in nodes if node["name"] == backup["targetNode"] and node["roles"] == ["backup"]]
                    if len(targets) != 1:
                        raise ValueError(f"{backup_name}.targetNode must name a separate backup-role host")
                    for field in ("sshHostKey", "sshClientPublicKey"):
                        ssh_key(backup[field])
                        if backup[field].split()[0] != "ssh-ed25519":
                            raise ValueError(f"{backup_name}.{field} requires an Ed25519 public key")
                    if backup["sshClientPublicKey"].split()[:2] in [key.split()[:2] for key in admin["sshAuthorizedKeys"]]:
                        raise ValueError("The backup transfer identity must be distinct from administrator keys")
                recipient = backup.get("recoveryRecipient", admin["sshAuthorizedKeys"][0])
                ssh_key(recipient)
                if recipient.split()[0] not in {"ssh-ed25519", "ssh-rsa"}:
                    raise ValueError(f"{backup_name}.recoveryRecipient requires an age-compatible Ed25519 or RSA public key")
            if "dailyAt" in backup and (not isinstance(backup["dailyAt"], str) or not re.fullmatch(r"(?:[01][0-9]|2[0-3]):[0-5][0-9]", backup["dailyAt"])):
                raise ValueError(f"{backup_name}.dailyAt must be HH:MM in UTC")
            integer(backup.get("keepDaily", 7), 1, 31, f"{backup_name}.keepDaily")
            integer(backup.get("keepWeekly", 4), 1, 52, f"{backup_name}.keepWeekly")
            integer(backup.get("keepMonthly", 6), 0, 120, f"{backup_name}.keepMonthly")
            integer(backup.get("checkDataPercent", 5), 1, 100, f"{backup_name}.checkDataPercent")
            if "application" in backup:
                # Only resource names, identities and a pinned image; the scheduled run reads it from the Nix store.
                if application_backup.validate(backup["application"])["server"] != cluster["apiServer"]:
                    raise ValueError("applicationBackup.application.server must match cluster.apiServer")
    enabled = [name for name in ("controlPlaneBackup", "applicationBackup") if site.get(name, {}).get("enabled")]
    transfers = [site[name]["sshClientPublicKey"].split()[:2] for name in enabled if "sshClientPublicKey" in site[name]]
    if len(transfers) == 2 and transfers[0] == transfers[1]:
        raise ValueError("Application and control-plane backups require separate transfer identities")
    remotes = [site[name]["repository"] for name in enabled if site[name].get("repository")]
    if len(remotes) == 2 and backup_repository.overlaps(*remotes):
        raise ValueError("Application and control-plane cloud repositories must have separate, nonoverlapping prefixes")
    if len(enabled) == 2:
        starts = [int(value[:2]) * 60 + int(value[3:]) for value in (site[name].get("dailyAt", BACKUP_DEFAULTS[name]) for name in enabled)]
        if min(abs(starts[0] - starts[1]), 1440 - abs(starts[0] - starts[1])) < 60:
            raise ValueError("Application and control-plane backups need daily start times at least 60 minutes apart")
    return site


def example(profile="single", hardware_profile="generic", storage_mode="existing"):
    site = json.loads((SOURCE / "site.example.json").read_text())
    if profile == "ha-lab":
        first = site["nodes"][0]
        for number in (2, 3):
            node = json.loads(json.dumps(first))
            node.update(name=f"flow-lab-0{number}", ipv4=f"10.50.0.{70 + number}")
            site["nodes"].append(node)
        backup = json.loads(json.dumps(first))
        backup.update(name="flow-backup-01", ipv4="10.50.0.74", roles=["backup"], vm={"vcpus": 2, "memoryMiB": 4096, "osDiskGiB": 32, "dataDiskGiB": 150})
        site["nodes"].append(backup)
    for node in site["nodes"]:
        node["hardwareProfile"] = hardware_profile
        if storage_mode == "managed":
            for field in ("rootUUID", "efiUUID", "dataUUID"):
                del node[field]
            node["storage"] = {
                "mode": "managed",
                "osDisk": "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi0" if hardware_profile == "proxmox" else None,
                "dataDisk": "/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-scsi1" if hardware_profile == "proxmox" else None,
            }
    return site


def write_json(path, value):
    # Exclusive creation also rejects symlinks and preserves existing operator input.
    fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    with os.fdopen(fd, "w") as stream:
        json.dump(value, stream, indent=2)
        stream.write("\n")


def render(site, output, hardware_dir=None, installer_only=False):
    validate(site)
    # A portable bundle must not follow links to machine-local files or credentials.
    for name in ("flake.nix", "flake.lock", "install-node.py", "modules", "tests"):
        source = SOURCE / name
        for path in [source, *source.rglob("*")]:
            if path.is_symlink() or (path.exists() and not (path.is_file() or path.is_dir())):
                raise ValueError(f"Bundle source must contain regular files and directories without symlinks: {path}")
    hardware = {}
    for node in site["nodes"]:
        if node.get("hardwareProfile", "proxmox") == "generic":
            if installer_only:
                continue
            if hardware_dir is None:
                raise ValueError("Generic hosts require --hardware-dir with one detected <node-name>.nix file per host")
            source = Path(hardware_dir) / f"{node['name']}.nix"
            if source.is_symlink() or not source.is_file():
                raise ValueError(f"Missing regular hardware file: {source}")
            if not source.read_text().strip():
                raise ValueError(f"Hardware file is empty: {source}")
            hardware[node["name"]] = source
    output = Path(output)
    output.mkdir(mode=0o700, parents=False, exist_ok=False)
    try:
        shutil.copyfile(SOURCE / "flake.nix", output / "flake.nix")
        shutil.copyfile(SOURCE / "install-node.py", output / "install-node.py")
        for directory in ("modules", "tests"):
            if (SOURCE / directory).is_dir():
                shutil.copytree(SOURCE / directory, output / directory,
                                ignore=shutil.ignore_patterns("__pycache__", "*.pyc", "*.pyo", ".DS_Store"))
        if (SOURCE / "flake.lock").exists():
            shutil.copyfile(SOURCE / "flake.lock", output / "flake.lock")
        if hardware:
            (output / "hardware").mkdir(mode=0o700)
            for name, source in hardware.items():
                shutil.copyfile(source, output / "hardware" / f"{name}.nix")
        write_json(output / "site.json", site)
    except BaseException:
        shutil.rmtree(output)
        raise
    return output.resolve()


def read_config(path):
    def unique_keys(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError("Configuration has duplicate JSON keys")
            result[key] = value
        return result
    try:
        return json.loads(Path(path).read_text(), object_pairs_hook=unique_keys)
    except json.JSONDecodeError:
        raise ValueError("Configuration must be valid JSON") from None


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    initialize = commands.add_parser("init", help="Write an incomplete, public-only site example")
    initialize.add_argument("--profile", choices=("single", "ha-lab"), default="single")
    initialize.add_argument("--hardware-profile", choices=("generic", "proxmox"), default="generic")
    initialize.add_argument("--storage-mode", choices=("existing", "managed"), default="existing")
    initialize.add_argument("--output", type=Path, required=True)
    for command in ("validate", "render"):
        sub = commands.add_parser(command)
        sub.add_argument("--config", type=Path, required=True)
        if command == "render":
            sub.add_argument("--output", type=Path, required=True)
            sub.add_argument("--hardware-dir", type=Path, help="Directory of reviewed <node-name>.nix hardware detection files")
            sub.add_argument("--installer-only", action="store_true", help="Render bootstrap media inputs before generic hardware capture; host evaluation still requires capture")
    args = parser.parse_args(argv)
    try:
        if args.command == "init":
            write_json(args.output, example(args.profile, args.hardware_profile, args.storage_mode))
            print(f"Created {args.output}. Fill in public SSH keys and disk identifiers; verify network settings before rendering.")
        else:
            site = validate(read_config(args.config))
            if args.command == "render":
                destination = render(site, args.output, args.hardware_dir, args.installer_only)
                print(f"Rendered {len(site['nodes'])} host(s) to {destination}. No machine was changed.")
                if args.installer_only:
                    print("Build installer-<node> packages only; capture hardware before rendering a complete generic host bundle.")
                else:
                    print("For installed nodes, use update-nixos.py plan to evaluate one target with a memory limit.")
                    print("Run the full flake check on a controller or CI runner with sufficient memory, outside the running cluster.")
            else:
                print(f"Valid public configuration: {len(site['nodes'])} host(s). No connectivity or filesystem checks were performed.")
        return 0
    except (ValueError, OSError) as error:
        print(f"nixos: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
