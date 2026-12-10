#!/usr/bin/env python3
"""Build and review one installed NixOS node, then apply with timed rollback."""

import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tarfile

import machines
import nixos

STORE = re.compile(r"/nix/store/[a-z0-9]{32}-nixos-system-[A-Za-z0-9.+_-]+")


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def bundle_files(bundle):
    if bundle.is_symlink() or not bundle.is_dir():
        raise ValueError("The bundle must be a regular directory")
    allowed = {"flake.nix", "flake.lock", "site.json", "install-node.py", "modules", "tests", "hardware"}
    files = {}
    for path in sorted(bundle.rglob("*")):
        name = path.relative_to(bundle).as_posix()
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError("Bundle links and special files are not allowed")
        if name.split("/")[0] not in allowed or not re.fullmatch(r"[A-Za-z0-9_./-]+", name):
            raise ValueError(f"Unexpected bundle path: {name}")
        if path.is_file():
            files[name] = path.read_bytes()
    if not {"flake.nix", "flake.lock", "site.json", "modules/default.nix"} <= files.keys():
        raise ValueError("The rendered bundle is incomplete")
    manifest = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in files.items())
    return files, manifest, hashlib.sha256(manifest.encode()).hexdigest()


def target(site, name):
    matches = [node for node in site["nodes"] if node["name"] == name]
    if len(matches) != 1:
        raise ValueError("--node must identify one installed machine")
    return matches[0]


def identity_guard(previous, desired, name):
    old, new = target(previous, name), target(desired, name)
    for key in ("name", "system", "ipv4", "interface", "roles", "storage", "rootUUID", "efiUUID", "dataUUID", "hardwareProfile"):
        if old.get(key) != new.get(key):
            raise ValueError(f"Node {key} changes require a separate migration; this updater preserves machine identity and disks")
    if previous["network"] != desired["network"]:
        raise ValueError("Network changes require a separate migration with console access")
    for key in ("name", "bootstrapNode", "podCIDR", "serviceCIDR", "tokenFile"):
        if previous["cluster"][key] != desired["cluster"][key]:
            raise ValueError(f"cluster.{key} changes require a separate migration")


def remote(args, node, script, data=None, timeout=180):
    prefix = [] if args.ssh_user == "root" else ["sudo", "-n"]
    result = subprocess.run(machines.ssh_arguments(args, node)[:-1] + ["-o", "GlobalKnownHostsFile=/dev/null", machines.ssh_arguments(args, node)[-1]]
                            + [shlex.join(prefix + ["bash", "-c", "set -euo pipefail\n" + script])],
                            input=data, capture_output=True, timeout=timeout)
    if result.returncode:
        raise RuntimeError(f"{node['name']}: SSH command failed ({result.returncode}): "
                           + result.stderr.decode(errors="replace")[-4000:])
    return result.stdout.decode()


def inspect(args, node):
    text = remote(args, node, """
test -e /etc/NIXOS
test ! -e /etc/flow-like-installer
test -f /etc/nixos/site.json
hostname
readlink -f /run/current-system
cat /etc/nixos/site.json
""")
    hostname, system, source = text.split("\n", 2)
    if hostname != node["name"] or not STORE.fullmatch(system):
        raise ValueError("SSH target identity does not match the selected installed NixOS node")
    return system, json.loads(source)


def paths(node, bundle_hash):
    root = f"/var/lib/flow-like/nixos-updates/{node['name']}-{bundle_hash}"
    unit = f"flow-like-update-{node['name']}-{bundle_hash[:12]}"
    return root, unit


def upload(args, node, root, files, manifest):
    archive = io.BytesIO()
    with tarfile.open(fileobj=archive, mode="w:gz") as stream:
        for name, data in {**files, "SHA256SUMS": manifest.encode()}.items():
            info = tarfile.TarInfo("source/" + name)
            info.size, info.mode, info.uid, info.gid = len(data), 0o600, 0, 0
            stream.addfile(info, io.BytesIO(data))
    remote(args, node, f"""
install -d -m 0700 /var/lib/flow-like/nixos-updates
test ! -L {shlex.quote(root)}
if test -e {shlex.quote(root)}; then
  test -d {shlex.quote(root + '/source')}
  cat >/dev/null
else
  install -d -m 0700 {shlex.quote(root)}
  tar -xzf - -C {shlex.quote(root)} --no-same-owner
fi
cd {shlex.quote(root + '/source')}
test "$(sha256sum SHA256SUMS | cut -d ' ' -f 1)" = {shlex.quote(hashlib.sha256(manifest.encode()).hexdigest())}
sha256sum --status -c SHA256SUMS
test "$(find . -type f | wc -l)" -eq "$(($(wc -l <SHA256SUMS) + 1))"
test -z "$(find . -type l -print -quit)"
""", archive.getvalue())


def health(args, site, node, after=False):
    remote(args, node, "systemctl is-active --quiet sshd" +
           ("\nsystemctl is-active --quiet k3s" if "backup" not in node["roles"] else "") +
           ("\nsystemctl is-active --quiet keepalived" if after and "apiVirtualIP" in site["cluster"]
            and "control-plane" in node["roles"] else ""))
    if "backup" in node["roles"]:
        return
    control = node if "control-plane" in node["roles"] else target(site, site["cluster"]["bootstrapNode"])
    peers = [host for host in site["nodes"] if "control-plane" in host["roles"]]
    joined = [host["name"] for host in site["nodes"] if "backup" not in host["roles"]]
    command = "k3s kubectl --kubeconfig=/etc/rancher/k3s/k3s.yaml"
    script = "\n".join(f"{command} --server=https://{peer['ipv4']}:6443 --request-timeout=8s get --raw=/readyz >/dev/null" for peer in peers)
    script += f"\n{command} --server=https://127.0.0.1:6443 wait --for=condition=Ready node {shlex.join(joined)} --timeout=90s"
    remote(args, control, script)


def plan(args, site, node, files, manifest, bundle_hash):
    if args.plan.exists():
        raise ValueError("Use a new plan filename; existing review artifacts are preserved")
    old, previous = inspect(args, node)
    identity_guard(previous, site, node["name"])
    health(args, previous, node)
    root, unit = paths(node, bundle_hash)
    upload(args, node, root, files, manifest)
    result = remote(args, node, f"""
systemd-run --unit={unit}-build --wait --pipe --collect \
  -p MemoryMax=2G -p MemorySwapMax=0 -p OOMPolicy=kill -p RuntimeMaxSec=900 \
  nix build --max-jobs 1 --cores 1 --out-link {root}/result \
  path:{root}/source#nixosConfigurations.{node['name']}.config.system.build.toplevel >&2
readlink -f {root}/result
""", timeout=960).strip()
    if not STORE.fullmatch(result):
        raise ValueError("The build did not return one NixOS system closure")
    difference = remote(args, node, f"diff -qr {old}/etc {result}/etc || test \"$?\" -eq 1")
    review = {"schemaVersion": 1, "node": node["name"], "ipv4": node["ipv4"], "bundleSHA256": bundle_hash,
              "previousSiteSHA256": digest(previous), "oldSystem": old, "newSystem": result,
              "systemEtcDiff": difference, "rollbackSeconds": 300}
    nixos.write_json(args.plan, review)
    print(difference or "No changes in /etc.")
    print(f"Built {node['name']} without activating it. Review {args.plan} before apply.")


def rollback_script(root, unit, old):
    return f"""#!/run/current-system/sw/bin/bash
set -euo pipefail
exec 9>{root}/lock
flock -x 9
test ! -e {root}/committed || exit 0
if test -d {root}/previous-source; then
  if test -e /etc/nixos; then mv /etc/nixos {root}/rejected-source; fi
  mv {root}/previous-source /etc/nixos
fi
nix-env --profile /nix/var/nix/profiles/system --set {old}
{old}/bin/switch-to-configuration switch
touch {root}/rolled-back
systemctl stop {unit}-rollback.timer
"""


def apply(args, site, node, manifest, bundle_hash):
    review = nixos.read_config(args.plan)
    nixos.fields(review, ("schemaVersion", "node", "ipv4", "bundleSHA256", "previousSiteSHA256", "oldSystem", "newSystem", "systemEtcDiff", "rollbackSeconds"))
    if (review["schemaVersion"] != 1 or review["node"] != node["name"] or review["ipv4"] != node["ipv4"]
            or review["bundleSHA256"] != bundle_hash or review["rollbackSeconds"] != 300
            or not STORE.fullmatch(review["oldSystem"]) or not STORE.fullmatch(review["newSystem"])):
        raise ValueError("The plan does not match the selected bundle and target")
    old, previous = inspect(args, node)
    identity_guard(previous, site, node["name"])
    if old != review["oldSystem"] or digest(previous) != review["previousSiteSHA256"]:
        raise ValueError("The running system or accepted source changed; prepare a new plan")
    if old == review["newSystem"]:
        raise ValueError("This plan has no system changes; no activation is needed")
    health(args, previous, node)
    root, unit = paths(node, bundle_hash)
    new = review["newSystem"]
    remote(args, node, f"""
test "$(readlink -f {root}/result)" = {new}
test ! -e {root}/committed
test ! -e {root}/rolled-back
test ! -e {root}/previous-source
cd {root}/source
test "$(sha256sum SHA256SUMS | cut -d ' ' -f 1)" = {hashlib.sha256(manifest.encode()).hexdigest()}
sha256sum --status -c SHA256SUMS
test "$(find . -type f | wc -l)" -eq "$(($(wc -l <SHA256SUMS) + 1))"
test -z "$(find . -type l -print -quit)"
cat >{root}/rollback.sh
chmod 0700 {root}/rollback.sh
systemd-run --unit={unit}-rollback --on-active=300s {root}/rollback.sh
""", rollback_script(root, unit, old).encode())
    try:
        remote(args, node, f"systemd-run --unit={unit}-test --wait --pipe --collect {new}/bin/switch-to-configuration test", timeout=180)
        health(args, site, node, after=True)
        remote(args, node, f"""
exec 9>{root}/lock
flock -x 9
test ! -e {root}/rolled-back
systemctl is-active --quiet {unit}-rollback.timer
test "$(readlink -f /run/current-system)" = {new}
cp -R {root}/source {root}/accepted-source
rm {root}/accepted-source/SHA256SUMS
chmod 0700 {root}/accepted-source
mv /etc/nixos {root}/previous-source
mv {root}/accepted-source /etc/nixos
nix-env --profile /nix/var/nix/profiles/system --set {new}
{new}/bin/switch-to-configuration switch
""", timeout=180)
        health(args, site, node, after=True)
        remote(args, node, f"""
exec 9>{root}/lock
flock -x 9
test ! -e {root}/rolled-back
test "$(readlink -f /run/current-system)" = {new}
test "$(readlink -f /nix/var/nix/profiles/system)" = {new}
systemctl is-active --quiet {unit}-rollback.timer
touch {root}/committed
systemctl stop {unit}-rollback.timer
""")
    except BaseException:
        try:
            remote(args, node, f"{root}/rollback.sh", timeout=180)
        except Exception as error:
            print(f"Immediate rollback could not finish: {error}. The five-minute rollback timer remains responsible for recovery.", file=sys.stderr)
        raise
    print(f"Updated {node['name']}; SSH, API readiness and all node readiness checks passed. Previous source and system remain at {root}.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("plan", "apply"))
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--node", required=True)
    parser.add_argument("--identity", type=Path, required=True)
    parser.add_argument("--known-hosts", type=Path, required=True)
    parser.add_argument("--ssh-user", default="operator")
    parser.add_argument("--plan", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        files, manifest, bundle_hash = bundle_files(args.bundle)
        site = nixos.validate(json.loads(files["site.json"]))
        node = target(site, args.node)
        if args.action == "plan":
            plan(args, site, node, files, manifest, bundle_hash)
        else:
            apply(args, site, node, manifest, bundle_hash)
    except (ValueError, RuntimeError, OSError, subprocess.TimeoutExpired) as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
