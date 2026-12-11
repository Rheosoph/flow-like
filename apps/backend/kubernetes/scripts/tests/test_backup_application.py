"""Derive a public allowlist without importing unrelated credentials or overwriting review files."""

import copy
import importlib.util
import io
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).parents[1]))
SPEC = importlib.util.spec_from_file_location("backup_application_controller", Path(__file__).parents[1] / "backup-application.py")
controller = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(controller)
SPEC = importlib.util.spec_from_file_location("backup_fixtures", Path(__file__).with_name("test_application_backup.py"))
fixtures = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fixtures)
SPEC = importlib.util.spec_from_file_location("site_fixtures", Path(__file__).with_name("test_nixos.py"))
sites = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(sites)


def inputs():
    client = fixtures.Client()
    docs = copy.deepcopy(client.objects[("deployment", None)]["items"] + client.objects[("statefulset", None)]["items"])
    for doc in docs:
        doc["kind"] = doc["kind"].title().replace("Statefulset", "StatefulSet")
    docs += [{"kind": "Ingress", "metadata": {"name": "flow-like-web"}, "spec": {"tls": [{"secretName": "flow-like-tls"}]}}]
    docs[0]["spec"]["template"]["spec"]["containers"] = [{"envFrom": [{"configMapRef": {"name": "flow-like-config"}}]}]
    database = {"metadata": {"name": "flow-like-db", "namespace": "flow-like", "labels": {"app.kubernetes.io/managed-by": "flow-like-database-bootstrap"}},
                "spec": {"imageName": fixtures.config()["readerImage"], "bootstrap": {"initdb": {"secret": {"name": "flow-like-db-owner"}}}},
                "status": {"certificates": {"serverCASecret": "flow-like-db-ca"}}}
    return {"cluster": {"apiServer": fixtures.config()["server"]}}, database, docs


class ConfigurationTests(unittest.TestCase):
    def test_stateless_embedding_services_need_explicit_exclusion_and_retain_secret_allowlist(self):
        site, database, docs = inputs()
        for component in ("embedding-gateway", "embedding-worker"):
            resource = copy.deepcopy(docs[0])
            resource["metadata"]["name"] = "flow-like-" + component
            resource["metadata"]["labels"][fixtures.app.COMPONENT] = component
            resource["spec"]["template"]["spec"]["containers"] = [{"env": []}]
            if component == "embedding-gateway":
                resource["spec"]["template"]["spec"]["containers"][0]["env"] = [{"name": "API_KEY", "valueFrom": {
                    "secretKeyRef": {"name": "flow-like-embeddings", "key": "INTERNAL_EMBEDDING_SECRET"}}}]
            docs.append(resource)
        with self.assertRaisesRegex(ValueError, "Unexpected"):
            controller.derive_configuration(site, database, docs, fixtures.config()["clusterUID"], "longhorn-r1", [])
        excluded = ["embedding-gateway", "embedding-worker"]
        result = controller.derive_configuration(site, database, docs, fixtures.config()["clusterUID"], "longhorn-r1", excluded)
        self.assertEqual(result["excludedComponents"], excluded)
        self.assertIn("flow-like-embeddings", result["secrets"])

    def test_derives_explicit_resources_and_uses_actual_database_ca(self):
        site, database, docs = inputs()
        result = controller.derive_configuration(site, database, docs, fixtures.config()["clusterUID"], "longhorn-r1", [])
        self.assertEqual(result["secrets"], ["flow-like-db-ca", "flow-like-db-owner", "flow-like-tls"])
        self.assertEqual(result["configMaps"], ["flow-like-config"])
        self.assertEqual(result["volumes"]["redis"]["claim"], "flow-like-redis")
        self.assertNotIn("flow-like-database-ca", result["secrets"])

    @unittest.skipUnless(importlib.util.find_spec("yaml"), "PyYAML required")
    def test_every_controller_the_chart_renders_is_known_to_the_backup(self):
        # The runtime refuses unknown controllers, so a new chart component fails the nightly backup.
        spec = importlib.util.spec_from_file_location("chart_tests", Path(__file__).with_name("test_chart.py"))
        chart = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(chart)
        chart.ChartTest.setUpClass()
        try:
            docs = chart.ChartTest.render("--set", "toolExecutor.enabled=true,compiler.enabled=true,signaling.enabled=true")
        finally:
            chart.ChartTest.tearDownClass()
        components = {d["metadata"]["labels"][fixtures.app.COMPONENT] for d in docs if d["kind"] in ("Deployment", "StatefulSet")}
        self.assertIn("tool-executor", components)
        # Backups require the CloudNativePG database, never the chart's internal one.
        components.discard("cockroachdb")
        self.assertEqual(components - fixtures.app.WRITERS - fixtures.app.EXCLUDABLE, set())

    def test_refuses_foreign_namespace_controller_or_unowned_database(self):
        for mutate in (lambda db, docs: docs[0]["metadata"].update(namespace="other"),
                       lambda db, docs: docs[0]["metadata"]["labels"].update({fixtures.app.COMPONENT: "unknown"}),
                       lambda db, docs: db["metadata"].update(labels={})):
            site, database, docs = inputs()
            mutate(database, docs)
            with self.assertRaises(ValueError):
                controller.derive_configuration(site, database, docs, fixtures.config()["clusterUID"], "longhorn-r1", [])

    @unittest.skipUnless(importlib.util.find_spec("yaml"), "PyYAML required")
    def test_configure_checks_endpoint_and_writes_new_private_file_only(self):
        site, database, docs = inputs()
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary)
            manifest = path / "render.yaml"
            manifest.write_text("\n---\n".join(json.dumps(doc) for doc in docs))
            args = SimpleNamespace(manifest=manifest, kubeconfig=path / "kubeconfig", context="reviewed", namespace="flow-like",
                                   database="flow-like-db", output=path / "backup.json", restore_storage_class="longhorn-r1", exclude_component=[])
            replies = [{"clusters": [{"cluster": {"server": site["cluster"]["apiServer"]}}]}, database, {"metadata": {"uid": fixtures.config()["clusterUID"]}}]
            with patch.object(controller.runtime, "run", side_effect=[json.dumps(r).encode() for r in replies]):
                controller.configure(args, site)
            self.assertEqual(args.output.stat().st_mode & 0o777, 0o600)
            with self.assertRaisesRegex(ValueError, "new configuration"):
                controller.configure(args, site)
            args.output = path / "other.json"
            with patch.object(controller.runtime, "run", return_value=b'{"clusters":[{"cluster":{"server":"https://wrong:6443"}}]}'):
                with self.assertRaisesRegex(ValueError, "exact site API"):
                    controller.configure(args, site)
            self.assertFalse(args.output.exists())


class OperatorTests(unittest.TestCase):
    def test_server_commands_use_selected_mode_and_site_allowlist(self):
        site = sites.configured()
        site["applicationBackup"] = {"enabled": True, "application": sites.application(), "repository": {
            "type": "azure", "accountName": "flowbackups01", "container": "flow-like-backups", "prefix": "lab/application"}}
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary)
            (path / "site.json").write_text(json.dumps(site))
            (path / "key").write_text("unused")
            (path / "known_hosts").write_text("unused")
            options = ["--config", str(path / "site.json"), "--identity", str(path / "key"), "--known-hosts", str(path / "known_hosts"), "--apply"]
            with patch.object(controller.subprocess, "run") as run, patch("sys.stdout", new_callable=io.StringIO) as output:
                controller.main(["backup", *options])
                plan = json.JSONDecoder().raw_decode(output.getvalue())[0]
                controller.main(["backup", "--mode", "cold", *options])
                controller.main(["check", *options])
                controller.main(["prepare", *options])
        hot, cold, check, prepare = run.call_args_list
        self.assertTrue(hot.args[0][-1].endswith("flow-like-application-backup backup --mode hot"))
        self.assertTrue(cold.args[0][-1].endswith("flow-like-application-backup backup --mode cold"))
        self.assertEqual(json.loads(cold.kwargs["input"]), sites.application())
        self.assertTrue(check.args[0][-1].endswith("flow-like-application-backup check"))
        self.assertIsNone(check.kwargs["input"])
        self.assertEqual((plan["mode"], plan["schedule"]["dailyHotBackupAtUTC"], plan["schedule"]["keepMonthly"]), ("hot", "01:30", 6))
        self.assertIn("/var/lib/flow-like/application-backup/private/azure-credentials.json", output.getvalue())
        self.assertNotIn("sshClientPublicKey", output.getvalue().rsplit("}", 1)[-1])


if __name__ == "__main__":
    unittest.main()
