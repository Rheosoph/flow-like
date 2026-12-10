"""Require complete sets, bounded identities and an isolated restore environment."""

import base64
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("backup_tests", Path(__file__).with_name("test_application_backup.py"))
fixtures = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fixtures)
app = fixtures.app
SPEC = importlib.util.spec_from_file_location("application_restore", Path(__file__).parents[2] / "nix/modules/application-restore.py")
restore = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(restore)


class Transport:
    def __init__(self):
        self.operation = "a" * 32
        self.snapshots = [{"id": str(i) * 64, "tags": [app.OWNER, "set:" + self.operation, "component:" + component]}
                          for i, component in enumerate(sorted(restore.EXPECTED) + ["manifest.json"], 1)]
        self.manifest = {"schemaVersion": 1, "id": self.operation, "complete": True, "clusterUID": fixtures.config()["clusterUID"],
                         "namespace": "flow-like", "scope": "cold-application-backup", "snapshots": {
                             next(t.removeprefix("component:") for t in s["tags"] if t.startswith("component:")): s["id"] for s in self.snapshots[:-1]}}
        self.metadata = {"config": fixtures.config(), "databaseCounts": {"public.example": 2}}

    def restic(self, settings, *args):
        if args[0] == "snapshots":
            return json.dumps(self.snapshots).encode()
        return json.dumps(self.manifest if args[-1] == "manifest.json" else self.metadata).encode()


class RestoreTests(unittest.TestCase):
    def test_requires_final_commit_and_all_matching_components(self):
        transport = Transport()
        manifest, metadata = restore.completed_set(transport, {"sourceNode": "lab"}, fixtures.config(), transport.operation)
        self.assertEqual(set(manifest["snapshots"]), restore.EXPECTED)
        transport.manifest["scope"] = "hot-application-backup"
        restore.completed_set(transport, {"sourceNode": "lab"}, fixtures.config(), transport.operation)
        for mutate in (lambda t: t.snapshots.pop(), lambda t: t.snapshots.pop(0),
                       lambda t: t.manifest.update(scope="partial-application-backup"),
                       lambda t: t.manifest.update(complete=False), lambda t: t.manifest.update(namespace="other"),
                       lambda t: t.snapshots[0].update(tags=["component:database.dump"]),
                       lambda t: t.metadata["config"].update(namespace="other")):
            value = Transport()
            mutate(value)
            with self.assertRaises(ValueError):
                restore.completed_set(value, {"sourceNode": "lab"}, fixtures.config(), value.operation)

    def test_api_endpoint_migration_keeps_backup_set_bound_to_cluster_uid(self):
        transport = Transport()
        migrated = fixtures.config()
        migrated["server"] = "https://192.0.2.15:6443"
        restore.completed_set(transport, {"sourceNode": "lab"}, migrated, transport.operation)
        migrated["clusterUID"] = "different-cluster"
        with self.assertRaisesRegex(ValueError, "source application"):
            restore.completed_set(transport, {"sourceNode": "lab"}, migrated, transport.operation)

    def test_only_three_application_roles_come_from_explicit_credential_urls(self):
        data = {key: base64.b64encode(f"postgresql://{role}:password%27quoted@source/flowlike?sslmode=verify-full".encode()).decode()
                for key, role in zip(("DATABASE_URL", "API_DATABASE_URL", "AUDIT_DATABASE_URL"), ("flowlike_migration", "flowlike_api", "flowlike_audit"))}
        metadata = {"inventory": {"resources": [{"kind": "Secret", "data": data}]}}
        passwords = restore.role_passwords(metadata)
        self.assertEqual(set(passwords), restore.ROLES)
        self.assertEqual(passwords["flowlike_api"], "password'quoted")
        data["API_DATABASE_URL"] = base64.b64encode(b"postgresql://postgres:secret@source/flowlike").decode()
        with self.assertRaisesRegex(ValueError, "invalid"):
            restore.role_passwords(metadata)

    def test_policies_deny_traffic_before_restore_pods_and_no_dispatch_exists(self):
        policies = restore.deny_policies(app, "a" * 32, "isolated")
        network = policies[0]["spec"]
        self.assertEqual(network["podSelector"], {})
        self.assertEqual(network["egress"], [])
        self.assertEqual(network["ingress"], [])
        self.assertEqual(policies[1]["spec"]["egressDeny"], [{"toEntities": ["all"]}])
        pod = restore.database_pod(app, "a" * 32, "isolated", fixtures.config()["readerImage"])
        self.assertFalse(pod["spec"]["automountServiceAccountToken"])
        self.assertIn("listen_addresses=''", pod["spec"]["containers"][0]["command"][-1])
        self.assertNotIn("secret", json.dumps(pod).lower())
        for component in ("redis", "rustfs"):
            reader = restore.write_pod(app, fixtures.config(), "a" * 32, component)
            self.assertEqual(reader["spec"]["containers"][0]["command"], ["/bin/sh", "-ec", "exec sleep 7200"])
            self.assertFalse(reader["spec"]["automountServiceAccountToken"])
            self.assertEqual(reader["spec"]["volumes"][0]["persistentVolumeClaim"]["claimName"], component + "-data")

    def test_restore_namespace_ownership_is_uid_bound(self):
        client = fixtures.Client()
        client.objects[("namespace", "flow-like")] = {"metadata": {"uid": "original", "labels": restore.labels(app, "a" * 32)}}
        journal = {"id": "a" * 32, "namespace": "flow-like", "namespaceUID": "original"}
        restore.check_namespace(client, journal, app)
        client.objects[("namespace", "flow-like")]["metadata"]["uid"] = "replacement"
        with self.assertRaisesRegex(ValueError, "identity"):
            restore.check_namespace(client, journal, app)

    def test_storage_and_images_need_explicit_bounded_inputs(self):
        for size in ("0Gi", "10", "-1Gi", "1Gi; touch /tmp/x"):
            with self.assertRaises(ValueError):
                restore.claim(app, "a" * 32, "isolated", "data", size, "longhorn-r1")
        with self.assertRaises(ValueError):
            restore.database_pod(app, "a" * 32, "isolated", "postgres:latest")

    def test_cleanup_absent_namespace_still_handles_only_recorded_retained_volumes(self):
        client = fixtures.Client()
        operation = "a" * 32
        class Target:
            def __init__(self):
                self.commands = []
                self.replaced = False
            def get(self, kind, name=None, namespace=True, optional=False):
                if kind == "namespace":
                    return None
                if kind == "pv":
                    return {"metadata": {"uid": "pv-replaced" if self.replaced else "pv-original"}, "spec": {"claimRef": {"uid": "pvc-original"}}}
                return {"metadata": {"uid": "volume-original"}}
            def command(self, *args, input_value=None):
                self.commands.append((args, json.loads(input_value) if input_value else None))
        with tempfile.TemporaryDirectory() as temporary, patch.object(app, "BASE", Path(temporary)):
            path = Path(temporary) / "restores" / operation / "journal.json"
            path.parent.mkdir(parents=True)
            journal = {"id": operation, "namespace": "isolated", "clusterUID": client.config["clusterUID"],
                       "volumes": [{"pvName": "recorded-pv", "pvUID": "pv-original", "pvcUID": "pvc-original", "volumeName": "recorded-volume", "volumeUID": "volume-original"}]}
            app.save(path, journal)
            target = Target()
            target.replaced = True
            with patch.object(app, "Kubernetes", return_value=target), self.assertRaisesRegex(ValueError, "identity"):
                restore.cleanup(app, client, operation)
            self.assertEqual(target.commands, [])
            target.replaced = False
            with patch.object(app, "Kubernetes", return_value=target):
                restore.cleanup(app, client, operation)
            deletions = [payload for args, payload in target.commands if args[0] == "delete"]
            self.assertEqual({d["preconditions"]["uid"] for d in deletions}, {"pv-original", "volume-original"})
            self.assertEqual(json.loads(path.read_text())["state"], "cleaned")


if __name__ == "__main__":
    unittest.main()
