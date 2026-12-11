"""Monitoring must discover the running components and report missing targets."""

import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("chart_tests", Path(__file__).with_name("test_chart.py"))
chart = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(chart)


@unittest.skipUnless(chart.yaml, "PyYAML required")
class MonitoringTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        chart.ChartTest.setUpClass()

    @classmethod
    def tearDownClass(cls):
        chart.ChartTest.tearDownClass()

    def test_manager_discovery_matches_its_service_and_missing_targets_alert(self):
        docs = chart.ChartTest.render("--set", "executionManager.warmPoolSize=1")
        config = next(d for d in docs if d["kind"] == "ConfigMap" and d["metadata"]["name"] == "flow-like-prometheus-config")["data"]
        scrape = chart.yaml.safe_load(config["prometheus.yml"])
        manager = next(j for j in scrape["scrape_configs"] if j["job_name"] == "flow-like-execution-manager")
        service = next(d for d in docs if d["kind"] == "Service" and d["metadata"]["name"] == "flow-like-execution-manager")
        labels = service["metadata"]["labels"]
        expected = ";".join([labels["app.kubernetes.io/instance"], labels["app.kubernetes.io/component"], service["spec"]["ports"][0]["name"]])
        self.assertEqual(manager["relabel_configs"][0]["regex"], expected)
        rules = {r["alert"]: r for g in chart.yaml.safe_load(config["alerting_rules.yml"])["groups"] for r in g["rules"]}
        self.assertIn("absent(up{", rules["FlowLikeExecutionManagerUnavailable"]["expr"])
        self.assertIn("absent(up{", rules["FlowLikeAPIMetricsUnavailable"]["expr"])
        self.assertIn("executor_warm_slots", rules["FlowLikeWarmReserveEmpty"]["expr"])
        self.assertNotIn("FlowLikeExecutorPoolExhausted", rules)

    def test_service_monitor_uses_the_api_metrics_listener(self):
        docs = chart.ChartTest.render("--set", "monitoring.serviceMonitor.enabled=true")
        monitor = next(d for d in docs if d["kind"] == "ServiceMonitor")
        api = next(d for d in docs if d["kind"] == "Service" and d["metadata"]["name"] == "flow-like-api")
        port = next(p for p in api["spec"]["ports"] if p["name"] == monitor["spec"]["endpoints"][0]["port"])
        self.assertEqual(port["port"], 9090)

    def test_service_monitors_keep_the_bundled_job_names(self):
        docs = chart.ChartTest.render("--set", "monitoring.serviceMonitor.enabled=true,toolExecutor.enabled=true,compiler.enabled=true")
        config = next(d for d in docs if d["kind"] == "ConfigMap" and d["metadata"]["name"] == "flow-like-prometheus-config")["data"]
        bundled = {j["job_name"] for j in chart.yaml.safe_load(config["prometheus.yml"])["scrape_configs"]}
        services = {(d["metadata"].get("labels", {}).get("app.kubernetes.io/component"), p["name"])
                    for d in docs if d["kind"] == "Service" for p in d["spec"]["ports"]}
        jobs = {}
        for monitor in (d for d in docs if d["kind"] == "ServiceMonitor"):
            component = monitor["spec"]["selector"]["matchLabels"]["app.kubernetes.io/component"]
            endpoint = monitor["spec"]["endpoints"][0]
            self.assertIn((component, endpoint["port"]), services)
            jobs[component] = endpoint["relabelings"][0]["replacement"]
        self.assertEqual(set(jobs), {"api", "compiler", "execution-manager", "tool-executor"})
        self.assertTrue({jobs[c] for c in ("api", "compiler", "execution-manager")} <= bundled)

    def test_prometheus_rule_carries_the_bundled_rules(self):
        docs = chart.ChartTest.render("--set", "monitoring.prometheusRule.enabled=true,monitoring.prometheusRule.rules[0].alert=Custom,monitoring.prometheusRule.rules[0].expr=vector(1)")
        config = next(d for d in docs if d["kind"] == "ConfigMap" and d["metadata"]["name"] == "flow-like-prometheus-config")["data"]
        bundled = [g for key in ("recording_rules.yml", "alerting_rules.yml") for g in chart.yaml.safe_load(config[key])["groups"]]
        groups = next(d for d in docs if d["kind"] == "PrometheusRule")["spec"]["groups"]
        self.assertEqual(groups[:-1], bundled)
        self.assertEqual(groups[-1], {"name": "flow-like-custom", "rules": [{"alert": "Custom", "expr": "vector(1)"}]})

    def test_external_scrapers_reach_the_metrics_listeners(self):
        peer = {"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "monitoring"}},
                "podSelector": {"matchLabels": {"app.kubernetes.io/name": "prometheus"}}}
        docs = chart.ChartTest.render("--set-json", "networkPolicy.metricsScrapers=" + chart.json.dumps([peer]))
        policy = next(d for d in docs if d["kind"] == "NetworkPolicy" and d["metadata"]["name"] == "flow-like-monitoring")
        self.assertEqual(policy["spec"]["ingress"][0]["from"][1:], [peer])
        default = next(d for d in chart.ChartTest.render() if d["kind"] == "NetworkPolicy" and d["metadata"]["name"] == "flow-like-monitoring")
        self.assertEqual(len(default["spec"]["ingress"][0]["from"]), 1)

    def test_every_dashboard_is_discoverable_by_an_external_grafana(self):
        docs = chart.ChartTest.render()
        dashboards = [d for d in docs if d["kind"] == "ConfigMap" and any(k.endswith(".json") for k in d.get("data", {}))]
        self.assertTrue(dashboards)
        for dashboard in dashboards:
            self.assertEqual(dashboard["metadata"]["labels"].get("grafana_dashboard"), "1", dashboard["metadata"]["name"])
            self.assertEqual(dashboard["metadata"]["annotations"]["grafana_folder"], "Flow-Like")

    def test_an_external_stack_replaces_the_bundled_prometheus_and_grafana(self):
        docs = chart.ChartTest.render("--set", "monitoring.prometheus.enabled=false,monitoring.grafana.enabled=false,"
                                      "monitoring.serviceMonitor.enabled=true,monitoring.prometheusRule.enabled=true")
        components = {d["metadata"].get("labels", {}).get("app.kubernetes.io/component") for d in docs if d["kind"] != "ConfigMap"}
        self.assertFalse(components & {"prometheus", "grafana"})
        self.assertFalse([d["metadata"]["name"] for d in docs if d["metadata"]["name"] in (
            "flow-like-prometheus", "flow-like-prometheus-config", "flow-like-grafana", "flow-like-grafana-config")])
        self.assertTrue(any(d["kind"] == "ConfigMap" and d["metadata"].get("labels", {}).get("grafana_dashboard") == "1" for d in docs))
        self.assertTrue({"ServiceMonitor", "PrometheusRule"} <= {d["kind"] for d in docs})
        api_policy = next(d for d in docs if d["kind"] == "NetworkPolicy" and d["metadata"]["name"] == "flow-like-kubernetes-api")
        self.assertNotIn("prometheus", api_policy["spec"]["podSelector"]["matchExpressions"][0]["values"])
        error = chart.ChartTest.render("--set", "monitoring.prometheus.enabled=false", valid=False)
        self.assertIn("bundled Grafana reads only the bundled Prometheus", error)

    def test_monitoring_images_accept_immutable_digests(self):
        digest = "sha256:" + "c" * 64
        docs = chart.ChartTest.render("--set", f"monitoring.prometheus.image.digest={digest},monitoring.grafana.image.digest={digest},global.imageRegistry=private.example/")
        for component in ("prometheus", "grafana"):
            pod = next(d for d in docs if d["kind"] == "Deployment" and d["metadata"]["name"] == "flow-like-" + component)
            self.assertTrue(pod["spec"]["template"]["spec"]["containers"][0]["image"].endswith("@" + digest))
            self.assertFalse(pod["spec"]["template"]["spec"]["containers"][0]["image"].startswith("private.example/"))

    def test_rule_changes_roll_the_prometheus_configuration(self):
        def checksum(size):
            docs = chart.ChartTest.render("--set", f"executionManager.warmPoolSize={size}")
            deployment = next(d for d in docs if d["kind"] == "Deployment" and d["metadata"]["name"] == "flow-like-prometheus")
            return deployment["spec"]["template"]["metadata"]["annotations"]["checksum/config"]
        self.assertNotEqual(checksum(0), checksum(1))


if __name__ == "__main__":
    unittest.main()
