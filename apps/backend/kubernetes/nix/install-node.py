#!/usr/bin/env python3
"""Check a mounted installation target, then install its reviewed NixOS bundle."""

import argparse
import ipaddress
import json
import os
from pathlib import Path
import platform
import re
import shlex
import shutil
import stat
import subprocess
import sys


def command(arguments):
    result = subprocess.run(arguments, text=True, capture_output=True, check=False)
    if result.returncode:
        raise ValueError(f"{arguments[0]} failed; inspect the installer console before continuing")
    return result.stdout


def select_node(bundle, name):
    if any(path.is_symlink() or not (path.is_file() or path.is_dir()) for path in bundle.rglob("*")):
        raise ValueError("The public bundle must contain only regular files and directories, without symlinks")
    site = json.loads((bundle / "site.json").read_text())
    matches = [node for node in site["nodes"] if node["name"] == name]
    if len(matches) != 1 or not re.fullmatch(r"[a-z][a-z0-9-]{0,62}", name):
        raise ValueError("--node must identify one host in the rendered site inventory")
    node = matches[0]
    if site.get("schemaVersion") != 1 or node["system"] != "x86_64-linux":
        raise ValueError("This installer requires site schema 1 and x86_64-linux")
    if not site["admin"]["sshAuthorizedKeys"]:
        raise ValueError("The installed administrator needs at least one SSH public key")
    if node.get("hardwareProfile", "proxmox") == "generic" and not (bundle / "hardware" / f"{name}.nix").is_file():
        raise ValueError("The generic host is missing its detected hardware file")
    required = ("flake.nix", "flake.lock", "install-node.py", "modules", "tests")
    if not all((bundle / path).exists() for path in required):
        raise ValueError("Use a complete rendered bundle, including its lock file")
    allowed = {*required, "site.json", "hardware"}
    if any(path.name not in allowed for path in bundle.iterdir()):
        raise ValueError("The bundle contains unexpected files; keep credentials and private files outside it")
    return site, node


def expected_mounts(node, root):
    if node.get("storage", {}).get("mode") == "managed":
        raise ValueError("Managed disks use machines.py install; this helper only accepts existing UUID filesystems")
    mounts = [(root, node["rootUUID"], "ext4"), (root / "boot", node["efiUUID"], "vfat")]
    if "storage" in node["roles"]:
        mounts.append((root / "var/lib/longhorn", node["dataUUID"], "ext4"))
    if "backup" in node["roles"]:
        mounts.append((root / "var/lib/flow-like-backup", node["dataUUID"], "ext4"))
    uuids = [uuid.lower() for _, uuid, _ in mounts if isinstance(uuid, str) and uuid]
    if len(uuids) != len(mounts) or len(set(uuids)) != len(uuids):
        raise ValueError("Each target filesystem must have a distinct, populated UUID")
    return mounts


def check_mounts(mounts, run=command):
    for path, uuid, fs_type in mounts:
        value = json.loads(run(["findmnt", "--json", "--mountpoint", str(path), "--output", "TARGET,UUID,FSTYPE"]))
        found = value.get("filesystems", [])
        if (len(found) != 1 or found[0].get("target") != str(path)
                or (found[0].get("uuid") or "").lower() != uuid.lower()
                or found[0].get("fstype") != fs_type):
            raise ValueError(f"{path} must be a separate {fs_type} mount with the inventory UUID")


def token_target(site, root):
    value = site["cluster"]["tokenFile"]
    if (not isinstance(value, str) or not re.fullmatch(r"/var/lib/[A-Za-z0-9/._-]+", value)
            or ".." in value.split("/") or value.endswith("/")):
        raise ValueError("The runtime token path must be a file under /var/lib")
    return root / value.lstrip("/")


def read_token(path, joining):
    if path is None or path.is_symlink() or not path.is_file():
        raise ValueError("Kubernetes hosts require --token-file outside the bundle")
    if stat.S_IMODE(path.stat().st_mode) & 0o077:
        raise ValueError("The token file must not be readable by group or other users; use chmod 600")
    value = path.read_bytes().strip()
    if not value or len(value) > 4096 or b"\n" in value or b"\r" in value:
        raise ValueError("The token must be one nonempty line of at most 4096 bytes")
    if joining and not re.fullmatch(rb"K10[0-9a-fA-F]{64}::[^\s]+", value):
        raise ValueError("Joining nodes require the existing cluster's full secure server token")
    return value + b"\n"


def require_fresh_target(root, target_token):
    # This command performs a first installation. Existing nodes use nixos-rebuild.
    for path in (root / "etc/nixos", root / "nix/var/nix/profiles/system", root / "etc/os-release", target_token):
        if path is not None and (path.exists() or path.is_symlink()):
            raise ValueError(f"Refusing to overwrite {path}; inspect the target or resume the prepared installation manually")
    if (root / "etc/ssh").exists() and list((root / "etc/ssh").glob("ssh_host_*")):
        raise ValueError("The target already has SSH host keys; inspect its identity before installing")


def check_parents(path, root):
    for parent in (path, *path.parents):
        if parent == root:
            return
        if parent.is_symlink():
            raise ValueError(f"Refusing a symlink in target path {path}")
    raise ValueError("Target path escaped the installation root")


def write_private(path, data):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(descriptor, "wb") as stream:
        stream.write(data)


def prepare_target(bundle, root, target_token, token, host_keys):
    destination = root / "etc/nixos"
    shutil.copytree(bundle, destination)
    for directory, _, filenames in os.walk(destination):
        Path(directory).chmod(0o700)
        for filename in filenames:
            (Path(directory) / filename).chmod(0o600)
    if target_token is not None:
        write_private(target_token, token)
        target_token.parent.chmod(0o700)
    (root / "etc/ssh").mkdir(mode=0o755, parents=True, exist_ok=True)
    for private in host_keys:
        write_private(root / "etc/ssh" / private.name, private.read_bytes())
        public = root / "etc/ssh" / (private.name + ".pub")
        write_private(public, Path(str(private) + ".pub").read_bytes())
        public.chmod(0o644)


def install(args, root=Path("/mnt"), host_keys_dir=Path("/etc/ssh"), efi_dir=Path("/sys/firmware/efi")):
    if os.geteuid() != 0:
        raise ValueError("Run this command with sudo in the NixOS installer")
    if root.is_symlink():
        raise ValueError("The installation root must not be a symlink")
    bundle = args.bundle.resolve(strict=True)
    site, node = select_node(bundle, args.node)
    if platform.machine() != "x86_64" or not efi_dir.is_dir():
        raise ValueError("Boot this x86_64 machine's installer in UEFI mode")
    mounts = expected_mounts(node, root)
    check_mounts(mounts)
    addresses = json.loads(command(["ip", "-json", "-4", "address", "show", "dev", node["interface"]]))
    expected_ip = str(ipaddress.IPv4Address(node["ipv4"]))
    if not any(address.get("local") == expected_ip and address.get("prefixlen") == site["network"]["prefixLength"]
               for link in addresses for address in link.get("addr_info", [])):
        raise ValueError("The installer interface must already have this host's inventory IP and prefix")
    k3s = bool(set(node["roles"]) & {"control-plane", "worker"})
    target_token = token_target(site, root) if k3s else None
    if args.token_file is not None and (args.token_file.resolve() == bundle or bundle in args.token_file.resolve().parents):
        raise ValueError("Keep the token outside the Nix bundle")
    token = read_token(args.token_file, node["name"] != site["cluster"]["bootstrapNode"]) if k3s else None
    if not k3s and args.token_file is not None:
        raise ValueError("A backup-only host does not need a Kubernetes token")
    require_fresh_target(root, target_token)
    for path in [root / "etc/nixos", root / "etc/ssh", *([target_token] if target_token else [])]:
        check_parents(path, root)
    host_keys = sorted(host_keys_dir.glob("ssh_host_*_key"))
    if not host_keys or any(not key.is_file() or not Path(str(key) + ".pub").is_file() for key in host_keys):
        raise ValueError("The installer needs its own SSH host key pairs before installation")
    print(f"Host: {node['name']} ({expected_ip}), hardware profile: {node.get('hardwareProfile', 'proxmox')}")
    for path, uuid, fs_type in mounts:
        print(f"Verified mount: {path}, {fs_type}, UUID {uuid}")
    print("Will preserve this installer's SSH identity, save the public bundle in /etc/nixos, and install NixOS.")
    if k3s:
        print(f"Will store the runtime token at {site['cluster']['tokenFile']} with root ownership and mode 0600.")
    if not args.apply:
        print("Preflight passed. Add --apply to install. No target files were changed.")
        return
    subprocess.run(["nix", "--extra-experimental-features", "nix-command flakes", "flake", "check",
                    "--no-build", "--no-write-lock-file", "path:" + str(bundle)], check=True)
    check_mounts(mounts)
    require_fresh_target(root, target_token)
    prepare_target(bundle, root, target_token, token, host_keys)
    resume = ["nixos-install", "--no-root-passwd", "--flake", f"path:{root}/etc/nixos#{node['name']}"]
    print("Prepared the target. Installation may download packages.", flush=True)
    try:
        subprocess.run(resume, check=True)
    except (subprocess.CalledProcessError, KeyboardInterrupt):
        print("The prepared source and runtime files remain on the target. After fixing the error, resume with:", file=sys.stderr)
        print("sudo " + shlex.join(resume), file=sys.stderr)
        raise
    print(f"Installed {node['name']}. Boot from its disk, then connect as {site['admin']['user']}@{expected_ip}.")
    print("This helper did not format disks or reboot the machine.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--node", required=True)
    parser.add_argument("--token-file", type=Path)
    parser.add_argument("--apply", action="store_true", help="Install after the read-only target checks pass")
    try:
        install(parser.parse_args(argv))
        return 0
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        print(f"install-node: {error}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        return 130


if __name__ == "__main__":
    sys.exit(main())
