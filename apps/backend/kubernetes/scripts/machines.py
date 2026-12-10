#!/usr/bin/env python3
"""Prepare provider workspaces and install explicitly selected fresh NixOS machines."""

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit

import nixos

PROXMOX = Path(__file__).resolve().parents[1] / "opentofu/proxmox"
INSTALL_SPEC = importlib.util.spec_from_file_location("install_node", nixos.SOURCE / "install-node.py")
installer = importlib.util.module_from_spec(INSTALL_SPEC)
# This module lives in the public flake bundle, which must remain unchanged.
original_dont_write_bytecode = sys.dont_write_bytecode
try:
    sys.dont_write_bytecode = True
    INSTALL_SPEC.loader.exec_module(installer)
finally:
    sys.dont_write_bytecode = original_dont_write_bytecode


def selected(site, name):
    matches = [node for node in site["nodes"] if node["name"] == name]
    if len(matches) != 1:
        raise ValueError("--node must name one machine in the site inventory")
    node = matches[0]
    if node.get("storage", {}).get("mode") != "managed":
        raise ValueError("Fresh installation requires managed disks; UUID hosts use the prepared-filesystem or rebuild path")
    return node


def provider_settings(site, settings):
    nixos.fields(settings, ("endpoint", "nodeName", "bridge", "datastoreId", "isoDatastoreId", "machines"),
                 ("excludedNodeNames", "excludedVmIds"), "proxmox")
    if not isinstance(settings["endpoint"], str):
        raise ValueError("proxmox.endpoint must be an HTTPS origin")
    endpoint = urlsplit(settings["endpoint"])
    if (endpoint.scheme != "https" or not endpoint.hostname or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", endpoint.hostname)
            or endpoint.username or endpoint.password or (endpoint.port is not None and not 1 <= endpoint.port <= 65535)
            or endpoint.query or endpoint.fragment or endpoint.path not in ("", "/")):
        raise ValueError("proxmox.endpoint must be an HTTPS origin without credentials or an API path")
    for field in ("nodeName", "bridge", "datastoreId", "isoDatastoreId"):
        if not isinstance(settings[field], str) or not re.fullmatch(r"[A-Za-z][A-Za-z0-9_.-]{0,62}", settings[field]):
            raise ValueError(f"proxmox.{field} must be a Proxmox identifier")
    exclusions = settings.get("excludedNodeNames", [])
    excluded_ids = settings.get("excludedVmIds", [])
    if not isinstance(exclusions, list) or any(not isinstance(value, str) or not nixos.NAME.fullmatch(value) for value in exclusions):
        raise ValueError("excludedNodeNames must contain node names")
    if not isinstance(excluded_ids, list):
        raise ValueError("excludedVmIds must contain VM IDs")
    for value in excluded_ids:
        nixos.integer(value, 100, 999999999, "excludedVmIds")
    exclusions = set(exclusions) | {node["name"] for node in site["nodes"] if "storage" not in node}
    machines = settings["machines"]
    if not isinstance(machines, dict) or not machines:
        raise ValueError("proxmox.machines must explicitly select at least one new machine")
    ids = set()
    for name, machine in machines.items():
        node = selected(site, name)
        if name in exclusions:
            raise ValueError(f"{name} is excluded from provisioning")
        if node.get("hardwareProfile") != "proxmox" or len(name) > 15 or "vm" not in node:
            raise ValueError(f"{name}: Proxmox provisioning needs hardwareProfile=proxmox, VM sizing and a name of at most 15 characters")
        if node["vm"]["vcpus"] > 128 or node["vm"]["memoryMiB"] % 128:
            raise ValueError(f"{name}: Proxmox supports at most 128 configured vCPUs and memory in multiples of 128 MiB")
        nixos.fields(machine, ("vmId",), ("installerIsoPath", "installerIsoId", "cpuType"), f"proxmox.machines.{name}")
        cpu_type = machine.get("cpuType", "x86-64-v3")
        if not isinstance(cpu_type, str) or not re.fullmatch(r"[A-Za-z][A-Za-z0-9._-]{0,62}", cpu_type):
            raise ValueError(f"{name}: cpuType must be a Proxmox CPU model name")
        nixos.integer(machine["vmId"], 100, 999999999, f"{name}.vmId")
        if machine["vmId"] in ids or machine["vmId"] in excluded_ids:
            raise ValueError(f"{name}: VM ID is duplicated or excluded")
        ids.add(machine["vmId"])
        for field, slot in (("osDisk", "scsi0"), ("dataDisk", "scsi1")):
            if field == "dataDisk" and node["storage"][field] is None:
                continue
            if node["storage"][field] != f"/dev/disk/by-id/scsi-0QEMU_QEMU_HARDDISK_drive-{slot}":
                raise ValueError(f"{name}: {field} must use the Proxmox {slot} disk identifier")
        if sum(machine.get(key) is not None for key in ("installerIsoPath", "installerIsoId")) != 1:
            raise ValueError(f"{name}: select exactly one installerIsoPath or installerIsoId")
        if machine.get("installerIsoPath") is not None:
            value = machine["installerIsoPath"]
            if not isinstance(value, str) or not Path(value).is_absolute() or not value.endswith(".iso"):
                raise ValueError(f"{name}: installerIsoPath must be an absolute local .iso path")
        else:
            value = machine["installerIsoId"]
            if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z][A-Za-z0-9_.-]*:iso/[A-Za-z0-9_.-]+\.iso", value):
                raise ValueError(f"{name}: installerIsoId must be datastore:iso/file.iso")
    return {**settings, "excludedNodeNames": sorted(exclusions), "excludedVmIds": excluded_ids}


def provision(site, settings, output):
    """Only render public inputs. OpenTofu owns planning, approval and state."""
    nixos.validate(site)
    settings = provider_settings(site, settings)
    files = sorted(PROXMOX.glob("*.tf"))
    lock = PROXMOX / ".terraform.lock.hcl"
    if lock.is_file():
        files.append(lock)
    if not files:
        raise ValueError("The Proxmox module is missing")
    if any(path.is_symlink() for path in files):
        raise ValueError("The provider module must not contain symlinked configuration")
    owner = {"schemaVersion": 1, "provider": "proxmox", "cluster": site["cluster"]["name"],
             "endpoint": settings["endpoint"], "nodeName": settings["nodeName"]}
    output = Path(output)
    marker = output / ".flow-like-workspace.json"
    if output.is_symlink():
        raise ValueError("The workspace must not be a symlink")
    if output.exists():
        if marker.is_symlink() or not marker.is_file() or nixos.read_config(marker) != owner:
            raise ValueError("Refusing to overwrite an unowned workspace or change its provider/cluster identity")
        if stat.S_IMODE(output.stat().st_mode) & 0o077:
            raise ValueError("The workspace must be private; use chmod 700")
        previous_path = output / "terraform.tfvars.json"
        if previous_path.is_symlink() or not previous_path.is_file():
            raise ValueError("The owned workspace is missing its regular public inputs; inspect it before updating")
        previous = nixos.read_config(previous_path)["proxmox"]["machines"]
        for name, machine in previous.items():
            if name not in settings["machines"] or settings["machines"][name]["vmId"] != machine["vmId"]:
                raise ValueError(f"Retain the existing workspace entry and VM ID for {name}; machine removal/replacement is separate maintenance")
    else:
        output.mkdir(mode=0o700, parents=False)
        nixos.write_json(marker, owner)
    contents = {path.name: path.read_bytes() for path in files}
    contents["terraform.tfvars.json"] = (json.dumps({"site": site, "proxmox": settings}, indent=2) + "\n").encode()
    # Refuse links before touching any existing files; leave state and saved plans alone.
    for filename in contents:
        target = output / filename
        if target.is_symlink() or (target.exists() and not target.is_file()):
            raise ValueError(f"Refusing a non-regular workspace file: {filename}")
    for filename, data in contents.items():
        with tempfile.NamedTemporaryFile(dir=output, delete=False) as stream:
            stream.write(data)
            temporary = Path(stream.name)
        temporary.replace(output / filename)
    return output.resolve()


def ssh_arguments(args, node):
    for value, label in ((args.identity, "SSH identity"), (args.known_hosts, "verified known_hosts file")):
        if not value.is_file():
            raise ValueError(f"Provide an existing {label}")
    if not re.fullmatch(r"[a-z_][a-z0-9_-]{0,31}", args.ssh_user):
        raise ValueError("Invalid SSH user")
    return ["ssh", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes",
            "-o", "IdentitiesOnly=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15",
            "-o", "ServerAliveCountMax=3", "-o", f"UserKnownHostsFile={args.known_hosts.resolve()}",
            "-i", str(args.identity.resolve()), f"{args.ssh_user}@{node['ipv4']}"]


def remote(args, node, arguments):
    prefix = [] if args.ssh_user == "root" else ["sudo", "-n"]
    result = subprocess.run(ssh_arguments(args, node) + [shlex.join(prefix + arguments)],
                            capture_output=True, text=True, check=False)
    if result.returncode:
        raise ValueError("Remote preflight failed. Check verified SSH access, passwordless sudo and a booted NixOS UEFI installer. "
                         + result.stderr.strip()[:500])
    return result.stdout


def inspect_machine(site, node, run):
    run(["sh", "-c", '. /etc/os-release; test "$ID" = nixos && test "${VARIANT_ID:-}" = installer && '
         'test -e /etc/NIXOS && test -d /sys/firmware/efi && '
         'test "$(uname -m)" = x86_64 && test "$(findmnt -rn -o FSTYPE /)" = tmpfs'])
    links = json.loads(run(["ip", "-json", "-4", "address", "show", "dev", node["interface"]]))
    if not any(item.get("local") == node["ipv4"] and item.get("prefixlen") == site["network"]["prefixLength"]
               for link in links for item in link.get("addr_info", [])):
        raise ValueError("The installer must have the selected node's static IP and prefix on its configured interface")
    disks = []
    for field in ("osDisk", "dataDisk"):
        device = node["storage"][field]
        if device is None:
            continue
        values = json.loads(run(["lsblk", "--json", "--bytes", "--output", "PATH,TYPE,SIZE,FSTYPE,MOUNTPOINTS,RO,SERIAL,MODEL", device])).get("blockdevices", [])
        if len(values) != 1:
            raise ValueError(f"{field} must resolve to one whole disk")
        disk = values[0]
        if (disk.get("type") != "disk" or disk.get("ro") not in (False, 0) or disk.get("children")
                or disk.get("fstype") or any(disk.get("mountpoints") or [])):
            raise ValueError(f"{field} is not a blank, unmounted, writable whole disk; existing data is never erased by this workflow")
        if node.get("hardwareProfile", "proxmox") == "proxmox":
            expected_serial = f"{node['name']}-{'os' if field == 'osDisk' else 'data'}"
            if disk.get("serial") != expected_serial:
                raise ValueError(f"{field} must have Proxmox disk serial {expected_serial}; check the VM and disk slot")
        if run(["wipefs", "--no-act", "--noheadings", "--output", "TYPE", device]).strip():
            raise ValueError(f"{field} contains existing filesystem or partition signatures")
        minimum = node.get("vm", {}).get("osDiskGiB" if field == "osDisk" else "dataDiskGiB", 32 if field == "osDisk" else 1)
        if int(disk["size"]) < minimum * 1024 ** 3:
            raise ValueError(f"{field} is smaller than the declared capacity")
        disks.append({"purpose": field, "device": device, "resolved": disk["path"], "bytes": int(disk["size"]),
                      "serial": disk.get("serial"), "model": disk.get("model")})
    if len({disk["resolved"] for disk in disks}) != len(disks):
        raise ValueError("OS and data identifiers resolve to the same disk")
    return disks


def capture_hardware(node, directory, run):
    value = run(["nixos-generate-config", "--show-hardware-config", "--no-filesystems"])
    if not value.strip():
        raise ValueError("Hardware detection returned an empty configuration")
    directory = Path(directory)
    if directory.is_symlink():
        raise ValueError("The hardware directory must not be a symlink")
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    target = directory / f"{node['name']}.nix"
    if target.exists() and not target.is_symlink() and target.read_text() == value:
        return target
    fd = os.open(target, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    with os.fdopen(fd, "w") as stream:
        stream.write(value)
    return target


def plan_hash(bundle, node, disks):
    files = {str(path.relative_to(bundle)): hashlib.sha256(path.read_bytes()).hexdigest()
             for path in sorted(bundle.rglob("*")) if path.is_file()}
    return hashlib.sha256(json.dumps({"node": node["name"], "files": files, "disks": disks}, sort_keys=True).encode()).hexdigest()


def evaluate_host(bundle, node):
    # Remote builds can fail after partitioning; catch configuration errors before Disko runs.
    subprocess.run(["nix", "--extra-experimental-features", "nix-command flakes", "eval", "--raw", "--no-write-lock-file",
                    f"path:{bundle}#nixosConfigurations.{node['name']}.config.system.build.toplevel.drvPath"],
                   check=True, stdout=subprocess.DEVNULL)


def install(args):
    bundle = args.bundle.resolve(strict=True)
    site, _ = installer.select_node(bundle, args.node)
    nixos.validate(site)
    node = selected(site, args.node)
    token = None
    if {"control-plane", "worker"}.intersection(node["roles"]):
        if args.token_file is not None and args.token_file.resolve().is_relative_to(bundle):
            raise ValueError("Keep the token outside the public flake bundle")
        token = installer.read_token(args.token_file, node["name"] != site["cluster"]["bootstrapNode"])
    def run(arguments):
        return remote(args, node, arguments)
    disks = inspect_machine(site, node, run)
    evaluate_host(bundle, node)
    fingerprint = plan_hash(bundle, node, disks)
    print(json.dumps({"node": node["name"], "address": node["ipv4"], "disksToFormat": disks, "plan": fingerprint}, indent=2), flush=True)
    if not args.apply:
        print("Preflight passed. No target was changed. Review these disks, then repeat with --apply --confirm-plan " + fingerprint)
        return
    if args.confirm_plan != fingerprint:
        raise ValueError("--confirm-plan must match this exact bundle and current disk identities; rerun preflight and review the plan")
    with tempfile.TemporaryDirectory(prefix="flow-like-install-") as temporary:
        extra = Path(temporary)
        shutil.copytree(bundle, extra / "etc/nixos")
        for directory, _, filenames in os.walk(extra / "etc/nixos"):
            Path(directory).chmod(0o700)
            for name in filenames:
                (Path(directory) / name).chmod(0o600)
        if token is not None:
            installer.write_private(extra / site["cluster"]["tokenFile"].lstrip("/"), token)
        command = ["nix", "--extra-experimental-features", "nix-command flakes", "run", f"path:{bundle}#nixos-anywhere", "--",
                   "--flake", f"path:{bundle}#{node['name']}", "--target-host", f"{args.ssh_user}@{node['ipv4']}",
                   "-i", str(args.identity.resolve()), "--ssh-option", "StrictHostKeyChecking=yes",
                   "--ssh-option", "BatchMode=yes", "--ssh-option", "IdentitiesOnly=yes",
                   "--ssh-option", f"UserKnownHostsFile={args.known_hosts.resolve()}",
                   # The installer-only preflight makes upstream's kexec phase a no-op while
                   # retaining its SSH bootstrap for the stock ISO's non-root nixos account.
                   "--copy-host-keys", "--build-on", "remote", "--phases", "kexec,disko,install", "--extra-files", str(extra)]
        subprocess.run(command, check=True)
    print("NixOS installed; the machine remains in its installer. Reboot it explicitly, then connect as " + site["admin"]["user"] + ".")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    provisioning = commands.add_parser("provision", help="Render a Proxmox OpenTofu workspace without contacting the provider")
    provisioning.add_argument("--config", type=Path, required=True)
    provisioning.add_argument("--provider-config", type=Path, required=True)
    provisioning.add_argument("--output", type=Path, required=True)
    for name in ("inspect", "install"):
        command = commands.add_parser(name, help="Read installer hardware and blank disk identities" if name == "inspect"
                                     else "Check a fresh target and optionally install the reviewed disk plan")
        command.add_argument("--node", required=True)
        command.add_argument("--identity", type=Path, required=True)
        command.add_argument("--known-hosts", type=Path, required=True)
        command.add_argument("--ssh-user", default="root")
        if name == "inspect":
            command.add_argument("--config", type=Path, required=True)
            command.add_argument("--hardware-dir", type=Path)
        else:
            command.add_argument("--bundle", type=Path, required=True)
            command.add_argument("--token-file", type=Path)
            command.add_argument("--apply", action="store_true", help="Format the reviewed blank disks and install NixOS; never reboot")
            command.add_argument("--confirm-plan", help="Exact plan hash printed by the preceding read-only preflight")
    args = parser.parse_args(argv)
    try:
        if args.command == "provision":
            output = provision(nixos.read_config(args.config), nixos.read_config(args.provider_config), args.output)
            print(f"Prepared {output}. No machines were changed. Set PROXMOX_VE_API_TOKEN and TF_VAR_state_passphrase privately.")
            prefix = "tofu " + shlex.quote("-chdir=" + str(output))
            print(prefix + " init\n" + prefix + " plan -out=reviewed.tfplan\n" + prefix + " apply reviewed.tfplan")
        elif args.command == "inspect":
            site = nixos.validate(nixos.read_config(args.config))
            node = selected(site, args.node)
            def run(arguments):
                return remote(args, node, arguments)
            print(json.dumps(inspect_machine(site, node, run), indent=2))
            if args.hardware_dir is not None:
                print("Captured hardware: " + str(capture_hardware(node, args.hardware_dir, run)))
        else:
            install(args)
        return 0
    except (ValueError, OSError, subprocess.CalledProcessError, KeyError) as error:
        print(f"machines: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
