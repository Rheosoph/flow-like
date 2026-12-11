"""Render application trust mounts, including the isolated execution manager."""

import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("chart_tests", Path(__file__).with_name("test_chart.py"))
chart = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(chart)


@unittest.skipUnless(chart.yaml, "PyYAML required")
class TrustBundleTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        chart.ChartTest.setUpClass()

    @classmethod
    def tearDownClass(cls):
        chart.ChartTest.tearDownClass()

    def test_public_and_site_roots_reach_application_containers(self):
        docs = chart.ChartTest.render("--set", "global.trustBundle.configMapName=flow-like-trust,compiler.enabled=true,query.enabled=true,web.enabled=true,signaling.enabled=true")
        expected = {"api", "compiler", "query", "web", "audit-worker", "execution-manager", "queue-bridge", "signaling", "object-store-conformance"}
        observed = set()
        for doc in docs:
            suffix = doc["metadata"]["name"].removeprefix("flow-like-")
            if suffix not in expected or doc["kind"] not in ("Deployment", "Job"):
                continue
            observed.add(suffix)
            pod = doc["spec"]["template"]["spec"]
            with self.subTest(component=suffix):
                trust = next(v for v in pod["volumes"] if v["name"] == "site-trust")
                self.assertEqual(trust["configMap"]["name"], "flow-like-trust")
                self.assertEqual({i["key"] for i in trust["configMap"]["items"]}, {"ca.crt", "ca-bundle.crt"})
                self.assertNotIn("secret", trust)
                self.assertNotIn("hostPath", trust)
                main = pod["containers"][0]
                self.assertTrue(next(m for m in main["volumeMounts"] if m["name"] == "site-trust")["readOnly"])
                env = {e["name"]: e for e in main["env"]}
                self.assertEqual(len(env), len(main["env"]))
                for name in ("SSL_CERT_FILE", "REQUESTS_CA_BUNDLE", "AWS_CA_BUNDLE", "CURL_CA_BUNDLE"):
                    self.assertEqual(env[name]["value"], "/etc/flow-like/trust/ca-bundle.crt")
                self.assertEqual(env["NODE_EXTRA_CA_CERTS"]["value"], "/etc/flow-like/trust/ca.crt")
                if suffix == "execution-manager":
                    self.assertEqual(env["SANDBOX_CA_CONFIGMAP"]["value"], "flow-like-trust")
        self.assertEqual(observed, expected)

    def test_default_does_not_replace_container_trust_and_bad_names_fail(self):
        for doc in chart.ChartTest.docs:
            pod = doc.get("spec", {}).get("template", {}).get("spec", {})
            self.assertFalse(any(v["name"] == "site-trust" for v in pod.get("volumes", [])))
            for container in pod.get("containers", []):
                self.assertFalse(any(e["name"] == "SSL_CERT_FILE" for e in container.get("env", [])))
        error = chart.ChartTest.render("--set-string", "global.trustBundle.configMapName=../private", valid=False)
        self.assertIn("must be a Kubernetes DNS label", error)

    def test_query_health_port_is_permitted_only_from_local_node(self):
        docs = chart.ChartTest.render("--set", "query.enabled=true,query.service.port=18090")
        policy = next(doc for doc in docs if doc["kind"] == "CiliumNetworkPolicy" and doc["metadata"]["name"] == "flow-like-node-health-probes")
        rule = policy["spec"]["ingress"][0]
        self.assertEqual(rule["fromEntities"], ["host"])
        self.assertIn({"port": "18090", "protocol": "TCP"}, rule["toPorts"][0]["ports"])


if __name__ == "__main__":
    unittest.main()
