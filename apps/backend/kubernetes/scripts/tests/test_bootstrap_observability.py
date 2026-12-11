"""Check the observability inventory, chart pins, UI exposure and ownership rules."""

import base64
import copy
import importlib.util
import json
import os
from pathlib import Path
import re
import tempfile
from types import SimpleNamespace
import unittest

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("observability", ROOT / "scripts/bootstrap-observability.py")
observability = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(observability)

BACKUP_UNITS = ["flow-like-application-backup", "flow-like-application-backup-check",
                "flow-like-control-plane-backup", "flow-like-control-plane-backup-check"]


def config():
    return json.loads((ROOT / "observability.example.json").read_text())


class Client:
    def __init__(self):
        cfg = config()
        self.args = SimpleNamespace(context=cfg["context"], server=cfg["server"])
        self.objects = {
            ("configmap", "flow-like-access", "-n", "kube-system"): {
                "metadata": {"labels": {"app.kubernetes.io/managed-by": "flow-like-access"}},
                "data": {"configuration": json.dumps({"ingress": {"address": "10.50.0.76"}})}},
            ("clusterissuer", "flow-like-lab-ca"): {"status": {"conditions": [{"type": "Ready", "status": "True"}]}},
            ("deployment", "traefik", "-n", "traefik"): {"spec": {"template": {"spec": {"containers": [
                {"args": ["--providers.kubernetesingress", "--providers.kubernetescrd"]}]}}}},
            ("service", "longhorn-frontend", "-n", "longhorn-system"): {},
            ("service", "hubble-ui", "-n", "kube-system"): {},
            **{("storageclass", name): {} for name in ("longhorn-r1", "longhorn-r3")},
            ("clusters.postgresql.cnpg.io", "flow-like-db", "-n", "flow-like"): {},
        }
        self.releases = []

    def kubectl(self, *args, input_value=None):
        if args[:2] == ("config", "view"):
            return json.dumps({"current-context": self.args.context, "clusters": [{"cluster": {"server": self.args.server}}]})
        if args[0] == "version":
            return json.dumps({"serverVersion": {"gitVersion": "v1.35.10+k3s1"}})
        raise AssertionError(args)

    def helm(self, *args):
        if args[0] == "version":
            return "v3.19.0"
        return json.dumps(self.releases)

    def get(self, *args, optional=False):
        if args in self.objects:
            return self.objects[args]
        if optional:
            return None
        raise AssertionError(args)


class ObservabilityTest(unittest.TestCase):
    def test_example_inventory_is_valid(self):
        observability.validate(config())

    def test_inventory_rejects_ambiguous_values(self):
        for path, value in ((("hosts", "hubble"), "grafana.flow-like.home.arpa"), (("hosts", "grafana"), "*.home.arpa"),
                            (("storage", "metrics", "size"), "20G"), (("retention", "logs"), "1w"),
                            (("storage", "logs", "storageClass"), "Longhorn")):
            broken = config()
            target = broken
            for key in path[:-1]:
                target = target[key]
            target[path[-1]] = value
            with self.subTest(path=path), self.assertRaises(ValueError):
                observability.validate(broken)
        extra = config()
        extra["hosts"]["prometheus"] = "prometheus.flow-like.home.arpa"
        with self.assertRaises(ValueError):
            observability.validate(extra)

    def test_every_chart_is_pinned_and_secrets_stay_out_of_the_plan(self):
        plan = observability.plan(config())
        for name, chart in plan["charts"].items():
            self.assertRegex(chart["sha256"], r"^[0-9a-f]{64}$", name)
            self.assertIn(chart["version"], chart["url"])
        for resource in plan["resources"]:
            if resource["kind"] == "Secret":
                self.assertTrue(all(v == "<redacted>" for v in resource.get("data", {}).values()))

    def test_only_uis_without_their_own_sign_in_get_basic_auth(self):
        ingresses = {m["metadata"]["namespace"]: m for m in observability.manifests(config()) if m["kind"] == "Ingress"}
        middlewares = {(m["metadata"]["namespace"], m["metadata"]["name"]) for m in observability.manifests(config()) if m["kind"] == "Middleware"}
        for name, ui in observability.UIS.items():
            annotation = ingresses[ui["namespace"]]["metadata"].get("annotations", {}).get("traefik.ingress.kubernetes.io/router.middlewares")
            if ui["auth"]:
                self.assertEqual(annotation, f"{ui['namespace']}-ui-auth@kubernetescrd")
                self.assertIn((ui["namespace"], "ui-auth"), middlewares)
            else:
                self.assertIsNone(annotation)
            self.assertEqual(ingresses[ui["namespace"]]["spec"]["tls"][0]["hosts"], [config()["hosts"][name]])

    def test_headlamp_pod_gets_no_cluster_role(self):
        values = observability.chart_values(config())["headlamp"]
        self.assertFalse(values["clusterRoleBinding"]["create"])
        binding = next(m for m in observability.manifests(config()) if m["kind"] == "ClusterRoleBinding")
        self.assertEqual(binding["subjects"], [{"kind": "ServiceAccount", "name": "headlamp-admin", "namespace": "headlamp"}])

    def test_backup_units_are_collected_and_alerted(self):
        args = observability.chart_values(config())["kube-prometheus-stack"]["prometheus-node-exporter"]["extraArgs"]
        include = re.compile(next(a.split("=", 1)[1] for a in args if a.startswith("--collector.systemd.unit-include=")))
        for unit in BACKUP_UNITS:
            self.assertTrue(include.fullmatch(unit + ".service") and include.fullmatch(unit + ".timer"), unit)
            self.assertTrue(re.fullmatch(observability.BACKUP_SERVICES, unit + ".service"), unit)
        self.assertTrue(re.fullmatch(observability.BACKUP_TIMERS, "flow-like-application-backup.timer"))
        groups = observability.rules(config(), observability.PLACEHOLDER_CREDENTIALS)["spec"]["groups"]
        expressions = [r["expr"] for g in groups for r in g["rules"] if g["name"] == "backups"]
        # PromQL double-quoted strings need the regex backslash escaped.
        self.assertTrue(all("\\\\." in e and "\\." not in e.replace("\\\\.", "") for e in expressions))

    def test_application_values_exist_in_the_chart(self):
        chart = (ROOT / "helm/values.yaml").read_text()
        for key in ("metricsScrapers:", "serviceMonitor:", "prometheusRule:", "  prometheus:\n    enabled: true", "  grafana:\n    enabled: true"):
            self.assertIn(key, chart)
        values = observability.application_values()
        self.assertEqual((values["monitoring"]["prometheus"], values["monitoring"]["grafana"]), ({"enabled": False}, {"enabled": False}))
        peer = values["networkPolicy"]["metricsScrapers"][0]
        self.assertEqual(peer["namespaceSelector"]["matchLabels"]["kubernetes.io/metadata.name"], observability.NAMESPACE)

    def test_database_metrics_are_open_to_prometheus_only(self):
        resources = observability.manifests(config())
        monitor = next(m for m in resources if m["metadata"]["name"] == "postgres-flow-like-db")
        self.assertEqual(monitor["spec"]["namespaceSelector"], {"matchNames": ["flow-like"]})
        self.assertEqual(monitor["spec"]["selector"]["matchLabels"], {"cnpg.io/cluster": "flow-like-db", "cnpg.io/podRole": "instance"})
        policy = next(m for m in resources if m["kind"] == "NetworkPolicy" and m["metadata"]["name"] == "flow-like-db-metrics")
        self.assertEqual(policy["spec"]["ingress"], [{"from": [observability.PROMETHEUS_PEER], "ports": [{"protocol": "TCP", "port": 9187}]}])
        database = next(g for g in observability.rules(config(), observability.PLACEHOLDER_CREDENTIALS)["spec"]["groups"] if g["name"] == "database")
        self.assertTrue(all('namespace="flow-like",pod=~"flow-like-db-[0-9]+"' in r["expr"] for r in database["rules"]))
        self.assertIn("cloudnative-pg-dashboard", {m["metadata"]["name"] for m in resources})

    def test_proxmox_waits_for_its_token_and_verifies_the_api_certificate(self):
        without = {**observability.PLACEHOLDER_CREDENTIALS, "proxmox": None}
        names = {m["metadata"]["name"] for m in observability.chart_dependents(config(), without)}
        self.assertFalse(names & {"pve-exporter", "proxmox-dashboard"})
        self.assertNotIn("proxmox", [g["name"] for g in observability.rules(config(), without)["spec"]["groups"]])
        token = "flowlike-monitor@pve!exporter=" + "0123abcd-0000-4000-8000-00000000abcd"
        credentials = {**without, "proxmox": {"token": token, "certificate": "-----BEGIN CERTIFICATE-----\n"}}
        resources = {(m["kind"], m["metadata"]["name"]): m for m in observability.chart_dependents(config(), credentials)}
        pod = resources[("Deployment", "pve-exporter")]["spec"]["template"]["spec"]
        self.assertEqual(pod["hostAliases"], [{"ip": "10.50.0.1", "hostnames": ["pve.lab.home.arpa"]}])
        self.assertTrue(pod["securityContext"]["runAsNonRoot"] and not pod["automountServiceAccountToken"])
        self.assertRegex(pod["containers"][0]["image"], r"@sha256:[0-9a-f]{64}$")
        self.assertIn({"name": "REQUESTS_CA_BUNDLE", "value": "/etc/pve-exporter/api.pem"}, pod["containers"][0]["env"])
        self.assertIn("api.pem", resources[("Secret", "pve-exporter")]["data"])
        settings = json.loads(base64.b64decode(resources[("Secret", "pve-exporter")]["data"]["pve.yml"]))["default"]
        self.assertEqual((settings["user"], settings["token_name"], settings["verify_ssl"]), ("flowlike-monitor@pve", "exporter", True))
        endpoint = resources[("ServiceMonitor", "pve-exporter")]["spec"]["endpoints"][0]
        self.assertEqual(endpoint["params"]["target"], ["pve.lab.home.arpa"])
        self.assertIn(("ConfigMap", "proxmox-dashboard"), resources)

    def test_proxmox_credentials_must_be_complete(self):
        with tempfile.TemporaryDirectory() as temporary:
            store = observability.Credentials(Path(temporary) / "private")
            self.assertIsNone(observability.proxmox_credentials(store))
            store.write("proxmox-exporter-token", "root@pam=secret")
            with self.assertRaises(ValueError):
                observability.proxmox_credentials(store)
            store.write("proxmox-exporter-token", "flowlike-monitor@pve!exporter=0123abcd-0000-4000-8000-00000000abcd")
            with self.assertRaises(ValueError):
                observability.proxmox_credentials(store)
            (store.directory / "proxmox-api.pem").write_text("-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n")
            self.assertEqual(observability.proxmox_credentials(store)["token"].split("!")[0], "flowlike-monitor@pve")

    def test_dashboards_are_pinned_and_resolve_the_prometheus_source(self):
        for pin in observability.DASHBOARDS.values():
            self.assertRegex(pin["sha256"], r"^[0-9a-f]{64}$")
            self.assertRegex(pin["url"], r"/(?:[0-9a-f]{40}|revisions/[0-9]+)/")
        original = observability.foundation.fetch_chart
        def fake(pin, destination):
            destination.write_text(json.dumps({"panels": [{"datasource": {"uid": "${DS_PROMETHEUS}"}}]}))
        observability.foundation.fetch_chart = fake
        try:
            with tempfile.TemporaryDirectory() as temporary:
                texts = observability.fetch_dashboards(["cloudnative-pg", "proxmox"], Path(temporary))
        finally:
            observability.foundation.fetch_chart = original
        self.assertIn("${DS_PROMETHEUS}", texts["cloudnative-pg"])
        self.assertEqual(json.loads(texts["proxmox"])["panels"][0]["datasource"]["uid"], observability.PROMETHEUS_UID)

    def test_credentials_directory_must_be_private(self):
        with tempfile.TemporaryDirectory() as temporary:
            open_dir = Path(temporary) / "open"
            open_dir.mkdir(mode=0o755)
            os.chmod(open_dir, 0o755)
            with self.assertRaises(ValueError):
                observability.Credentials(open_dir)
            store = observability.Credentials(Path(temporary) / "private")
            first = store.get("value", lambda: "one")
            self.assertEqual(store.get("value", lambda: "two"), first)
            self.assertEqual(os.stat(store.directory / "value").st_mode & 0o777, 0o600)

    def test_preflight_accepts_a_prepared_cluster_and_reports_the_ingress(self):
        self.assertEqual(observability.preflight(Client(), config()), ("1.35.10+k3s1", "10.50.0.76"))

    def test_preflight_refuses_missing_prerequisites_and_foreign_resources(self):
        def without_crd_provider(client):
            client.objects[("deployment", "traefik", "-n", "traefik")]["spec"]["template"]["spec"]["containers"][0]["args"] = ["--providers.kubernetesingress"]

        def without_hubble(client):
            del client.objects[("service", "hubble-ui", "-n", "kube-system")]

        def foreign_namespace(client):
            client.objects[("namespace", "monitoring")] = {"kind": "Namespace", "metadata": {"name": "monitoring", "labels": {}}}

        def other_release(client):
            client.releases = [{"name": "kube-prometheus-stack", "namespace": "prometheus", "chart": "kube-prometheus-stack-94.5.0"}]

        def without_database(client):
            del client.objects[("clusters.postgresql.cnpg.io", "flow-like-db", "-n", "flow-like")]

        def foreign_metrics_policy(client):
            client.objects[("networkpolicy", "flow-like-db-metrics", "-n", "flow-like")] = {
                "kind": "NetworkPolicy", "metadata": {"name": "flow-like-db-metrics", "labels": {}}}

        for change in (without_crd_provider, without_hubble, foreign_namespace, other_release, without_database, foreign_metrics_policy):
            client = Client()
            change(client)
            with self.subTest(change.__name__), self.assertRaises(ValueError):
                observability.preflight(client, copy.deepcopy(config()))


if __name__ == "__main__":
    unittest.main()
