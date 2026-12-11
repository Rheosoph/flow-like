#!/usr/bin/env python3
"""Verify OCI exports and load them onto explicitly selected K3s worker nodes."""

import argparse
import importlib.util
import json
from pathlib import Path
import shlex
import subprocess

import nixos


PIN_LABEL = "io.cri-containerd.pinned=pinned"


def load_records(path, components):
    records = nixos.read_config(path)
    if not isinstance(records, list) or not records:
        raise ValueError("The artifact manifest must contain a nonempty image list")
    names = [item.get("component") for item in records if isinstance(item, dict)]
    if len(names) != len(records) or any(not isinstance(name, str) for name in names) or len(set(names)) != len(names):
        raise ValueError("Every artifact needs a distinct component name")
    if set(components) - set(names):
        raise ValueError("A selected component is absent from the artifact manifest")
    from image_artifacts import verify_artifact
    result = [verify_artifact(item, path.resolve().parent) for item in records if not components or item["component"] in components]
    if len({item["repository"] for item in result}) != len(result):
        raise ValueError("Selected components must have distinct image repositories")
    if any(item.get("platform", "linux/amd64") != "linux/amd64" for item in result):
        raise ValueError("The current NixOS host inventory requires linux/amd64 images")
    return result


def selected_nodes(site, requested):
    nodes = [node for node in site["nodes"] if "worker" in node["roles"]]
    if set(requested) - {node["name"] for node in nodes}:
        raise ValueError("Select only worker nodes present in the site inventory")
    nodes = [node for node in nodes if not requested or node["name"] in requested]
    if not nodes:
        raise ValueError("The selected site has no worker nodes")
    return nodes


class NodeClient:
    def __init__(self, args, site, node):
        self.node = node
        self.ssh = ["ssh", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes",
                    "-o", "GlobalKnownHostsFile=/dev/null", "-o", "UserKnownHostsFile=" + str(args.known_hosts.resolve()),
                    "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3",
                    "-i", str(args.identity.resolve()), f"{site['admin']['user']}@{node['ipv4']}"]

    def run(self, *command, stream=None):
        try:
            result = subprocess.run(self.ssh + [shlex.join(command)], stdin=stream, stdout=subprocess.PIPE,
                                    stderr=subprocess.PIPE, check=False, timeout=1800 if stream else 30)
        except subprocess.TimeoutExpired:
            raise RuntimeError(f"{self.node['name']}: SSH or containerd operation timed out; inspect the node before retrying") from None
        if result.returncode:
            detail = result.stderr.decode(errors="replace").strip()[-1500:]
            raise RuntimeError(f"{self.node['name']}: SSH or containerd operation failed: {detail}")
        return result.stdout.decode()

    def preflight(self):
        if self.run("hostname").strip() != self.node["name"]:
            raise ValueError("The verified SSH host does not report the configured node name")
        return set(self.run("sudo", "-n", "k3s", "ctr", "--namespace", "k8s.io", "images", "ls", "--quiet").splitlines())

    def load(self, artifact, *, pin=False):
        with Path(artifact["archive"]).open("rb") as stream:
            # Containerd's transfer importer can retain only the tag. Local
            # import plus an explicit base name creates the CRI digest alias.
            command = ["sudo", "-n", "k3s", "ctr", "--namespace", "k8s.io", "images", "import",
                       "--local", "--platform", "linux/amd64", "--base-name", artifact["repository"], "--digests"]
            if pin:
                command += ["--label", PIN_LABEL]
            self.run(*command, "-", stream=stream)

    def image_target(self, reference):
        output = self.run("sudo", "-n", "k3s", "ctr", "--namespace", "k8s.io", "images", "ls", "name==" + reference)
        rows = [line.split() for line in output.splitlines() if line.strip()]
        if not rows or rows[0][:3] != ["REF", "TYPE", "DIGEST"]:
            raise ValueError(f"{self.node['name']}: unexpected containerd image listing")
        if len(rows) == 1:
            return None
        if len(rows) != 2 or len(rows[1]) < 3 or rows[1][0] != reference:
            raise ValueError(f"{self.node['name']}: containerd did not return exactly the selected image reference")
        return rows[1][2]

    def pin(self, artifact):
        reference = artifact["repository"] + "@" + artifact["digest"]
        if self.image_target(reference) != artifact["digest"]:
            raise ValueError(f"{self.node['name']}: selected image target changed before pinning")
        references = [reference]
        tag = artifact["repository"] + ":" + artifact["tag"]
        if self.image_target(tag) == artifact["digest"]:
            references.append(tag)
        for selected in references:
            # Keep unrelated labels and never label a tag reused by another image.
            if self.image_target(selected) != artifact["digest"]:
                raise ValueError(f"{self.node['name']}: selected image target changed before pinning")
            self.run("sudo", "-n", "k3s", "ctr", "--namespace", "k8s.io", "images", "label", selected, PIN_LABEL)
            if self.image_target(selected) != artifact["digest"]:
                raise ValueError(f"{self.node['name']}: selected image target changed while pinning")

    def verify(self, artifact, *, pin=False):
        reference = artifact["repository"] + "@" + artifact["digest"]
        info = json.loads(self.run("sudo", "-n", "k3s", "crictl", "inspecti", reference))
        if reference not in info.get("status", {}).get("repoDigests", []):
            raise ValueError(f"{self.node['name']}: the Kubernetes runtime did not confirm the requested image digest")
        if pin and info.get("status", {}).get("pinned") is not True:
            raise ValueError(f"{self.node['name']}: the Kubernetes runtime did not confirm the image is pinned")


def apply(args, site, nodes, records):
    if not args.identity or not args.identity.is_file() or not args.known_hosts or not args.known_hosts.is_file():
        raise ValueError("Apply requires an operator SSH identity and independently verified known_hosts file")
    clients = [NodeClient(args, site, node) for node in nodes]
    # Verify all target identities and containerd availability before the first import.
    inventory = {client.node["name"]: client.preflight() for client in clients}
    pin = getattr(args, "pin", False)
    for client in clients:
        for artifact in records:
            reference = artifact["repository"] + "@" + artifact["digest"]
            if reference not in inventory[client.node["name"]]:
                client.load(artifact, pin=pin)
            if pin:
                client.pin(artifact)
            client.verify(artifact, pin=pin)
            print(client.node["name"] + ": verified " + reference, flush=True)
    if args.values_output:
        spec = importlib.util.spec_from_file_location("image_resolver", Path(__file__).with_name("resolve-images.py"))
        resolver = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(resolver)
        values = nixos.read_config(args.values_output) if args.values_output.exists() else {}
        for artifact in records:
            values = resolver.image_values({artifact["component"]: (artifact["repository"], artifact["digest"])},
                                           artifact["tag"], existing=values, arch="amd64")
        resolver.write_values(args.values_output, values)
        print("Saved verified image pins to " + str(args.values_output))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--artifacts", required=True, type=Path)
    parser.add_argument("--node", action="append", default=[])
    parser.add_argument("--component", action="append", default=[])
    parser.add_argument("--identity", type=Path)
    parser.add_argument("--known-hosts", type=Path)
    parser.add_argument("--values-output", type=Path)
    parser.add_argument("--pin", action="store_true", help="Pin selected image references against kubelet image garbage collection")
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args(argv)
    site = nixos.validate(nixos.read_config(args.config))
    nodes, records = selected_nodes(site, args.node), load_records(args.artifacts, args.component)
    print(json.dumps({"nodes": [{"name": n["name"], "ipv4": n["ipv4"]} for n in nodes],
                      "images": [{"component": r["component"], "reference": r["repository"] + "@" + r["digest"],
                                  "bytes": r["bytes"]} for r in records], "pin": args.pin, "apply": args.apply}, indent=2), flush=True)
    if args.apply:
        apply(args, site, nodes, records)
    else:
        print("OCI files verified. No node was contacted. Add --apply to import them into K3s.")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (ValueError, KeyError, TypeError, OSError, RuntimeError) as error:
        raise SystemExit("images: " + str(error)) from None
