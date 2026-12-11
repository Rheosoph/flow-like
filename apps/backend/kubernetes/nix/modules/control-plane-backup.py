#!/usr/bin/env python3
"""Back up K3s recovery material with Restic; verify extraction without resetting etcd."""

import argparse
import datetime
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import stat
import subprocess
import tarfile
import tempfile
import uuid

BASE = Path("/var/lib/flow-like/control-plane-backup")
SNAPSHOTS = Path("/var/lib/rancher/k3s/server/db/snapshots")
TOKEN = Path("/var/lib/rancher/k3s/server/token")
SOURCE = Path("/etc/nixos")
PREFIX = "flow-like-control-plane-"
TAG = "flow-like-control-plane"
SPEC = importlib.util.spec_from_file_location("backup_repository", os.environ.get("FLOW_BACKUP_REPOSITORY", str(Path(__file__).with_name("backup-repository.py"))))
repository = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(repository)


def private_file(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Expected a regular private file: {path}")
    info = path.stat()
    if info.st_uid != 0 or stat.S_IMODE(info.st_mode) != 0o600:
        raise ValueError(f"Expected root ownership and mode 0600: {path}")
    return path


def run(command, **kwargs):
    result = subprocess.run(command, capture_output=True, check=False, **kwargs)
    if result.returncode:
        # Tool stderr can include server data. Keep scheduled-service logs credential-free.
        raise RuntimeError(f"{Path(command[0]).name} failed with status {result.returncode}; inspect the target and credentials locally")
    return result.stdout


def restic_command(config, *arguments):
    remote = repository.validate(config.get("repository"))
    if remote:
        return ["restic", "--repo", repository.url(remote), "--cache-dir", str(BASE / "cache"),
                "--password-file", str(BASE / "private/restic-password"), *repository.options(remote), *arguments]
    user = config.get("sshUser", "flow-backup")
    known_hosts = config.get("knownHosts", "/etc/flow-like/control-plane-backup-known-hosts")
    ssh = ["ssh", "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes", "-o", "StrictHostKeyChecking=yes",
           "-o", "GlobalKnownHostsFile=/dev/null", "-o", "UserKnownHostsFile=" + known_hosts,
           "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3",
           "-i", str(BASE / "private/ssh_key"), f"{user}@{config['targetIP']}", "-s", "sftp"]
    command = ["restic", "--repo", f"sftp:{user}@{config['targetIP']}:/repository",
               "--cache-dir", str(BASE / "cache"),
               "--password-file", str(BASE / "private/restic-password"), "-o", "sftp.command=" + shlex.join(ssh), *arguments]
    return command


def restic(config, *arguments, **kwargs):
    if config.get("repository"):
        kwargs["env"] = restic_environment(config)
    return run(restic_command(config, *arguments), **kwargs)


def restic_environment(config):
    remote = repository.validate(config.get("repository"))
    if remote is None:
        return None
    path = private_file(BASE / "private" / repository.credential_file(remote))
    if path.stat().st_size > 8192:
        raise ValueError("Repository credential file is too large")
    credentials = repository.environment(remote, json.loads(path.read_text()))
    # Never inherit another cloud identity, endpoint override or Restic debug/password setting.
    environment = {key: value for key, value in os.environ.items() if not key.startswith(("AWS_", "AZURE_", "RESTIC_"))}
    environment.update(credentials)
    return environment


def check_private_inputs(config):
    private_file(BASE / "private/restic-password")
    if repository.validate(config.get("repository")):
        restic_environment(config)
    else:
        private_file(BASE / "private/ssh_key")


def sftp(config, commands, check=True):
    user = config.get("sshUser", "flow-backup")
    known_hosts = config.get("knownHosts", "/etc/flow-like/control-plane-backup-known-hosts")
    command = ["sftp", "-q", "-b", "-", "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes",
               "-o", "StrictHostKeyChecking=yes", "-o", "GlobalKnownHostsFile=/dev/null",
               "-o", "UserKnownHostsFile=" + known_hosts,
               "-o", "ConnectTimeout=10", "-i", str(BASE / "private/ssh_key"), f"{user}@{config['targetIP']}"]
    result = subprocess.run(command, input=commands.encode(), capture_output=True)
    if check and result.returncode:
        raise RuntimeError("SFTP escrow transfer failed; existing escrow is never overwritten")
    return result.returncode == 0


def ensure_escrow(config):
    private = BASE / "private"
    envelope = private / "restic-password.age"
    recipient_file = private / "escrow-recipient"
    recipient = " ".join(config["recoveryRecipient"].split()[:2])
    if envelope.exists() or recipient_file.exists():
        private_file(envelope)
        if private_file(recipient_file).read_text().strip() != recipient:
            raise ValueError("Recovery recipient changed; perform an explicit escrow rotation")
    else:
        run(["age", "--encrypt", "--recipient", recipient, "--output", str(envelope), str(private / "restic-password")])
        envelope.chmod(0o600)
        with recipient_file.open("x") as stream:
            stream.write(recipient + "\n")
        recipient_file.chmod(0o600)
    if repository.validate(config.get("repository")):
        # Cloud storage receives only Restic ciphertext. Keep escrow and its private
        # decrypting key in independent local custody before relying on this repository.
        return
    with tempfile.TemporaryDirectory(prefix="escrow-", dir=BASE) as temporary:
        existing = Path(temporary) / "existing.age"
        if sftp(config, f"get /escrow/restic-password.age {existing}\n", check=False):
            if digest(existing) != digest(envelope):
                raise ValueError("Remote escrow differs; refusing to replace it")
            return
        remote_temporary = "/escrow/.upload-" + uuid.uuid4().hex
        # A hard link is exclusive: an existing final path causes EEXIST instead of replacement.
        try:
            sftp(config, f"put {envelope} {remote_temporary}\nln {remote_temporary} /escrow/restic-password.age\n")
        finally:
            sftp(config, f"rm {remote_temporary}\n", check=False)


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            value.update(block)
    return {"sha256": value.hexdigest(), "bytes": path.stat().st_size}


def copy_source(destination):
    allowed = {"site.json", "flake.nix", "flake.lock", "install-node.py", "modules", "tests", "hardware"}
    if SOURCE.is_symlink() or not SOURCE.is_dir() or not {"site.json", "flake.nix", "flake.lock"}.issubset({p.name for p in SOURCE.iterdir()}):
        raise ValueError("The retained Nix configuration is missing or is a symlink")
    if any(p.name not in allowed for p in SOURCE.iterdir()):
        raise ValueError("Unexpected files in /etc/nixos; keep private files outside the public source bundle")
    if any(p.is_symlink() or not (p.is_dir() or p.is_file()) for p in SOURCE.rglob("*")):
        raise ValueError("The public Nix source must contain only regular files and directories")
    shutil.copytree(SOURCE, destination)


def checked_repository(config):
    recorded = private_file(BASE / "private/repository-id").read_text().strip()
    actual = json.loads(restic(config, "cat", "config"))["id"]
    if actual != recorded:
        raise ValueError("Repository identity changed; refusing backup, retention or restore")


def initialize(config):
    ensure_escrow(config)
    identity = BASE / "private/repository-id"
    if identity.exists() or identity.is_symlink():
        checked_repository(config)
        print("Repository already initialized and identity verified.")
        return
    # A retry may find the repository created before interruption. The matching
    # password and unchanged escrow must both work before recording its identity.
    try:
        value = json.loads(restic(config, "cat", "config"))["id"]
    except RuntimeError:
        restic(config, "init")
        value = json.loads(restic(config, "cat", "config"))["id"]
    with identity.open("x") as stream:
        stream.write(value + "\n")
    identity.chmod(0o600)
    print("Encrypted repository initialized; password escrow remains local." if config.get("repository")
          else "Encrypted repository initialized and password escrow verified on the backup host.")


def backup(config):
    checked_repository(config)
    ensure_escrow(config)
    token_before = private_file(TOKEN).read_bytes()
    if not token_before.startswith(b"K10"):
        raise ValueError("The K3s server token must be the full secure token")
    name = PREFIX + uuid.uuid4().hex
    run(["k3s", "etcd-snapshot", "save", "--name", name])
    candidates = list(SNAPSHOTS.glob(name + "-*"))
    if len(candidates) != 1 or candidates[0].is_symlink() or not candidates[0].is_file():
        raise ValueError("Cannot identify exactly one newly created snapshot")
    snapshot = candidates[0]
    if private_file(TOKEN).read_bytes() != token_before:
        raise ValueError("K3s server token changed during snapshot creation; retry after rotation finishes")
    with tempfile.TemporaryDirectory(prefix="stage-", dir=BASE) as temporary:
        stage = Path(temporary)
        payload = stage / "payload"
        payload.mkdir(mode=0o700)
        shutil.copyfile(snapshot, payload / "etcd.snapshot")
        (payload / "server-token").write_bytes(token_before)
        copy_source(payload / "nixos")
        manifest = {"schemaVersion": 1, "cluster": config["cluster"], "sourceNode": config["sourceNode"],
                    "createdAt": datetime.datetime.now(datetime.timezone.utc).isoformat(), "snapshotName": snapshot.name,
                    "k3sVersion": run(["k3s", "--version"], text=True).splitlines()[0],
                    "files": {str(p.relative_to(payload)): digest(p) for p in payload.rglob("*") if p.is_file()}}
        (payload / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        archive = stage / "recovery.tar"
        with tarfile.open(archive, "w") as stream:
            for path in sorted(payload.rglob("*")):
                if path.is_file():
                    info = stream.gettarinfo(str(path), str(path.relative_to(payload)))
                    info.uid = info.gid = 0
                    info.uname = info.gname = "root"
                    info.mode = 0o600
                    with path.open("rb") as content:
                        stream.addfile(info, content)
        with archive.open("rb") as stream:
            output = restic(config, "backup", "--json", "--host", config["sourceNode"], "--tag", TAG,
                            "--tag", "cluster:" + config["cluster"], "--stdin", "--stdin-filename", "recovery.tar", stdin=stream)
        summaries = [json.loads(line) for line in output.splitlines() if line.strip()]
        snapshots = [item["snapshot_id"] for item in summaries if item.get("message_type") == "summary" and item.get("snapshot_id")]
        if len(snapshots) != 1:
            raise ValueError("Restic did not confirm a completed backup snapshot")
        restic(config, "check")
        restic(config, "forget", "--host", config["sourceNode"], "--tag", "cluster:" + config["cluster"],
               "--keep-daily", str(config["keepDaily"]), "--keep-weekly", str(config["keepWeekly"]),
               "--keep-monthly", str(config["keepMonthly"]), "--prune")
        print("Encrypted control-plane backup completed: " + snapshots[0])
    # Keep two snapshots created by this helper. Scheduled/manual operator snapshots are untouched.
    owned = sorted((p for p in SNAPSHOTS.glob(PREFIX + "*") if p.is_file() and not p.is_symlink()
                    and re.fullmatch(PREFIX + r"[a-f0-9]{32}-" + re.escape(config["sourceNode"]) + r"-[0-9]+", p.name)),
                   key=lambda p: p.stat().st_mtime, reverse=True)
    for path in owned[2:]:
        path.unlink()


def verify(config):
    checked_repository(config)
    subset = str(config["checkDataPercent"]) + "%"
    restic(config, "check", "--read-data-subset", subset)
    print("Repository structure and a random " + subset + " of encrypted pack data verified.")


def extract_and_verify(archive, target, config):
    target.mkdir(mode=0o700, exist_ok=False)
    names = set()
    with tarfile.open(archive, "r:") as stream:
        for member in stream:
            path = Path(member.name)
            if (not member.isfile() or path.is_absolute() or ".." in path.parts or member.name in names
                    or (member.name not in {"etcd.snapshot", "server-token", "manifest.json"} and not member.name.startswith("nixos/"))):
                raise ValueError("Recovery archive contains an unexpected path or non-regular file")
            names.add(member.name)
            destination = target / path
            destination.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            with destination.open("xb") as output, stream.extractfile(member) as content:
                shutil.copyfileobj(content, output)
            destination.chmod(0o600)
    if not {"etcd.snapshot", "server-token", "manifest.json", "nixos/site.json", "nixos/flake.lock"}.issubset(names):
        raise ValueError("Recovery archive is incomplete")
    manifest = json.loads((target / "manifest.json").read_text())
    if manifest.get("schemaVersion") != 1 or manifest.get("cluster") != config["cluster"] or manifest.get("sourceNode") != config["sourceNode"]:
        raise ValueError("Recovery manifest does not match the selected source cluster")
    if set(manifest["files"]) != names - {"manifest.json"}:
        raise ValueError("Recovery manifest file list does not match the archive")
    for filename, expected in manifest["files"].items():
        if digest(target / filename) != expected:
            raise ValueError("Recovery checksum or file size does not match: " + filename)
    if not (target / "server-token").read_bytes().startswith(b"K10"):
        raise ValueError("Recovery server token is incomplete")
    return manifest


def restore_check(config, requested):
    checked_repository(config)
    available = json.loads(restic(config, "snapshots", "--json", "--host", config["sourceNode"], "--tag", "cluster:" + config["cluster"]))
    if not available:
        raise ValueError("No recovery snapshots exist for this source cluster")
    if requested == "latest":
        chosen = max(available, key=lambda item: item["time"])["id"]
    elif re.fullmatch(r"[a-f0-9]{64}", requested) and requested in {item["id"] for item in available}:
        chosen = requested
    else:
        raise ValueError("Select latest or the full ID of an existing source-cluster snapshot")
    root = BASE / "restores"
    root.mkdir(mode=0o700, exist_ok=True)
    target = Path(tempfile.mkdtemp(prefix="verified-", dir=root))
    restic(config, "restore", chosen, "--target", str(target))
    archive = target / "recovery.tar"
    if archive.is_symlink() or not archive.is_file():
        raise ValueError("Restic did not restore the expected regular recovery archive")
    archive.chmod(0o600)
    private_file(archive)
    manifest = extract_and_verify(archive, target / "payload", config)
    print(json.dumps({"snapshot": chosen, "verifiedDirectory": str(target / "payload"),
                      "createdAt": manifest["createdAt"], "cluster": config["cluster"],
                      "status": "Checksums verified. No Kubernetes or etcd state was changed."}, indent=2))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("command", choices=("plan", "init", "backup", "check", "restore-check"))
    parser.add_argument("--snapshot", default="latest")
    args = parser.parse_args(argv)
    config = json.loads(args.config.read_text())
    if args.command == "plan":
        print(json.dumps(config, indent=2))
        return
    if os.geteuid() != 0 or socket.gethostname() != config["sourceNode"]:
        raise ValueError("Run as root on the configured bootstrap node")
    os.umask(0o077)
    if BASE.is_symlink() or not BASE.is_dir():
        raise ValueError("Run the preparation helper before enabling backups")
    check_private_inputs(config)
    with (BASE / "operation.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.command == "init":
            initialize(config)
        elif args.command == "backup":
            backup(config)
        elif args.command == "check":
            verify(config)
        else:
            restore_check(config, args.snapshot)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, RuntimeError, tarfile.TarError) as error:
        raise SystemExit(str(error)) from None
