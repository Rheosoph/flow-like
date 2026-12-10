#!/usr/bin/env python3
"""Plan control-plane backups and run reviewed setup or recovery checks on the source server."""

import argparse
import json
from pathlib import Path
import shlex
import subprocess

import nixos

PREPARE = r'''set -euo pipefail
umask 077
base=/var/lib/flow-like/control-plane-backup
for directory in /var/lib/flow-like "$base" "$base/private"; do
  test ! -L "$directory"
  install -d -m 700 -o root -g root "$directory"
done
exec 9>"$base/operation.lock"
flock -n 9
key="$base/private/ssh_key"
password="$base/private/restic-password"
if test ! -e "$key" && test ! -L "$key"; then
  ssh-keygen -q -t ed25519 -N '' -C flow-like-control-plane-backup -f "$key"
fi
if test ! -e "$password" && test ! -L "$password"; then
  temporary=$(mktemp "$base/private/password.XXXXXXXX")
  trap 'rm -f -- "$temporary"' EXIT
  openssl rand -hex 32 > "$temporary"
  ln "$temporary" "$password"
  rm -- "$temporary"
  trap - EXIT
fi
for file in "$key" "$password"; do
  test -f "$file" && test ! -L "$file"
  test "$(stat -c '%u:%a' "$file")" = '0:600'
done
test "$(wc -c < "$password")" -ge 32
ssh-keygen -y -f "$key"
'''


def credential_hint(settings, private):
    if not settings.get("repository"):
        return None
    name = nixos.backup_repository.credential_file(settings["repository"])
    return f"Create server-only {private}/{name}; the printed SSH public key is unused for a cloud repository."


def plan(site, command):
    source = next(node for node in site["nodes"] if node["name"] == site["cluster"]["bootstrapNode"])
    result = {"command": command, "sourceNode": source["name"], "sourceIP": source["ipv4"],
              "privateDirectory": "/var/lib/flow-like/control-plane-backup/private",
              "scope": "K3s snapshot, matching server token and public Nix source; no application volumes"}
    settings = site.get("controlPlaneBackup", {})
    if settings.get("enabled"):
        if settings.get("repository"):
            result.update(repository=settings["repository"], escrow="Local only; retain an independent offline recovery copy")
        else:
            target = next(node for node in site["nodes"] if node["name"] == settings["targetNode"])
            result.update(targetNode=target["name"], targetIP=target["ipv4"])
        result.update(dailyAtUTC=settings.get("dailyAt", "03:30"),
                      keepDaily=settings.get("keepDaily", 7), keepWeekly=settings.get("keepWeekly", 4),
                      keepMonthly=settings.get("keepMonthly", 6), weeklyCheckDataPercent=settings.get("checkDataPercent", 5),
                      recoveryRecipient=settings.get("recoveryRecipient", site["admin"]["sshAuthorizedKeys"][0]))
    elif command not in {"plan", "prepare"}:
        raise ValueError("Enable and deploy controlPlaneBackup in the site inventory first")
    return source, result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("plan", "prepare", "init", "backup", "check", "restore-check"))
    parser.add_argument("--config", required=True, type=Path)
    parser.add_argument("--identity", type=Path)
    parser.add_argument("--known-hosts", type=Path)
    parser.add_argument("--snapshot", default="latest")
    parser.add_argument("--apply", action="store_true", help="Run only the selected operation on the source server")
    args = parser.parse_args(argv)
    site = nixos.validate(nixos.read_config(args.config))
    source, result = plan(site, args.command)
    print(json.dumps(result, indent=2), flush=True)
    if args.command == "plan" or not args.apply:
        print("No server changed. Add --apply to execute the selected operation.")
        return
    if not args.identity or not args.identity.is_file() or not args.known_hosts or not args.known_hosts.is_file():
        raise ValueError("Provide an SSH identity and independently verified known_hosts file")
    ssh = ["ssh", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes",
           "-o", "GlobalKnownHostsFile=/dev/null", "-o", "UserKnownHostsFile=" + str(args.known_hosts.resolve()),
           "-o", "ConnectTimeout=10", "-i", str(args.identity.resolve()), f"{site['admin']['user']}@{source['ipv4']}"]
    if args.command == "prepare":
        subprocess.run(ssh + ["sudo -n bash -s"], input=PREPARE, text=True, check=True)
        print(credential_hint(site.get("controlPlaneBackup", {}), "/var/lib/flow-like/control-plane-backup/private")
              or "Use the printed public key as controlPlaneBackup.sshClientPublicKey. Credentials stayed on the server.")
    else:
        command = ["sudo", "-n", "flow-like-control-plane-backup", args.command]
        if args.command == "restore-check":
            command += ["--snapshot", args.snapshot]
        subprocess.run(ssh + [shlex.join(command)], check=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from None
