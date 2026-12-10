"""Check cloud repository boundaries without credentials or network access."""

import copy
import importlib.util
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ROOT = Path(__file__).parents[2]
fixtures = load("nixos_fixtures", Path(__file__).with_name("test_nixos.py"))
runtime = load("cloud_transport", ROOT / "nix/modules/control-plane-backup.py")
restore = load("cloud_restore", ROOT / "nix/modules/application-restore.py")
REPO = {"type": "s3", "endpoint": "https://s3.example.test", "bucket": "private-backups",
        "prefix": "company/application", "region": "eu-central-1"}
AZURE = {"type": "azure", "accountName": "flowbackups01", "container": "flow-like-backups", "prefix": "company/application"}


class CloudBackupTests(unittest.TestCase):
    def test_inventory_accepts_separate_cloud_repositories_without_backup_node(self):
        site = fixtures.configured()
        site["applicationBackup"] = {"enabled": True, "repository": copy.deepcopy(REPO)}
        site["controlPlaneBackup"] = {"enabled": True, "repository": {**REPO, "prefix": "company/control-plane"}}
        self.assertIs(fixtures.nixos.validate(site), site)
        for prefix in ["company/application", "company", "company/application/nested"]:
            broken = copy.deepcopy(site)
            broken["controlPlaneBackup"]["repository"]["prefix"] = prefix
            with self.subTest(prefix=prefix), self.assertRaisesRegex(ValueError, "nonoverlapping"):
                fixtures.nixos.validate(broken)
        broken["controlPlaneBackup"]["repository"]["endpoint"] = "https://S3.EXAMPLE.TEST:443/"
        with self.assertRaisesRegex(ValueError, "nonoverlapping"):
            fixtures.nixos.validate(broken)
        site["applicationBackup"]["sshClientPublicKey"] = "ambiguous"
        with self.assertRaisesRegex(ValueError, "either"):
            fixtures.nixos.validate(site)

    def test_public_coordinates_reject_credentials_http_traversal_and_overrides(self):
        for field, value in [("endpoint", "http://s3.example.test"), ("endpoint", "https://user:secret@s3.example.test"),
                             ("endpoint", "https://s3.example.test/path"), ("endpoint", "https://s3.example.test?token=secret"),
                             ("endpoint", "https://s3.example.test:0"), ("prefix", "../repository"),
                             ("prefix", "/repo"), ("prefix", "a//b"), ("region", "eu\nother"),
                             ("AWS_SECRET_ACCESS_KEY", "inline-secret"), ("bucket", "bucket/other")]:
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                runtime.repository.validate({**REPO, field: value})

    def test_only_restic_child_receives_private_cloud_credentials(self):
        credentials = {"AWS_ACCESS_KEY_ID": "test-key", "AWS_SECRET_ACCESS_KEY": "test-secret", "AWS_SESSION_TOKEN": "test-session"}
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "s3-credentials.json"
            path.write_text(json.dumps(credentials))
            with patch.object(runtime, "private_file", return_value=path), patch.object(runtime, "run", return_value=b"ok") as run, \
                    patch.dict(os.environ, {"AWS_SECRET_ACCESS_KEY": "wrong", "AWS_ENDPOINT_URL": "http://wrong", "RESTIC_DEBUG_LOG": "/tmp/leak", "RESTIC_PASSWORD": "wrong"}):
                runtime.restic({"repository": REPO}, "backup", "--stdin", input=b"synthetic-only")
                command = run.call_args.args[0]
                env = run.call_args.kwargs["env"]
                self.assertIn("s3:https://s3.example.test/private-backups/company/application", command)
                self.assertIn("--password-file", command)
                self.assertIn("s3.region=eu-central-1", command)
                self.assertTrue(all(env[key] == value for key, value in credentials.items()))
                self.assertFalse(any(value in json.dumps(command) for value in credentials.values()))
                self.assertNotIn("AWS_ENDPOINT_URL", env)
                self.assertNotIn("RESTIC_DEBUG_LOG", env)
                self.assertNotIn("RESTIC_PASSWORD", env)
                self.assertEqual(os.environ["AWS_SECRET_ACCESS_KEY"], "wrong")

    def test_cloud_escrow_never_invokes_remote_transfer(self):
        for remote in (REPO, AZURE):
            with self.subTest(type=remote["type"]), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                (root / "private").mkdir()
                (root / "private/restic-password.age").write_bytes(b"encrypted-envelope")
                (root / "private/escrow-recipient").write_text("ssh-ed25519 test-key\n")
                with patch.object(runtime, "BASE", root), patch.object(runtime, "private_file", side_effect=lambda path: path), \
                        patch.object(runtime, "sftp", side_effect=AssertionError("Cloud escrow must remain local")), \
                        patch.object(runtime, "run", side_effect=AssertionError("No command needed")):
                    runtime.ensure_escrow({"repository": remote, "recoveryRecipient": "ssh-ed25519 test-key"})

    def test_azure_uses_native_backend_and_only_the_local_key_or_sas(self):
        for credentials in ({"AZURE_ACCOUNT_KEY": "dGVzdC1hY2NvdW50LWtleQ=="}, {"AZURE_ACCOUNT_SAS": "?sv=2024-11-04&ss=b&sig=test%2Fsig"}):
            with self.subTest(credentials=list(credentials)), tempfile.TemporaryDirectory() as temporary:
                path = Path(temporary) / "azure-credentials.json"
                path.write_text(json.dumps(credentials))
                requested = []
                ambient = {"AZURE_CLIENT_SECRET": "ambient", "AZURE_FORCE_CLI_CREDENTIAL": "true", "AZURE_ACCOUNT_NAME": "other",
                           "AZURE_ACCOUNT_KEY": "wrong", "AWS_SECRET_ACCESS_KEY": "wrong", "RESTIC_PASSWORD": "wrong"}
                with patch.object(runtime, "private_file", side_effect=lambda value: requested.append(value.name) or path), \
                        patch.object(runtime, "run", return_value=b"ok") as run, patch.dict(os.environ, ambient):
                    runtime.restic({"repository": {**AZURE, "endpointSuffix": "core.usgovcloudapi.net"}}, "snapshots")
                command, env = run.call_args.args[0], run.call_args.kwargs["env"]
                self.assertEqual(requested, ["azure-credentials.json"])
                self.assertEqual(command[1:3], ["--repo", "azure:flow-like-backups:/company/application"])
                self.assertFalse(any(value.startswith("s3.") for value in command))
                self.assertEqual(env["AZURE_ACCOUNT_NAME"], "flowbackups01")
                self.assertEqual(env["AZURE_ENDPOINT_SUFFIX"], "core.usgovcloudapi.net")
                self.assertTrue(all(env[key] == value for key, value in credentials.items()))
                self.assertFalse({"AZURE_CLIENT_SECRET", "AZURE_FORCE_CLI_CREDENTIAL", "AWS_SECRET_ACCESS_KEY", "RESTIC_PASSWORD"} & set(env))
                self.assertEqual(len({"AZURE_ACCOUNT_KEY", "AZURE_ACCOUNT_SAS"} & set(env)), 1)
                self.assertFalse(any(value in json.dumps(command) for value in credentials.values()))
        self.assertNotIn("AZURE_ENDPOINT_SUFFIX", runtime.repository.environment(AZURE, {"AZURE_ACCOUNT_KEY": "key"}))
        self.assertEqual(runtime.repository.credential_file(REPO), "s3-credentials.json")

    def test_azure_coordinates_reject_credentials_bad_names_and_endpoints(self):
        self.assertIs(runtime.repository.validate(AZURE), AZURE)
        for field, value in [("accountName", "Flowbackups"), ("accountName", "ab"), ("accountName", "a" * 25), ("accountName", "flow-backups"),
                             ("container", "ab"), ("container", "-backups"), ("container", "flow--backups"), ("container", "backups-"),
                             ("container", "Backups"), ("container", "$root"), ("container", "a" * 64), ("prefix", "../repository"),
                             ("prefix", "/repo"), ("prefix", "a//b"), ("endpointSuffix", "https://core.windows.net"),
                             ("endpointSuffix", "localhost"), ("endpointSuffix", "core.windows.net/path"), ("endpointSuffix", "Core.Windows.Net"),
                             ("endpointSuffix", "core.windows.net:80"), ("AZURE_ACCOUNT_KEY", "inline-secret"), ("accountKey", "inline-secret"),
                             ("sas", "?sv=inline"), ("endpoint", "https://flowbackups01.blob.core.windows.net"), ("region", "westeurope")]:
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                runtime.repository.validate({**AZURE, field: value})
        for broken in ({**REPO, "type": "azure"}, {**AZURE, "type": "s3"}, {**AZURE, "type": "gcs"}, {**AZURE, "prefix": 7}):
            with self.subTest(broken=broken), self.assertRaises(ValueError):
                runtime.repository.validate(broken)

    def test_bad_azure_credential_files_fail_before_starting_restic(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "credentials"
            for value in [{}, {"AZURE_ACCOUNT_KEY": "key", "AZURE_ACCOUNT_SAS": "sig"}, {"AZURE_ACCOUNT_NAME": "flowbackups01"},
                          {"AZURE_ACCOUNT_KEY": "key", "AZURE_CLIENT_SECRET": "secret"}, {"AZURE_ACCOUNT_SAS": "sv=1 &sig=2"},
                          {"AWS_ACCESS_KEY_ID": "key", "AWS_SECRET_ACCESS_KEY": "secret"}, ["AZURE_ACCOUNT_KEY"]]:
                path.write_text(json.dumps(value))
                with self.subTest(value=value), patch.object(runtime, "private_file", return_value=path), \
                        patch.object(runtime, "run") as run, self.assertRaises(ValueError):
                    runtime.restic({"repository": AZURE}, "init")
                run.assert_not_called()

    def test_inventory_accepts_azure_and_rejects_overlapping_containers(self):
        site = fixtures.configured()
        site["applicationBackup"] = {"enabled": True, "repository": copy.deepcopy(AZURE)}
        site["controlPlaneBackup"] = {"enabled": True, "repository": {**AZURE, "prefix": "company/control-plane"}}
        self.assertIs(fixtures.nixos.validate(site), site)
        for change in ({"prefix": "company"}, {"prefix": "company/application/nested"}):
            broken = copy.deepcopy(site)
            broken["controlPlaneBackup"]["repository"].update(change)
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "nonoverlapping"):
                fixtures.nixos.validate(broken)
        for change in ({"accountName": "otheraccount"}, {"container": "other-container"}, {"endpointSuffix": "core.chinacloudapi.cn"}):
            separate = copy.deepcopy(site)
            separate["controlPlaneBackup"]["repository"].update(change, prefix="company/application")
            with self.subTest(change=change):
                self.assertIs(fixtures.nixos.validate(separate), separate)
        site["controlPlaneBackup"]["repository"] = {**REPO, "prefix": "company/application"}
        self.assertIs(fixtures.nixos.validate(site), site)
        site["controlPlaneBackup"]["targetNode"] = "flow-backup-01"
        with self.assertRaisesRegex(ValueError, "either"):
            fixtures.nixos.validate(site)

    def test_restore_pipeline_does_not_pass_credentials_to_kubernetes(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "output"
            producer = [sys.executable, "-c", "import os,sys; assert os.environ['FLOW_TEST_CREDENTIAL']=='synthetic'; sys.stdout.buffer.write(b'archive')"]
            consumer = [sys.executable, "-c", "import os,sys,pathlib; assert 'FLOW_TEST_CREDENTIAL' not in os.environ; pathlib.Path(sys.argv[1]).write_bytes(sys.stdin.buffer.read())", str(output)]
            restore.pipeline(producer, consumer, producer_env={**os.environ, "FLOW_TEST_CREDENTIAL": "synthetic"})
            self.assertEqual(output.read_bytes(), b"archive")

    def test_cloud_transport_checks_local_file_and_never_uses_ssh_identity(self):
        with patch.object(runtime, "private_file") as private, patch.object(runtime, "restic_environment") as environment:
            runtime.check_private_inputs({"repository": REPO})
        self.assertEqual([call.args[0].name for call in private.call_args_list], ["restic-password"])
        environment.assert_called_once()

    def test_bad_credential_files_fail_before_starting_restic(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "credentials"
            for value in [{}, {"AWS_ACCESS_KEY_ID": "key", "AWS_SECRET_ACCESS_KEY": "secret\n"},
                          {"AWS_ACCESS_KEY_ID": "key", "AWS_SECRET_ACCESS_KEY": "secret", "RESTIC_PASSWORD": "override"},
                          {"AWS_ACCESS_KEY_ID": "key", "AWS_SECRET_ACCESS_KEY": "s" * 9000}]:
                path.write_text(json.dumps(value))
                with patch.object(runtime, "private_file", return_value=path), patch.object(runtime, "run") as run:
                    with self.assertRaises(ValueError):
                        runtime.restic({"repository": REPO}, "init")
                    run.assert_not_called()

    def test_changed_cloud_repository_stops_before_backup_or_retention(self):
        with tempfile.TemporaryDirectory() as temporary:
            identity = Path(temporary) / "repository-id"
            identity.write_text("old-repository")
            with patch.object(runtime, "private_file", return_value=identity), \
                    patch.object(runtime, "restic", return_value=b'{"id":"other-repository"}') as restic:
                with self.assertRaisesRegex(ValueError, "Repository identity changed"):
                    runtime.checked_repository({"repository": REPO})
                self.assertEqual(restic.call_args.args[1:], ("cat", "config"))


if __name__ == "__main__":
    unittest.main()
