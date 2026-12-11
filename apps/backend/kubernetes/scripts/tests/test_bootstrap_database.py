"""Database bootstrap must preserve credentials and refuse foreign resources."""

import copy
import importlib.util
import json
from pathlib import Path
import stat
import sys
import tempfile
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).parents[1]))
SPEC = importlib.util.spec_from_file_location("database_bootstrap", Path(__file__).parents[1] / "bootstrap-database.py")
database = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(database)


def config():
    return database.validate({"schemaVersion": 1, "namespace": "flow-like", "cluster": "flow-like-db",
                              "instances": 1, "storageClass": "longhorn-r3", "storageSizeGiB": 10})


class PreflightClient:
    def __init__(self, resources=None):
        self.resources = resources or {}
        self.writes = []

    def kubectl(self, *args):
        assert args == ("config", "view", "--minify", "-o", "json")
        return json.dumps({"current-context": "lab", "clusters": [{"cluster": {"server": "https://192.0.2.1:6443"}}]})

    def get(self, *args, optional=False):
        if args == ("storageclass", "longhorn-r3"):
            return {"reclaimPolicy": "Retain"}
        if args == ("nodes",):
            return {"items": [{"status": {"conditions": [{"type": "Ready", "status": "True"}]}}]}
        return self.resources.get(args)

    def helm(self, *args):
        if args == ("version", "--template", "{{.Version}}"):
            return "v4.0.4"
        assert args == ("list", "--all-namespaces", "-o", "json", "--max", "256", "--offset", "0")
        return "[]"

    def apply(self, obj):
        self.writes.append(obj)
        raise AssertionError("Unexpected cluster write")


class DatabaseBootstrapTest(unittest.TestCase):
    def test_only_explicit_supported_topologies_are_accepted(self):
        for key, value in (("instances", True), ("instances", 2), ("schemaVersion", True),
                           ("storageSizeGiB", 9), ("namespace", "flow-like;exit")):
            item = config()
            item[key] = value
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                database.validate(item)
        item = config()
        item["password"] = "accidental-inline-secret"
        with self.assertRaises(ValueError):
            database.validate(item)

    def test_initialization_is_private_and_never_rotates_existing_secrets(self):
        with tempfile.TemporaryDirectory() as root:
            directory = Path(root) / "database"
            passwords = database.private_inputs(directory, config(), True)
            self.assertEqual(len(set(passwords.values())), 3)
            self.assertEqual(stat.S_IMODE(directory.stat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE((directory / "credentials.json").stat().st_mode), 0o600)
            before = (directory / "credentials.json").read_bytes()
            with self.assertRaises(FileExistsError):
                database.private_inputs(directory, config(), True)
            self.assertEqual(before, (directory / "credentials.json").read_bytes())
            larger = {**config(), "instances": 3, "storageSizeGiB": 20}
            self.assertEqual(database.private_inputs(directory, larger), passwords)
            with self.assertRaisesRegex(ValueError, "different database"):
                database.private_inputs(directory, {**config(), "namespace": "different"})
            (directory / "credentials.json").chmod(0o644)
            with self.assertRaisesRegex(ValueError, "private directory"):
                database.private_inputs(directory, config())

    def test_runtime_settings_keep_tls_and_distinct_database_roles(self):
        passwords = {role: str(index) * 64 for index, role in enumerate(database.ROLES)}
        env = database.connection_environment(config(), passwords, Path("/tmp/ca.pem"))
        for variable, role in zip(("DATABASE_URL", "API_DATABASE_URL", "AUDIT_DATABASE_URL"), database.ROLES):
            self.assertIn(role + ":" + passwords[role] + "@flow-like-db-rw.flow-like.svc.cluster.local:5432/flowlike", env[variable])
            self.assertIn("sslmode=verify-full&sslrootcert=/etc/database/ca.crt", env[variable])

    def test_foreign_operator_is_rejected_before_any_write(self):
        client = PreflightClient({("crd", "clusters.postgresql.cnpg.io"): {"metadata": {"name": "existing"}}})
        args = SimpleNamespace(context="lab", server="https://192.0.2.1:6443")
        with self.assertRaisesRegex(ValueError, "existing PostgreSQL operator"):
            database.provision(client, args, config(), {role: "a" * 64 for role in database.ROLES})
        self.assertEqual(client.writes, [])

    def test_differing_owner_password_is_rejected_before_any_write(self):
        desired = database.owner_secret(config(), {role: "a" * 64 for role in database.ROLES})
        different = copy.deepcopy(desired)
        different["data"]["password"] = "different"
        client = PreflightClient({("secret", "flow-like-db-owner", "-n", "flow-like"): different})
        args = SimpleNamespace(context="lab", server="https://192.0.2.1:6443")
        with self.assertRaisesRegex(ValueError, "does not rotate"):
            database.provision(client, args, config(), {role: "a" * 64 for role in database.ROLES})
        self.assertEqual(client.writes, [])

    def test_foreign_database_network_policy_is_not_adopted(self):
        client = PreflightClient({("networkpolicy", "flow-like-db-clients", "-n", "flow-like"):
                                  {"metadata": {"name": "flow-like-db-clients"}}})
        args = SimpleNamespace(context="lab", server="https://192.0.2.1:6443")
        with self.assertRaisesRegex(ValueError, "another installation"):
            database.provision(client, args, config(), {role: "a" * 64 for role in database.ROLES})
        self.assertEqual(client.writes, [])

    def test_network_policy_limits_database_clients_to_selected_release(self):
        manifest = database.network_policy({**config(), "release": "customer-lab"})
        peer = manifest["spec"]["ingress"][1]["from"][0]
        self.assertNotIn("namespaceSelector", peer)
        self.assertEqual(peer["podSelector"]["matchLabels"]["app.kubernetes.io/instance"], "customer-lab")
        components = peer["podSelector"]["matchExpressions"][0]["values"]
        self.assertEqual(set(components), {"api", "db-migration", "audit-worker"})
        self.assertNotIn("execution-sandbox", components)

    def test_kubelet_can_only_probe_the_local_database_health_port(self):
        policy = database.kubelet_policy(config())["spec"]
        self.assertEqual(policy["endpointSelector"]["matchLabels"], {"cnpg.io/cluster": "flow-like-db"})
        self.assertEqual(policy["ingress"], [{"fromEntities": ["host"],
                          "toPorts": [{"ports": [{"port": "8000", "protocol": "TCP"}]}]}])


if __name__ == "__main__":
    unittest.main()
