"""Exercise archive validation, token consistency and server-only backup preparation."""

import importlib.util
import io
import json
import os
from pathlib import Path
import stat
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parents[1]))
RUNTIME = Path(__file__).parents[2] / "nix/modules/control-plane-backup.py"
SPEC = importlib.util.spec_from_file_location("control_plane_backup", RUNTIME)
runtime = importlib.util.module_from_spec(SPEC)
before = sys.dont_write_bytecode
try:
    sys.dont_write_bytecode = True
    SPEC.loader.exec_module(runtime)
finally:
    sys.dont_write_bytecode = before
SPEC = importlib.util.spec_from_file_location("backup_controller", Path(__file__).parents[1] / "backup-control-plane.py")
controller = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(controller)


class RecoveryArchiveTest(unittest.TestCase):
    def config(self):
        return {"cluster": "test-cluster", "sourceNode": "test-node", "targetIP": "192.0.2.12",
                "keepDaily": 7, "keepWeekly": 4, "keepMonthly": 6, "checkDataPercent": 5,
                "recoveryRecipient": "ssh-ed25519 public-test-key"}

    def archive(self, root, extra=None, corrupt=False, cluster="test-cluster"):
        payload = root / "input"
        (payload / "nixos").mkdir(parents=True)
        for name, data in {"etcd.snapshot": b"snapshot-data", "server-token": b"K10full-secure-token",
                           "nixos/site.json": b"{}", "nixos/flake.lock": b"{}"}.items():
            (payload / name).write_bytes(data)
        manifest = {"schemaVersion": 1, "cluster": cluster, "sourceNode": "test-node", "createdAt": "2026-12-05T00:00:00Z",
                    "files": {str(p.relative_to(payload)): runtime.digest(p) for p in payload.rglob("*") if p.is_file()}}
        (payload / "manifest.json").write_text(json.dumps(manifest))
        if corrupt:
            (payload / "etcd.snapshot").write_bytes(b"corrupt")
        archive = root / "recovery.tar"
        with tarfile.open(archive, "w") as stream:
            for path in payload.rglob("*"):
                if path.is_file():
                    stream.add(path, arcname=str(path.relative_to(payload)))
            if extra is not None:
                stream.addfile(extra, io.BytesIO(b"x" * extra.size))
        return archive

    def test_restored_files_are_private_and_retain_matching_manifest(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            result = runtime.extract_and_verify(self.archive(root), root / "out", self.config())
            self.assertEqual(result["cluster"], "test-cluster")
            self.assertEqual((root / "out/server-token").read_bytes(), b"K10full-secure-token")
            self.assertEqual(stat.S_IMODE((root / "out").stat().st_mode), 0o700)
            for path in (root / "out").rglob("*"):
                if path.is_file():
                    self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)

    def test_restore_refuses_existing_destination_corruption_and_wrong_cluster(self):
        for case in ("existing", "corrupt", "cluster"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                archive = self.archive(root, corrupt=case == "corrupt", cluster="other" if case == "cluster" else "test-cluster")
                if case == "existing":
                    (root / "out").mkdir()
                with self.assertRaises((ValueError, FileExistsError)):
                    runtime.extract_and_verify(archive, root / "out", self.config())

    def test_restore_refuses_traversal_links_and_duplicate_names(self):
        for name, kind in (("../outside", tarfile.REGTYPE), ("/outside", tarfile.REGTYPE),
                           ("nixos/link", tarfile.SYMTYPE), ("nixos/link", tarfile.LNKTYPE),
                           ("server-token", tarfile.REGTYPE), ("unrelated", tarfile.REGTYPE)):
            with self.subTest(name=name, kind=kind), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                member = tarfile.TarInfo(name)
                member.type = kind
                member.size = 1 if kind == tarfile.REGTYPE else 0
                member.linkname = "/outside"
                with self.assertRaisesRegex(ValueError, "unexpected path"):
                    runtime.extract_and_verify(self.archive(root, extra=member), root / "out", self.config())
                self.assertFalse((root / "outside").exists())

    def test_source_links_and_private_files_cannot_enter_backup(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "nixos"
            source.mkdir()
            for name in ("site.json", "flake.nix", "flake.lock"):
                (source / name).write_text("{}")
            with patch.object(runtime, "SOURCE", source):
                (source / "private-token").write_text("secret")
                with self.assertRaisesRegex(ValueError, "Unexpected files"):
                    runtime.copy_source(root / "out")
                (source / "private-token").unlink()
                (source / "modules").symlink_to(root)
                with self.assertRaisesRegex(ValueError, "only regular"):
                    runtime.copy_source(root / "out")

    def test_rotating_server_token_never_uploads_or_prunes(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            token = root / "token"
            token.write_bytes(b"K10before")
            def execute(command, **kwargs):
                (root / (command[-1] + "-test-node-123")).write_bytes(b"snapshot")
                token.write_bytes(b"K10after")
            with patch.object(runtime, "SNAPSHOTS", root), patch.object(runtime, "TOKEN", token), \
                    patch.object(runtime, "checked_repository"), patch.object(runtime, "ensure_escrow"), \
                    patch.object(runtime, "private_file", side_effect=lambda path: path), \
                    patch.object(runtime, "run", side_effect=execute), patch.object(runtime, "restic") as restic:
                with self.assertRaisesRegex(ValueError, "changed during snapshot"):
                    runtime.backup(self.config())
                restic.assert_not_called()

    def test_remote_escrow_mismatch_is_never_replaced(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            private = root / "private"
            private.mkdir()
            (private / "restic-password.age").write_bytes(b"local-encrypted")
            (private / "escrow-recipient").write_text(self.config()["recoveryRecipient"])
            calls = []
            def sftp(config, commands, check=True):
                calls.append(commands)
                Path(commands.split()[2]).write_bytes(b"different-encrypted")
                return True
            with patch.object(runtime, "BASE", root), patch.object(runtime, "private_file", side_effect=lambda path: path), \
                    patch.object(runtime, "sftp", side_effect=sftp):
                with self.assertRaisesRegex(ValueError, "Remote escrow differs"):
                    runtime.ensure_escrow(self.config())
            self.assertEqual(len(calls), 1)
            self.assertTrue(calls[0].startswith("get "))

    def test_completed_backup_only_prunes_its_own_old_local_snapshots(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            snapshots = root / "snapshots"
            snapshots.mkdir()
            source = root / "source"
            source.mkdir()
            for name in ("site.json", "flake.nix", "flake.lock"):
                (source / name).write_text("{}")
            token = root / "token"
            token.write_bytes(b"K10matching")
            manual = snapshots / "flow-like-pre-expansion-test-node-1"
            manual.write_bytes(b"keep manual backup")
            old = []
            for number in (1, 2):
                path = snapshots / (runtime.PREFIX + str(number) * 32 + "-test-node-123")
                path.write_bytes(b"older managed backup")
                os.utime(path, (number, number))
                old.append(path)
            calls = []
            def execute(command, **kwargs):
                if command[1:] == ["--version"]:
                    return "k3s test\n"
                (snapshots / (command[-1] + "-test-node-456")).write_bytes(b"new snapshot")
                return b""
            def restic(config, *args, **kwargs):
                calls.append(args[0])
                if args[0] == "forget":
                    self.assertEqual(args[-7:], ("--keep-daily", "7", "--keep-weekly", "4", "--keep-monthly", "6", "--prune"))
                    self.assertEqual(args[1:5], ("--host", "test-node", "--tag", "cluster:test-cluster"))
                if args[0] == "backup":
                    with tarfile.open(fileobj=io.BytesIO(kwargs["stdin"].read())) as archive:
                        self.assertEqual(archive.extractfile("server-token").read(), b"K10matching")
                    return b'{"message_type":"summary","snapshot_id":"done"}\n'
                return b""
            with patch.object(runtime, "BASE", root), patch.object(runtime, "SOURCE", source), \
                    patch.object(runtime, "SNAPSHOTS", snapshots), patch.object(runtime, "TOKEN", token), \
                    patch.object(runtime, "private_file", side_effect=lambda path: path), \
                    patch.object(runtime, "checked_repository"), patch.object(runtime, "ensure_escrow"), \
                    patch.object(runtime, "run", side_effect=execute), patch.object(runtime, "restic", side_effect=restic), \
                    patch("sys.stdout", new_callable=io.StringIO):
                runtime.backup(self.config())
            self.assertTrue(manual.exists())
            self.assertFalse(old[0].exists())
            self.assertTrue(old[1].exists())
            self.assertEqual(calls, ["backup", "check", "forget"])

    def test_periodic_check_reads_configured_data_subset_after_identity_check(self):
        calls = []
        with patch.object(runtime, "checked_repository", side_effect=lambda config: calls.append("identity")), \
                patch.object(runtime, "restic", side_effect=lambda config, *args: calls.append(args)), \
                patch("sys.stdout", new_callable=io.StringIO):
            runtime.verify({**self.config(), "checkDataPercent": 12})
        self.assertEqual(calls, ["identity", ("check", "--read-data-subset", "12%")])

    def test_restic_uses_pinned_ssh_and_password_file(self):
        with patch.object(runtime, "run", return_value=b"ok") as execute:
            runtime.restic(self.config(), "snapshots")
        command = execute.call_args.args[0]
        self.assertIn("--password-file", command)
        self.assertEqual(command[command.index("--cache-dir") + 1], str(runtime.BASE / "cache"))
        ssh = next(value for value in command if value.startswith("sftp.command="))
        for setting in ("StrictHostKeyChecking=yes", "IdentitiesOnly=yes", "UserKnownHostsFile=/etc/flow-like/control-plane-backup-known-hosts"):
            self.assertIn(setting, ssh)
        self.assertNotIn("StrictHostKeyChecking=no", ssh)

    def test_setup_only_prints_public_identity_and_never_reads_server_token(self):
        self.assertIn('ssh-keygen -y -f "$key"', controller.PREPARE)
        self.assertNotIn("rancher/k3s", controller.PREPARE)
        self.assertNotIn('cat "$password"', controller.PREPARE)
        self.assertIn('ln "$temporary" "$password"', controller.PREPARE)


if __name__ == "__main__":
    unittest.main()
