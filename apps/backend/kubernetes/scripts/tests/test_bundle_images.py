"""Recovery bundles must preserve exact images without copying site secrets or replacing history."""

from contextlib import redirect_stdout
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import stat
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).parents[1]))
from test_image_artifacts import make_archive

SPEC = importlib.util.spec_from_file_location("bundle_images", Path(__file__).parents[1] / "bundle-images.py")
bundles = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(bundles)


def fixture(directory):
    record = make_archive(directory / "api.oci.tar", repository="flow-like.local/api")
    record.update(sourceId="a" * 64, privateNotes="must never enter the portable manifest")
    manifest = directory / "artifacts.json"
    manifest.write_text(json.dumps([record]))
    values = directory / "values-images.json"
    values.write_text(json.dumps({"global": {"imageRegistry": ""}, "api": {"image": {
        "repository": record["repository"], "digest": record["digest"], "tag": record["tag"], "pullPolicy": "IfNotPresent"}}}))
    return manifest, values, record


def prepare(directory):
    manifest, values, _ = fixture(directory)
    return bundles.prepare([manifest], values, "reviewed-r6", "flow-like", 6, ["flow-like.local/"])


class ImageBundleTests(unittest.TestCase):
    def test_completed_bundle_is_portable_and_copies_only_allowlisted_metadata(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            plan = prepare(root)
            destination = root / "bundle"
            old_umask = os.umask(0o022)
            try:
                bundles.write_local(plan, destination)
            finally:
                os.umask(old_umask)
            moved = root / "relocated"
            destination.rename(moved)
            records = json.loads((moved / "artifacts.json").read_text())
            self.assertEqual(records[0]["archive"], "images/api.oci.tar")
            self.assertNotIn("privateNotes", records[0])
            bundles.verify_artifact(records[0], moved)
            self.assertEqual((moved / "COMPLETE").read_text().strip(), bundles.sha256_file(moved / "SHA256SUMS"))
            for path, checksum in plan["checksums"].items():
                self.assertEqual(bundles.sha256_file(moved / path), checksum)
            self.assertEqual({str(p.relative_to(moved)) for p in moved.rglob("*") if p.is_file()},
                             {"images/api.oci.tar", "artifacts.json", "values-images.json", "bundle.json", "SHA256SUMS", "COMPLETE"})
            self.assertTrue(all(stat.S_IMODE(p.stat().st_mode) == 0o600 for p in moved.rglob("*") if p.is_file()))

    def test_general_helm_values_and_inconsistent_aliases_are_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            manifest, values, record = fixture(Path(temporary))
            valid = json.loads(values.read_text())
            for change in ({"api": {**valid["api"], "secret": "do-not-copy"}}, {"global": {"imageRegistry": "another.registry"}},
                           {"global": {"imageRegistry": "", "password": "do-not-copy"}}):
                with self.subTest(change=list(change)), self.assertRaises(ValueError):
                    bundles.public_values({**valid, **change})
            image = valid["api"]["image"]
            with self.assertRaisesRegex(ValueError, "aliases disagree"):
                bundles.public_values({"executor": {"image": image}, "executorPool": {"image": {**image, "digest": "sha256:" + "b" * 64}}})

    def test_stale_records_are_ignored_but_every_final_local_image_is_required(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, values, record = fixture(root)
            manifest.write_text(json.dumps([{**record, "digest": "sha256:" + "b" * 64}, record]))
            plan = bundles.prepare([manifest], values, "reviewed", "flow-like", 1, ["flow-like.local/"])
            self.assertEqual(len(plan["records"]), 1)
            current = json.loads(values.read_text())
            current["web"] = {"image": {"repository": "flow-like.local/web", "digest": "sha256:" + "c" * 64}}
            values.write_text(json.dumps(current))
            with self.assertRaisesRegex(ValueError, "Missing archive.*web"):
                bundles.prepare([manifest], values, "reviewed", "flow-like", 1, ["flow-like.local/"])

    def test_conflicting_archives_for_the_same_image_are_refused(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, values, record = fixture(root)
            manifest.write_text(json.dumps([record, {**record, "archiveSha256": "d" * 64}]))
            with self.assertRaisesRegex(ValueError, "unambiguous archive"):
                bundles.prepare([manifest], values, "reviewed", "flow-like", 1, ["flow-like.local/"])

    def test_existing_directory_file_and_symlink_are_never_overwritten(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            plan = prepare(root)
            existing = root / "existing"
            existing.mkdir()
            (existing / "important").write_text("preserve")
            file = root / "file"
            file.write_text("preserve")
            link = root / "link"
            link.symlink_to(root / "absent")
            for destination in (existing, file, link):
                with self.subTest(destination=destination.name), self.assertRaisesRegex(ValueError, "never overwritten"):
                    bundles.write_local(plan, destination)
            self.assertEqual((existing / "important").read_text(), "preserve")
            self.assertEqual(file.read_text(), "preserve")
            self.assertTrue(link.is_symlink())

    def test_insufficient_space_and_corrupt_copy_cannot_complete(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            plan = prepare(root)
            destination = root / "bundle"
            with patch.object(bundles.shutil, "disk_usage", return_value=SimpleNamespace(free=plan["bytes"])), self.assertRaisesRegex(ValueError, "Insufficient space"):
                bundles.write_local(plan, destination)
            self.assertFalse(destination.exists())
            Path(plan["records"][0]["archive"]).write_bytes(b"corrupt after verification")
            with self.assertRaisesRegex(ValueError, "checksum verification"):
                bundles.write_local(plan, destination)
            self.assertFalse((destination / "COMPLETE").exists())

    def test_stream_contains_only_fixed_relative_regular_files_and_no_completion_marker(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = prepare(Path(temporary))
            stream = io.BytesIO()
            bundles.stream_bundle(plan, stream)
            stream.seek(0)
            with tarfile.open(fileobj=stream) as archive:
                names = {m.name for m in archive.getmembers()}
                self.assertEqual(names, {"images", "images/api.oci.tar", "artifacts.json", "values-images.json", "bundle.json", "SHA256SUMS"})
                for member in archive.getmembers():
                    self.assertTrue(member.isfile() or member.name == "images" and member.isdir())
                    self.assertFalse(Path(member.name).is_absolute())
                    self.assertNotIn("..", Path(member.name).parts)
                    if member.isfile():
                        self.assertEqual(member.mode, 0o600)
                        content = archive.extractfile(member).read()
                        expected = plan["checksumManifestSHA256"] if member.name == "SHA256SUMS" else plan["checksums"][member.name]
                        self.assertEqual(hashlib.sha256(content).hexdigest(), expected)

    def test_dry_run_never_contacts_backup_node_or_writes_output(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest, values, _ = fixture(root)
            with patch.object(bundles, "RemoteBackup") as remote, redirect_stdout(io.StringIO()) as output:
                bundles.main(["--artifacts", str(manifest), "--values-images", str(values), "--name", "reviewed", "--helm-revision", "1", "--backup-node", "backup"])
                remote.assert_not_called()
            summary, _ = json.JSONDecoder().raw_decode(output.getvalue())
            self.assertFalse(summary["apply"])
            self.assertEqual(summary["destination"], bundles.REMOTE_ROOT + "/reviewed")
            self.assertEqual(len(list(root.iterdir())), 3)

    def test_remote_node_role_and_host_identity_must_match_before_any_write(self):
        args = SimpleNamespace(config=Path(__file__), identity=Path(__file__), known_hosts=Path(__file__), backup_node="backup")
        site = {"admin": {"user": "operator"}, "nodes": [{"name": "backup", "ipv4": "192.0.2.10", "roles": ["backup"]}]}
        with patch.object(bundles.nixos, "read_config", return_value=site), patch.object(bundles.nixos, "validate", return_value=site):
            remote = bundles.RemoteBackup(args)
            self.assertIn("StrictHostKeyChecking=yes", remote.client.ssh)
            self.assertIn("GlobalKnownHostsFile=/dev/null", remote.client.ssh)
            self.assertIn("UserKnownHostsFile=" + str(Path(__file__).resolve()), remote.client.ssh)
            with patch.object(remote.client, "run", return_value="unexpected-host\n") as run, patch.object(bundles.subprocess, "Popen") as write:
                with self.assertRaisesRegex(ValueError, "backup node name"):
                    remote.write({"name": "reviewed", "bytes": 1})
                self.assertEqual(run.call_count, 1)
                write.assert_not_called()
            site["nodes"][0]["roles"] = ["worker"]
            with self.assertRaisesRegex(ValueError, "backup-role"):
                bundles.RemoteBackup(args)

    def test_remote_stream_failure_waits_for_ssh_and_cannot_report_success(self):
        remote = object.__new__(bundles.RemoteBackup)
        remote.client = SimpleNamespace(ssh=["ssh", "verified-backup"])
        plan = {"name": "reviewed", "bytes": 1, "checksumManifestSHA256": "a" * 64}
        destination = bundles.REMOTE_ROOT + "/reviewed"
        process = Mock(stdin=io.BytesIO(), returncode=0)
        process.communicate.return_value = (destination.encode(), None)
        with patch.object(remote, "preflight", return_value={"destination": destination}), patch.object(bundles.subprocess, "Popen", return_value=process), patch.object(bundles, "stream_bundle", side_effect=OSError("source vanished")):
            with self.assertRaisesRegex(RuntimeError, "transfer or checksum"):
                remote.write(plan)
        process.communicate.assert_called_once_with(timeout=1800)

    def test_bundle_names_cannot_escape_the_backup_directory(self):
        with tempfile.TemporaryDirectory() as temporary:
            manifest, values, _ = fixture(Path(temporary))
            for name in ("../escape", "/absolute", "with spaces", "..", ""):
                with self.subTest(name=name), self.assertRaisesRegex(ValueError, "safe bundle"):
                    bundles.prepare([manifest], values, name, "flow-like", 1, ["flow-like.local/"])


if __name__ == "__main__":
    unittest.main()
