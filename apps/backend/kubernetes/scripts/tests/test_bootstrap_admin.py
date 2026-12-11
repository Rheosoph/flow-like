import argparse
import copy
import importlib.util
import json
from pathlib import Path
import stat
import sys
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
SPEC = importlib.util.spec_from_file_location("bootstrap_admin", SCRIPTS / "bootstrap-admin.py")
admin = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(admin)

ACCOUNT = {"id": "canonical-api-subject", "email": "display@example.test", "name": "A Person",
           "permission": "0", "status": "ACTIVE", "createdAt": "2026-12-05T12:00:00+00:00"}
CONFIG = {"namespace": "flow-like", "cluster": "flow-like-db"}


class Client:
    def __init__(self):
        self.account = copy.deepcopy(ACCOUNT)
        self.administrators = 0
        self.cluster_uid = "kubernetes-uid"
        self.database_uid = "postgres-uid"
        self.pod_uid = "postgres-uid"
        self.ready = True
        self.raced = False
        self.queries = []

    def get(self, kind, name, *args):
        if kind == "clusters.postgresql.cnpg.io":
            return {"metadata": {"uid": self.database_uid, "labels": {"app.kubernetes.io/managed-by": admin.database.OWNER}},
                    "spec": {"bootstrap": {"initdb": {"database": "flowlike"}}}, "status": {"currentPrimary": "flow-like-db-1"}}
        if kind == "namespace":
            return {"metadata": {"uid": self.cluster_uid}}
        if kind == "pod":
            return {"metadata": {"ownerReferences": [{"uid": self.pod_uid}]},
                    "status": {"conditions": [{"type": "Ready", "status": "True" if self.ready else "False"}]}}
        raise AssertionError(kind)

    def kubectl(self, *args, input_value=None):
        if args[:2] == ("config", "view"):
            return json.dumps({"current-context": "lab", "clusters": [{"cluster": {"server": "https://cluster.example.test:6443"}}]})
        self.queries.append((args, input_value))
        if any(value.startswith("expected_permission=") for value in args):
            if self.raced:
                return "null"
            self.account["permission"] = str(int(self.account["permission"]) | 1)
            return json.dumps(self.account)
        return json.dumps({"administrators": self.administrators, "account": self.account})


def arguments(path, apply=False):
    return argparse.Namespace(server="https://cluster.example.test:6443", context="lab",
                              user_id=ACCOUNT["id"], plan=path, apply=apply)


class BootstrapAdminTests(unittest.TestCase):
    def test_plan_is_private_read_only_and_refuses_overwrite(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "admin.json"
            client = Client()
            admin.execute(client, arguments(path), CONFIG)
            plan = json.loads(path.read_text())
            self.assertEqual(plan["account"], ACCOUNT)
            self.assertEqual(plan["target"]["databaseUID"], "postgres-uid")
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            self.assertEqual(client.account["permission"], "0")
            original = path.read_bytes()
            with self.assertRaisesRegex(ValueError, "new private plan"):
                admin.execute(client, arguments(path), CONFIG)
            self.assertEqual(path.read_bytes(), original)

    def test_apply_requires_the_same_target_account_and_private_plan(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "admin.json"
            admin.execute(Client(), arguments(path), CONFIG)
            cases = (("cluster_uid", "new-cluster"), ("database_uid", "new-database"),
                     ("createdAt", "2026-12-05T13:00:00+00:00"), ("permission", "2"), ("id", "other-account"))
            for field, value in cases:
                client = Client()
                if field in ("cluster_uid", "database_uid"):
                    setattr(client, field, value)
                    if field == "database_uid":
                        client.pod_uid = value
                else:
                    client.account[field] = value
                with self.subTest(field=field), self.assertRaises(ValueError):
                    admin.execute(client, arguments(path, True), CONFIG)
                self.assertFalse(any(any(v.startswith("expected_permission=") for v in command) for command, _ in client.queries))
            path.chmod(0o644)
            with self.assertRaisesRegex(ValueError, "private file"):
                admin.execute(Client(), arguments(path, True), CONFIG)

    def test_existing_admin_inactive_or_missing_user_never_creates_a_plan(self):
        with tempfile.TemporaryDirectory() as directory:
            for kind in ("admin", "inactive", "missing"):
                client = Client()
                if kind == "admin":
                    client.administrators = 1
                elif kind == "inactive":
                    client.account["status"] = "BLOCKED"
                else:
                    client.account = None
                path = Path(directory) / (kind + ".json")
                with self.subTest(kind=kind), self.assertRaises(ValueError):
                    admin.execute(client, arguments(path), CONFIG)
                self.assertFalse(path.exists())

    def test_primary_must_be_ready_and_owned_by_the_reviewed_database(self):
        with tempfile.TemporaryDirectory() as directory:
            for field, value in (("ready", False), ("pod_uid", "foreign-database")):
                client = Client()
                setattr(client, field, value)
                with self.subTest(field=field), self.assertRaisesRegex(ValueError, "Ready Pod owned"):
                    admin.execute(client, arguments(Path(directory) / "admin.json"), CONFIG)
                self.assertFalse(client.queries)

    def test_sql_values_remain_psql_arguments_and_do_not_enter_the_sql_program(self):
        client = Client()
        marker = "subject'; UPDATE public.\"User\" SET permission=1; --"
        account = {**ACCOUNT, "permission": "2", "createdAt": "2026-12-05T12:00:00+00:00"}
        admin.query(client, CONFIG, "flow-like-db-1", marker, account)
        args, sql = client.queries[0]
        self.assertIn("user_id=" + marker, args)
        self.assertNotIn(marker, sql)
        self.assertIn("id = :'user_id'", sql)
        self.assertIn("permission = :'expected_permission'::bigint", sql)
        self.assertIn("\"createdAt\" = :'expected_created'::timestamptz", sql)
        self.assertNotIn("-c", args[args.index("psql"):])

    def test_racing_grant_fails_and_success_preserves_other_permission_bits(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "admin.json"
            client = Client()
            client.account["permission"] = "2"
            admin.execute(client, arguments(path), CONFIG)
            client.raced = True
            with self.assertRaisesRegex(ValueError, "no permission was granted"):
                admin.execute(client, arguments(path, True), CONFIG)
            self.assertEqual(client.account["permission"], "2")
            client.raced = False
            admin.execute(client, arguments(path, True), CONFIG)
            self.assertEqual(client.account["permission"], "3")


if __name__ == "__main__":
    unittest.main()
