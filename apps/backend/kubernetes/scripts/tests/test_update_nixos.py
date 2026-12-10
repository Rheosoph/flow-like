import copy
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
spec = importlib.util.spec_from_file_location("update_nixos", SCRIPTS / "update-nixos.py")
update = importlib.util.module_from_spec(spec)
spec.loader.exec_module(update)


class UpdateTests(unittest.TestCase):
    def setUp(self):
        self.site = update.nixos.example("three")
        self.node = self.site["nodes"][0]
        self.old = "/nix/store/" + "a" * 32 + "-nixos-system-test-26.11"
        self.new = "/nix/store/" + "b" * 32 + "-nixos-system-test-26.11"

    def test_identity_guard_allows_api_endpoint_staging(self):
        desired = copy.deepcopy(self.site)
        desired["cluster"]["apiVirtualIP"] = {"address": "192.0.2.15", "routerId": 75}
        update.identity_guard(self.site, desired, self.node["name"])

    def test_identity_guard_rejects_storage_network_and_role_changes(self):
        for field, value in (("rootUUID", "different"), ("ipv4", "192.0.2.20"), ("roles", ["worker"])):
            desired = copy.deepcopy(self.site)
            desired["nodes"][0][field] = value
            with self.assertRaises(ValueError):
                update.identity_guard(self.site, desired, self.node["name"])
        desired = copy.deepcopy(self.site)
        desired["network"]["gateway"] = "192.0.2.2"
        with self.assertRaises(ValueError):
            update.identity_guard(self.site, desired, self.node["name"])

    def test_bundle_hash_covers_contents_and_rejects_links(self):
        with tempfile.TemporaryDirectory() as temporary:
            bundle = Path(temporary)
            for name in ("flake.nix", "flake.lock", "site.json", "modules/default.nix"):
                path = bundle / name
                path.parent.mkdir(exist_ok=True)
                path.write_text("first")
            first = update.bundle_files(bundle)[2]
            (bundle / "modules/default.nix").write_text("second")
            self.assertNotEqual(first, update.bundle_files(bundle)[2])
            (bundle / "modules/link.nix").symlink_to(bundle / "flake.nix")
            with self.assertRaises(ValueError):
                update.bundle_files(bundle)

    def test_rollback_restores_source_and_boot_profile_and_has_valid_shell(self):
        root, unit = update.paths(self.node, "a" * 64)
        script = update.rollback_script(root, unit, self.old)
        self.assertIn("flock -x 9", script)
        self.assertIn("previous-source /etc/nixos", script)
        self.assertIn(f"--set {self.old}", script)
        self.assertIn(f"{self.old}/bin/switch-to-configuration switch", script)
        self.assertIn("/committed || exit 0", script)
        subprocess.run(["bash", "-n"], input=script, text=True, check=True)

    def test_apply_refuses_changed_bundle_before_remote_operations(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = Path(temporary) / "plan.json"
            plan.write_text(json.dumps({"schemaVersion": 1, "node": self.node["name"], "ipv4": self.node["ipv4"],
                "bundleSHA256": "a" * 64, "previousSiteSHA256": update.digest(self.site), "oldSystem": self.old,
                "newSystem": self.new, "systemEtcDiff": "", "rollbackSeconds": 300}))
            with patch.object(update, "remote") as remote:
                with self.assertRaises(ValueError):
                    update.apply(SimpleNamespace(plan=plan), self.site, self.node, "", "b" * 64)
                remote.assert_not_called()

    def test_failed_health_runs_rollback_without_committing(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = Path(temporary) / "plan.json"
            plan.write_text(json.dumps({"schemaVersion": 1, "node": self.node["name"], "ipv4": self.node["ipv4"],
                "bundleSHA256": "a" * 64, "previousSiteSHA256": update.digest(self.site), "oldSystem": self.old,
                "newSystem": self.new, "systemEtcDiff": "", "rollbackSeconds": 300}))
            with patch.object(update, "inspect", return_value=(self.old, self.site)), \
                 patch.object(update, "remote", return_value="") as remote, \
                 patch.object(update, "health", side_effect=[None, RuntimeError("API failed")]):
                with self.assertRaises(RuntimeError):
                    update.apply(SimpleNamespace(plan=plan), self.site, self.node, "", "a" * 64)
                scripts = [call.args[2] for call in remote.call_args_list]
                self.assertIn("--on-active=300s", scripts[0])
                self.assertIn("switch-to-configuration test", scripts[1])
                self.assertTrue(scripts[-1].endswith("/rollback.sh"))
                self.assertFalse(any("/accepted-source" in script for script in scripts))
                for script in scripts:
                    subprocess.run(["bash", "-n"], input=script, text=True, check=True)


if __name__ == "__main__":
    unittest.main()
