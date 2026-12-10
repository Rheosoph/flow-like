"""Exercise installer target and credential boundaries without changing a machine."""

import argparse
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import stat
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("nixos_installer", Path(__file__).parents[2] / "nix/install-node.py")
installer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(installer)


class InstallerTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.bundle = self.directory / "bundle"
        self.root = self.directory / "target"
        self.keys = self.directory / "installer-keys"
        self.efi = self.directory / "firmware"
        for path in (self.bundle, self.root, self.keys, self.efi):
            path.mkdir()
        for path in ("modules", "tests", "hardware"):
            (self.bundle / path).mkdir()
        for path in ("flake.nix", "flake.lock", "install-node.py", "hardware/test-01.nix"):
            (self.bundle / path).write_text("reviewed public content")
        self.node = {"name": "test-01", "system": "x86_64-linux", "hardwareProfile": "generic",
                     "roles": ["control-plane", "worker", "storage"], "interface": "enp1s0", "ipv4": "192.0.2.11",
                     "rootUUID": "11111111-1111-4111-8111-111111111111", "efiUUID": "ABCD-1234",
                     "dataUUID": "22222222-2222-4222-8222-222222222222"}
        self.site = {"schemaVersion": 1, "nodes": [self.node], "network": {"prefixLength": 24},
                     "cluster": {"bootstrapNode": "test-01", "tokenFile": "/var/lib/flow-like/secrets/k3s-token"},
                     "admin": {"user": "operator", "sshAuthorizedKeys": ["public-key-test-fixture"]}}
        self.save_site()
        self.token = self.directory / "token"
        self.token.write_text("private-test-marker")
        self.token.chmod(0o600)
        (self.keys / "ssh_host_ed25519_key").write_text("installer-host-private-key-fixture")
        (self.keys / "ssh_host_ed25519_key.pub").write_text("installer-host-public-key-fixture")
        self.args = argparse.Namespace(bundle=self.bundle, node="test-01", token_file=self.token, apply=False)

    def save_site(self):
        (self.bundle / "site.json").write_text(json.dumps(self.site))

    def probe(self, arguments):
        if arguments[0] == "findmnt":
            target = arguments[arguments.index("--mountpoint") + 1]
            matches = [(path, uuid, fs) for path, uuid, fs in installer.expected_mounts(self.node, self.root) if str(path) == target]
            path, uuid, fs = matches[0]
            return json.dumps({"filesystems": [{"target": str(path), "uuid": uuid, "fstype": fs}]})
        if arguments[0] == "ip":
            return json.dumps([{"addr_info": [{"local": self.node["ipv4"], "prefixlen": 24}]}])
        raise AssertionError(arguments)

    def invoke(self, probe=None, run=None):
        # check_mounts receives the command function as a default argument.
        with patch.object(installer.os, "geteuid", return_value=0), patch.object(installer.platform, "machine", return_value="x86_64"), \
             patch.object(installer, "command", side_effect=probe or self.probe), \
             patch.object(installer, "check_mounts", wraps=installer.check_mounts) as check, \
             patch.object(installer.subprocess, "run", side_effect=run or (lambda *a, **k: subprocess.CompletedProcess(a[0], 0))) as execute:
            original_check = check._mock_wraps
            check.side_effect = lambda mounts: original_check(mounts, run=probe or self.probe)
            output = io.StringIO()
            with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                installer.install(self.args, root=self.root, host_keys_dir=self.keys, efi_dir=self.efi)
            return output.getvalue(), execute

    def test_preflight_leaves_target_untouched_and_never_prints_token(self):
        output, execute = self.invoke()
        self.assertIn("Preflight passed", output)
        self.assertNotIn("private-test-marker", output)
        self.assertEqual(list(self.root.iterdir()), [])
        execute.assert_not_called()

    def test_install_copies_only_public_source_and_runtime_secrets_separately(self):
        self.args.apply = True
        output, execute = self.invoke()
        copied_token = self.root / "var/lib/flow-like/secrets/k3s-token"
        self.assertEqual(copied_token.read_text(), "private-test-marker\n")
        self.assertEqual(stat.S_IMODE(copied_token.stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE((self.root / "etc/nixos").stat().st_mode), 0o700)
        self.assertEqual((self.root / "etc/ssh/ssh_host_ed25519_key").read_text(), "installer-host-private-key-fixture")
        self.assertFalse((self.root / "etc/nixos/token").exists())
        self.assertNotIn("private-test-marker", output)
        commands = [call.args[0] for call in execute.call_args_list]
        self.assertEqual(commands[0][0], "nix")
        self.assertEqual(commands[1], ["nixos-install", "--no-root-passwd", "--flake", f"path:{self.root}/etc/nixos#test-01"])

    def test_wrong_uuid_filesystem_or_parent_mount_stops_before_writes(self):
        for field, value in (("uuid", "wrong-disk"), ("fstype", "xfs"), ("target", "/")):
            def wrong(arguments):
                result = json.loads(self.probe(arguments))
                if arguments[0] == "findmnt":
                    result["filesystems"][0][field] = value
                return json.dumps(result)
            self.args.apply = True
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "separate"):
                self.invoke(probe=wrong)
            self.assertEqual(list(self.root.iterdir()), [])

    def test_existing_os_or_configuration_cannot_be_overwritten(self):
        for path in ("etc/nixos", "etc/os-release", "nix/var/nix/profiles/system"):
            target = self.root / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("preserve")
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, "Refusing to overwrite"):
                self.invoke()
            self.assertEqual(target.read_text(), "preserve")
            target.unlink()

    def test_symlink_in_target_path_cannot_redirect_token(self):
        outside = self.directory / "outside"
        outside.mkdir()
        (self.root / "var").symlink_to(outside, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "symlink"):
            self.invoke()
        self.assertEqual(list(outside.iterdir()), [])

    def test_installer_ip_prefix_and_uefi_must_match(self):
        def wrong_ip(arguments):
            return '[]' if arguments[0] == "ip" else self.probe(arguments)
        with self.assertRaisesRegex(ValueError, "inventory IP"):
            self.invoke(probe=wrong_ip)
        self.efi.rmdir()
        with self.assertRaisesRegex(ValueError, "UEFI"):
            self.invoke()

    def test_joining_node_requires_secure_token(self):
        self.site["cluster"]["bootstrapNode"] = "another-node"
        self.save_site()
        with self.assertRaisesRegex(ValueError, "full secure"):
            self.invoke()
        self.token.write_text("K10" + "a" * 64 + "::server:test-secret")
        self.invoke()

    def test_token_permissions_and_bundle_contents_are_checked(self):
        self.token.chmod(0o644)
        with self.assertRaisesRegex(ValueError, "chmod 600"):
            self.invoke()
        self.token.chmod(0o600)
        (self.bundle / "private.pem").write_text("unexpected")
        with self.assertRaisesRegex(ValueError, "unexpected files"):
            self.invoke()

    def test_nested_bundle_link_cannot_copy_external_credentials(self):
        (self.bundle / "modules/accidental-link").symlink_to(self.token)
        self.args.apply = True
        with self.assertRaisesRegex(ValueError, "without symlinks"):
            self.invoke()
        self.assertEqual(list(self.root.iterdir()), [])

    def test_missing_generic_hardware_and_duplicate_mounts_are_rejected(self):
        (self.bundle / "hardware/test-01.nix").unlink()
        with self.assertRaisesRegex(ValueError, "hardware file"):
            self.invoke()
        self.node["dataUUID"] = self.node["rootUUID"]
        with self.assertRaisesRegex(ValueError, "distinct"):
            installer.expected_mounts(self.node, self.root)

    def test_failed_install_keeps_runtime_files_and_source_for_explicit_resume(self):
        self.args.apply = True
        def fail(arguments, **kwargs):
            if arguments[0] == "nixos-install":
                raise subprocess.CalledProcessError(1, arguments)
            return subprocess.CompletedProcess(arguments, 0)
        with self.assertRaises(subprocess.CalledProcessError):
            self.invoke(run=fail)
        self.assertTrue((self.root / "etc/nixos/flake.lock").exists())
        self.assertTrue((self.root / "var/lib/flow-like/secrets/k3s-token").exists())
        with self.assertRaisesRegex(ValueError, "Refusing to overwrite"):
            self.invoke()


if __name__ == "__main__":
    unittest.main()
