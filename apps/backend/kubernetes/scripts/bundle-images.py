#!/usr/bin/env python3
"""Prepare a new portable recovery bundle for verified OCI images and public image pins."""

import argparse
import datetime
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile

import nixos
from image_artifacts import sha256_file, verify_artifact


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    value = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(value)
    return value


resolver = module("bundle_image_resolver", "resolve-images.py")
loader = module("bundle_image_loader", "load-images.py")
NAME = re.compile(r"[a-z0-9][a-z0-9._-]{0,79}\Z")
REPOSITORY = re.compile(r"[a-z0-9][a-z0-9._:/-]*\Z")
RESERVE_BYTES = 128 * 1024 * 1024
REMOTE_ROOT = "/var/lib/flow-like-backup/images"


def encoded(value):
    return (json.dumps(value, indent=2, sort_keys=True) + "\n").encode()


def new_file(path, mode="xb"):
    return open(path, mode, opener=lambda name, flags: os.open(name, flags, 0o600))


def lookup(value, path):
    for key in path:
        if not isinstance(value, dict) or key not in value:
            return None
        value = value[key]
    return value


def assign(value, path, item):
    for key in path[:-1]:
        value = value.setdefault(key, {})
    value[path[-1]] = item


def public_values(value):
    """Accept only the image resolver's public fields; reject general Helm values."""
    if not isinstance(value, dict):
        raise ValueError("Image values must be a JSON object")
    result, references = {}, {}
    for component, paths in resolver.IMAGE_PATHS.items():
        for path in paths:
            image = lookup(value, path)
            if image is None:
                continue
            if (not isinstance(image, dict) or set(image) - {"repository", "tag", "digest", "pullPolicy"}
                    or not isinstance(image.get("repository"), str) or not REPOSITORY.fullmatch(image["repository"])
                    or not isinstance(image.get("digest"), str) or not resolver.DIGEST_PATTERN.fullmatch(image["digest"])
                    or ("tag" in image and (not isinstance(image["tag"], str) or not resolver.TAG_PATTERN.fullmatch(image["tag"])))
                    or ("pullPolicy" in image and image["pullPolicy"] not in {"Always", "IfNotPresent", "Never"})):
                raise ValueError("Each image needs an explicit repository and SHA-256 digest with only public image fields")
            reference = (image["repository"], image["digest"])
            if component in references and references[component] != reference:
                raise ValueError("Image aliases disagree for component: " + component)
            references[component] = reference
            assign(result, path, dict(image))
    sandbox = lookup(value, ("executionManager", "sandbox", "image"))
    if sandbox is not None:
        if not isinstance(sandbox, str) or sandbox.count("@") != 1:
            raise ValueError("The sandbox image must use a repository and digest")
        repository, digest = sandbox.split("@")
        if not REPOSITORY.fullmatch(repository) or not resolver.DIGEST_PATTERN.fullmatch(digest):
            raise ValueError("The sandbox image must use a repository and digest")
        if "executor" in references and references["executor"] != (repository, digest):
            raise ValueError("Image aliases disagree for component: executor")
        references["executor"] = (repository, digest)
        assign(result, ("executionManager", "sandbox", "image"), sandbox)
    for path in resolver.NODE_SELECTOR_PATHS:
        selector = lookup(value, (*path, "nodeSelector"))
        if selector is not None:
            if selector != {"kubernetes.io/arch": "amd64"}:
                raise ValueError("Bundle image values support only the generated AMD64 node selector")
            assign(result, (*path, "nodeSelector"), dict(selector))
    registry = lookup(value, ("global", "imageRegistry"))
    if registry is not None:
        if registry != "":
            raise ValueError("Image repositories must be explicit; global.imageRegistry must be empty")
        assign(result, ("global", "imageRegistry"), registry)
    pulls = lookup(value, ("global", "imagePullSecrets"))
    if pulls is not None:
        if not isinstance(pulls, list) or any(not isinstance(item, dict) or set(item) != {"name"}
                or not isinstance(item["name"], str) or not re.fullmatch(r"[a-z0-9]([-a-z0-9.]*[a-z0-9])?", item["name"])
                or len(item["name"]) > 253 for item in pulls):
            raise ValueError("Image pull settings may contain only Kubernetes Secret names")
        assign(result, ("global", "imagePullSecrets"), pulls)
    if result != value or not references:
        raise ValueError("Provide only generated image values; application settings, credentials and unknown fields are refused")
    return result, references


def prepare(manifests, values_path, name, release, revision, prefixes):
    if not NAME.fullmatch(name) or not NAME.fullmatch(release) or type(revision) is not int or revision < 1:
        raise ValueError("Use a safe bundle/release name and a positive accepted Helm revision")
    if not prefixes or any(not p.endswith("/") or not REPOSITORY.fullmatch(p) for p in prefixes):
        raise ValueError("Local repository prefixes must end with / and contain only repository characters")
    raw_values = values_path.read_bytes()
    values, references = public_values(json.loads(raw_values))
    candidates = {}
    for manifest in manifests:
        items = json.loads(manifest.read_text())
        if not isinstance(items, list) or not items:
            raise ValueError("Each artifact manifest must contain an image list")
        for item in items:
            if not isinstance(item, dict) or item.get("component") not in resolver.IMAGE_PATHS:
                raise ValueError("Artifact manifest contains an unknown image component")
            component = item["component"]
            if references.get(component) != (item.get("repository"), item.get("digest")):
                continue
            signature = tuple(item.get(k) for k in ("repository", "digest", "tag", "archiveSha256", "sourceId", "platform"))
            if component in candidates:
                if candidates[component][0] != signature:
                    raise ValueError("Choose one unambiguous archive for component: " + component)
                continue
            candidates[component] = (signature, item, manifest.parent)
    required = {component for component, (repository, _) in references.items() if repository.startswith(tuple(prefixes))}
    if required - candidates.keys():
        raise ValueError("Missing archive for required local images: " + ", ".join(sorted(required - candidates.keys())))
    if not candidates:
        raise ValueError("No supplied artifact matches the final image values")
    records = []
    for component, (_, item, base) in sorted(candidates.items()):
        checked = verify_artifact(item, base)
        if checked["platform"] != "linux/amd64":
            raise ValueError("The current K3s recovery import supports only linux/amd64")
        records.append(checked)
    portable = [{**{key: r[key] for key in ("component", "repository", "tag", "digest", "archiveSha256", "bytes", "platform", "sourceId") if key in r},
                 "archive": "images/" + r["component"] + ".oci.tar"} for r in records]
    metadata = {"artifacts.json": encoded(portable), "values-images.json": encoded(values)}
    metadata["bundle.json"] = encoded({"schemaVersion": 1, "name": name, "release": release, "helmRevision": revision,
        "createdAt": datetime.datetime.now(datetime.timezone.utc).isoformat(), "platform": "linux/amd64",
        "inputValuesSHA256": hashlib.sha256(raw_values).hexdigest(),
        "images": [{"component": r["component"], "reference": r["repository"] + "@" + r["digest"]} for r in records],
        "registryImagesNotBundled": [{"component": c, "reference": repo + "@" + digest} for c, (repo, digest) in sorted(references.items()) if c not in candidates]})
    checksums = {path: hashlib.sha256(data).hexdigest() for path, data in metadata.items()}
    checksums.update({r["archive"]: r["archiveSha256"] for r in portable})
    metadata["SHA256SUMS"] = "".join(checksum + "  " + path + "\n" for path, checksum in sorted(checksums.items())).encode()
    return {"name": name, "records": records, "metadata": metadata, "checksums": checksums,
            "checksumManifestSHA256": hashlib.sha256(metadata["SHA256SUMS"]).hexdigest(),
            "bytes": sum(r["bytes"] for r in records) + sum(len(data) for data in metadata.values())}


def write_local(plan, destination):
    if destination.exists() or destination.is_symlink():
        raise ValueError("Choose a new bundle destination; existing paths are never overwritten")
    if shutil.disk_usage(destination.parent).free < plan["bytes"] + RESERVE_BYTES:
        raise ValueError("Insufficient space for the bundle and 128 MiB reserve")
    destination.mkdir(mode=0o700)
    (destination / "images").mkdir(mode=0o700)
    for record in plan["records"]:
        with Path(record["archive"]).open("rb") as source, new_file(destination / "images" / (record["component"] + ".oci.tar")) as target:
            shutil.copyfileobj(source, target, 1024 * 1024)
    for path, data in plan["metadata"].items():
        with new_file(destination / path) as target:
            target.write(data)
    for path, checksum in plan["checksums"].items():
        if sha256_file(destination / path) != checksum:
            raise ValueError("Bundle copy failed checksum verification; incomplete output retained")
    if sha256_file(destination / "SHA256SUMS") != plan["checksumManifestSHA256"]:
        raise ValueError("Bundle checksum manifest changed; incomplete output retained")
    with new_file(destination / "COMPLETE", "x") as marker:
        marker.write(plan["checksumManifestSHA256"] + "\n")


def stream_bundle(plan, target):
    with tarfile.open(fileobj=target, mode="w|") as archive:
        directory = tarfile.TarInfo("images")
        directory.type, directory.mode = tarfile.DIRTYPE, 0o700
        archive.addfile(directory)
        for name, data in plan["metadata"].items():
            entry = tarfile.TarInfo(name)
            entry.size, entry.mode = len(data), 0o600
            archive.addfile(entry, io.BytesIO(data))
        for record in plan["records"]:
            entry = tarfile.TarInfo("images/" + record["component"] + ".oci.tar")
            entry.size, entry.mode = record["bytes"], 0o600
            with Path(record["archive"]).open("rb") as source:
                archive.addfile(entry, source)


REMOTE_CHECK = r'''set -euo pipefail
export LC_ALL=C
umask 077
root=/var/lib/flow-like-backup
base="$root/images"
destination=$1
test "$(id -u)" = 0
test ! -L "$root"
mountpoint -q "$root"
command -v tar sha256sum >/dev/null
test "${destination%/*}" = "$base"
test ! -L "$base"
if test -e "$base"; then
  test -d "$base"
  test "$(stat -c %u "$base")" = 0
  test "$(stat -c %a "$base")" = 700
fi
test ! -e "$destination"
test ! -L "$destination"
available=$(df -B1 --output=avail "$root" | tail -n 1)
test "$available" -ge "$2"
'''
REMOTE_RECEIVE = REMOTE_CHECK + r'''
if ! test -d "$base"; then mkdir -m 700 "$base"; fi
mkdir -m 700 "$destination"
tar --extract --file=- --directory="$destination" --no-same-owner
observed=$(sha256sum "$destination/SHA256SUMS")
test "${observed%% *}" = "$3"
(cd "$destination"; sha256sum --strict --check SHA256SUMS) >&2
set -C
printf '%s\n' "$3" > "$destination/COMPLETE"
printf '%s\n' "$destination"
'''


class RemoteBackup:
    def __init__(self, args):
        if not args.config or not args.identity or not args.identity.is_file() or not args.known_hosts or not args.known_hosts.is_file():
            raise ValueError("Remote bundles require site inventory, SSH identity and verified known_hosts")
        site = nixos.validate(nixos.read_config(args.config))
        matches = [node for node in site["nodes"] if node["name"] == args.backup_node and node["roles"] == ["backup"]]
        if len(matches) != 1:
            raise ValueError("Select one configured backup-role node")
        self.node = matches[0]
        self.client = loader.NodeClient(args, site, self.node)

    def preflight(self, plan):
        if self.client.run("hostname").strip() != self.node["name"]:
            raise ValueError("The verified SSH host does not report the configured backup node name")
        destination = REMOTE_ROOT + "/" + plan["name"]
        available = self.client.run("sudo", "-n", "bash", "-c", REMOTE_CHECK + "printf '%s\\n' \"$available\"\n",
                                    "flow-like-image-bundle", destination, str(plan["bytes"] + RESERVE_BYTES))
        return {"node": self.node["name"], "destination": destination, "availableBytes": int(available.strip())}

    def write(self, plan):
        import shlex
        preflight = self.preflight(plan)
        command = ["sudo", "-n", "bash", "-c", REMOTE_RECEIVE, "flow-like-image-bundle", preflight["destination"],
                   str(plan["bytes"] + RESERVE_BYTES), plan["checksumManifestSHA256"]]
        with tempfile.TemporaryFile() as errors:
            process = subprocess.Popen(self.client.ssh + [shlex.join(command)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors)
            transfer_error = None
            try:
                stream_bundle(plan, process.stdin)
            except (OSError, tarfile.TarError) as error:
                transfer_error = error
            finally:
                try:
                    process.stdin.close()
                except OSError as error:
                    transfer_error = transfer_error or error
                process.stdin = None
            try:
                output, _ = process.communicate(timeout=1800)
            except subprocess.TimeoutExpired:
                process.kill()
                process.communicate()
                raise RuntimeError("Remote bundle transfer timed out; inspect the destination before retrying with a new name") from None
            if transfer_error or process.returncode != 0 or output.decode().strip() != preflight["destination"]:
                raise RuntimeError("Remote bundle transfer or checksum verification failed; any incomplete destination is retained without COMPLETE")
        return preflight


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", required=True, action="append", type=Path, help="Verified artifact manifest; repeat for separate builds")
    parser.add_argument("--values-images", required=True, type=Path)
    parser.add_argument("--name", required=True, help="New immutable bundle name")
    parser.add_argument("--release", default="flow-like")
    parser.add_argument("--helm-revision", required=True, type=int, help="Accepted deployed revision recorded in this bundle")
    parser.add_argument("--local-prefix", action="append", help="Require archives for every image under this repository prefix; default flow-like.local/")
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--output", type=Path, help="New local directory with an existing parent")
    target.add_argument("--backup-node", help="Backup-role node from the site inventory")
    parser.add_argument("--config", type=Path)
    parser.add_argument("--identity", type=Path)
    parser.add_argument("--known-hosts", type=Path)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--check-remote", action="store_true", help="Read remote identity and free space; never write a bundle")
    action.add_argument("--apply", action="store_true")
    args = parser.parse_args(argv)
    os.umask(0o077)
    if args.check_remote and not args.backup_node:
        raise ValueError("--check-remote requires a backup node")
    if args.output and (args.output.exists() or args.output.is_symlink()):
        raise ValueError("Choose a new bundle destination; existing paths are never overwritten")
    plan = prepare(args.artifacts, args.values_images, args.name, args.release, args.helm_revision, args.local_prefix or ["flow-like.local/"])
    summary = {"name": plan["name"], "bytes": plan["bytes"], "destination": str(args.output) if args.output else REMOTE_ROOT + "/" + plan["name"],
               "images": [{"component": r["component"], "reference": r["repository"] + "@" + r["digest"], "archiveSha256": r["archiveSha256"]} for r in plan["records"]],
               "apply": args.apply, "checkRemote": args.check_remote}
    print(json.dumps(summary, indent=2), flush=True)
    if args.check_remote:
        print(json.dumps(RemoteBackup(args).preflight(plan), indent=2))
    elif args.apply:
        if args.output:
            write_local(plan, args.output)
        else:
            RemoteBackup(args).write(plan)
        print("New bundle completed and checksums verified. No prior bundle, image pin or workload changed.")
    else:
        print("Verified source archives only. No destination contacted or written. Add --check-remote for read-only SSH checks or --apply to create this new bundle.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, ValueError, KeyError, TypeError, RuntimeError, subprocess.SubprocessError) as error:
        raise SystemExit("image bundle: " + str(error)) from None
