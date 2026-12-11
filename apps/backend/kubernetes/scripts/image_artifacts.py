#!/usr/bin/env python3
"""Verify local OCI archives before recording or importing immutable images."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import tarfile


SHA256 = re.compile(r"[a-f0-9]{64}\Z")
COMPONENTS = {
    "api", "executor", "execution-manager", "sink-trigger", "runtime", "compiler",
    "query", "signaling", "migration", "object-store-init", "audit-worker", "web",
    "embedding-gateway", "embedding-worker",
}
MANIFEST_TYPES = {
    "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.docker.distribution.manifest.v2+json",
}


def sha256_file(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_artifact(record: dict, base_dir: Path) -> dict:
    """Return a checked record with an absolute archive path; never extract files."""
    if not isinstance(record, dict):
        raise ValueError("An image artifact must be an object")
    result = dict(record)
    for key in ("component", "repository", "tag", "archive"):
        if not isinstance(result.get(key), str) or not result[key] or any(c.isspace() for c in result[key]) and key != "archive":
            raise ValueError(f"Invalid image artifact {key}")
    if result["component"] not in COMPONENTS:
        raise ValueError("Unsupported image component")
    if not re.fullmatch(r"[a-z0-9][a-z0-9._:/-]*", result["repository"]):
        raise ValueError("Invalid image repository")
    if not re.fullmatch(r"[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}", result["tag"]):
        raise ValueError("Invalid image tag")
    digest = result.get("digest", "")
    if not isinstance(digest, str) or not digest.startswith("sha256:") or not SHA256.fullmatch(digest[7:]):
        raise ValueError("An image manifest requires a SHA-256 digest")
    if not isinstance(result.get("archiveSha256"), str) or not SHA256.fullmatch(result["archiveSha256"]):
        raise ValueError("An image archive requires a SHA-256 checksum")
    if "sourceId" in result and (not isinstance(result["sourceId"], str) or not SHA256.fullmatch(result["sourceId"])):
        raise ValueError("Image sourceId must be a SHA-256 checksum when supplied")
    platform = result.get("platform", "linux/amd64")
    if platform not in ("linux/amd64", "linux/arm64"):
        raise ValueError("Only one Linux amd64 or arm64 image is supported per archive")
    archive = Path(result["archive"])
    archive = (base_dir / archive).resolve() if not archive.is_absolute() else archive.resolve()
    if not archive.is_file():
        raise ValueError(f"Image archive is missing: {archive}")
    size = archive.stat().st_size
    if "bytes" in result and (type(result["bytes"]) is not int or result["bytes"] != size):
        raise ValueError("Image archive size does not match its record")
    if sha256_file(archive) != result["archiveSha256"]:
        raise ValueError("Image archive checksum does not match its record")

    with tarfile.open(archive, "r:*") as bundle:
        members = {}
        for member in bundle.getmembers():
            if member.name in members:
                raise ValueError("OCI archive contains duplicate paths")
            members[member.name] = member

        def read_json(name):
            member = members.get(name)
            if member is None or not member.isfile() or member.size > 16 * 1024 * 1024:
                raise ValueError(f"Invalid OCI JSON member: {name}")
            value = json.load(bundle.extractfile(member))
            if not isinstance(value, dict):
                raise ValueError(f"OCI JSON member must be an object: {name}")
            return value

        def verify_blob(descriptor):
            if not isinstance(descriptor, dict):
                raise ValueError("Invalid OCI blob descriptor")
            blob_digest = descriptor.get("digest", "")
            if not isinstance(blob_digest, str) or not blob_digest.startswith("sha256:") or not SHA256.fullmatch(blob_digest[7:]):
                raise ValueError("OCI blobs require SHA-256 digests")
            name = "blobs/sha256/" + blob_digest[7:]
            member = members.get(name)
            if member is None or not member.isfile() or type(descriptor.get("size")) is not int or member.size != descriptor["size"]:
                raise ValueError("OCI blob is missing or has an incorrect size")
            checksum = hashlib.sha256()
            with bundle.extractfile(member) as handle:
                for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                    checksum.update(chunk)
            if checksum.hexdigest() != blob_digest[7:]:
                raise ValueError("OCI blob content does not match its digest")
            return name

        if read_json("oci-layout") != {"imageLayoutVersion": "1.0.0"}:
            raise ValueError("Unsupported OCI archive layout")
        index = read_json("index.json")
        descriptors = index.get("manifests", [])
        if index.get("schemaVersion") != 2 or not isinstance(descriptors, list) or len(descriptors) != 1:
            raise ValueError("OCI archive must contain exactly one image manifest")
        descriptor = descriptors[0]
        if not isinstance(descriptor, dict):
            raise ValueError("Invalid OCI image descriptor")
        if descriptor.get("digest") != digest or descriptor.get("mediaType") not in MANIFEST_TYPES:
            raise ValueError("OCI image manifest does not match the recorded digest")
        annotations = descriptor.get("annotations", {})
        if not isinstance(annotations, dict):
            raise ValueError("Invalid OCI image annotations")
        reference = result["repository"] + ":" + result["tag"]
        if annotations.get("io.containerd.image.name") != reference and annotations.get("org.opencontainers.image.ref.name") != reference:
            raise ValueError("OCI image name does not match the recorded repository and tag")
        declared_platform = descriptor.get("platform")
        if declared_platform is not None and (not isinstance(declared_platform, dict) or f"{declared_platform.get('os', '')}/{declared_platform.get('architecture', '')}" != platform):
            raise ValueError("OCI manifest platform does not match the requested platform")
        manifest = read_json(verify_blob(descriptor))
        if manifest.get("schemaVersion") != 2 or manifest.get("mediaType") not in MANIFEST_TYPES:
            raise ValueError("Unsupported OCI image manifest")
        config = read_json(verify_blob(manifest.get("config")))
        if f"{config.get('os', '')}/{config.get('architecture', '')}" != platform:
            raise ValueError("OCI image config does not match the requested platform")
        layers = manifest.get("layers")
        if not isinstance(layers, list):
            raise ValueError("OCI image layers must be a list")
        for layer in layers:
            verify_blob(layer)

    result.update(archive=str(archive), bytes=size, platform=platform)
    return result


def write_json_atomic(path, value):
    path = Path(path)
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(value, indent=2) + "\n")
    os.replace(temporary, path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("archive", "metadata", "manifest", "component", "repository", "tag", "platform"):
        parser.add_argument("--" + name, required=True)
    parser.add_argument("--source-id")
    args = parser.parse_args()
    archive = Path(args.archive).resolve()
    record = {
        "component": args.component,
        "repository": args.repository,
        "tag": args.tag,
        "digest": json.loads(Path(args.metadata).read_text())["containerimage.digest"],
        "archive": str(archive),
        "archiveSha256": sha256_file(archive),
        "platform": args.platform,
    }
    if args.source_id:
        record["sourceId"] = args.source_id
    record = verify_artifact(record, archive.parent)
    manifest_path = Path(args.manifest)
    records = json.loads(manifest_path.read_text()) if manifest_path.exists() else []
    if not isinstance(records, list):
        raise ValueError("Artifact manifest must be a list")
    records = [item for item in records if item["component"] != args.component]
    # Relative paths keep the artifact directory portable between operators.
    record["archive"] = os.path.relpath(archive, manifest_path.resolve().parent)
    write_json_atomic(manifest_path, records + [record])
    print(record["digest"])


if __name__ == "__main__":
    main()
