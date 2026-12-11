"""Check explicit access targeting, DNS ownership and certificate validation."""

import base64
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("access", Path(__file__).resolve().parents[1] / "bootstrap-access.py")
access = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(access)


def config():
    return {"schemaVersion": 1, "context": "lab", "server": "https://10.50.0.71:6443",
            "ingress": {"address": "10.50.0.76", "networkCIDR": "10.50.0.0/24", "interfaces": ["ens18"],
                        "nodes": ["lab-01", "lab-02", "lab-03"], "replicas": 2},
            "dns": {"mode": "coredns-hosts", "names": ["app.flow-like.home.arpa", "api.flow-like.home.arpa"]},
            "tls": {"mode": "private-ca", "namespace": "flow-like", "secretName": "flow-like-tls"}}


class Client:
    def __init__(self):
        cfg = config()
        self.args = SimpleNamespace(context=cfg["context"], server=cfg["server"])
        self.context = {"current-context": cfg["context"], "clusters": [{"cluster": {"server": cfg["server"]}}]}
        self.objects = {
            ("nodes",): {"items": [{"metadata": {"name": name}, "status": {"conditions": [{"type": "Ready", "status": "True"}],
                       "addresses": [{"type": "InternalIP", "address": f"10.50.0.{71 + index}"}]}} for index, name in enumerate(cfg["ingress"]["nodes"])]},
            ("services", "-A"): {"items": []},
            ("configmap", "coredns", "-n", "kube-system"): {"data": {"Corefile": ".:53 {\n hosts /etc/coredns/NodeHosts\n}\nimport /etc/coredns/custom/*.server\n"}},
            ("deployment", "coredns", "-n", "kube-system"): {"spec": {"template": {"spec": {
                "volumes": [{"name": "custom", "configMap": {"name": "coredns-custom"}}],
                "containers": [{"volumeMounts": [{"name": "custom", "mountPath": "/etc/coredns/custom"}]}]}}}},
        }
        self.releases = []
        self.version = "v1.35.10+k3s1"
        self.writes = []

    def get(self, *args, optional=False):
        if args in self.objects:
            return self.objects[args]
        if optional:
            return None
        raise AssertionError(args)

    def kubectl(self, *args, input_value=None):
        if args[:2] == ("config", "view"):
            return json.dumps(self.context)
        if args[0] == "version":
            return json.dumps({"serverVersion": {"gitVersion": self.version}})
        self.writes.append((args, json.loads(input_value) if input_value else None))
        return ""

    def helm(self, *args):
        if args[0] == "version":
            return "v4.0.4"
        if args[0] == "list":
            return json.dumps(self.releases)
        raise AssertionError(args)


class ConfigurationTests(unittest.TestCase):
    def test_plan_is_offline_and_customer_certificate_mode_skips_ca_controller(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "access.json"
            cfg = config()
            cfg["tls"]["mode"] = "existing-secret"
            cfg["dns"]["mode"] = "external"
            path.write_text(json.dumps(cfg))
            with patch.object(access.subprocess, "run") as run, patch("sys.stdout", new_callable=io.StringIO) as output:
                self.assertEqual(access.main(["--config", str(path)]), 0)
            run.assert_not_called()
            plan = json.loads(output.getvalue())
            self.assertNotIn("cert-manager", plan["charts"])
            self.assertEqual(plan["podDNS"], "Use existing site DNS")
            self.assertNotIn("tls.key", output.getvalue())

    def test_rejects_invalid_addresses_names_and_undeclared_fields(self):
        mutations = [lambda c: c.update(schemaVersion=True), lambda c: c.update(context=None),
                     lambda c: c["ingress"].update(address="10.50.0.0"),
                     lambda c: c["ingress"].update(address="8.8.8.8", networkCIDR="8.8.8.0/24"),
                     lambda c: c["ingress"].update(networkCIDR="10.50.0.1/24"),
                     lambda c: c["ingress"].update(replicas=4), lambda c: c["ingress"].update(nodes=[]),
                     lambda c: c["dns"].update(names=["x.example } { errors"]),
                     lambda c: c["dns"].update(names=[{}]), lambda c: c["dns"].update(names=["*.example.com"]),
                     lambda c: c["tls"].update(namespace="cert-manager"), lambda c: c["tls"].update(privateKey="secret")]
        for mutate in mutations:
            cfg = config()
            mutate(cfg)
            with self.subTest(cfg=cfg), self.assertRaises(ValueError):
                access.validate(cfg)

    def test_duplicate_json_keys_are_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "duplicate.json"
            path.write_text('{"context":"first","context":"second"}')
            with self.assertRaisesRegex(ValueError, "duplicate"):
                access.read_config(path)


class PreflightTests(unittest.TestCase):
    def test_clean_target_is_read_only(self):
        client = Client()
        access.preflight(client, config(), "fingerprint")
        self.assertEqual(client.writes, [])

    def test_wrong_target_insecure_tls_or_existing_installation_refused(self):
        for mutate in (lambda c: c.context.update({"current-context": "customer"}),
                       lambda c: c.context["clusters"][0]["cluster"].update({"insecure-skip-tls-verify": True}),
                       lambda c: c.releases.append({"name": "traefik", "namespace": "traefik", "chart": "traefik-43.1.0"}),
                       lambda c: c.objects.update({("configmap", access.MARKER, "-n", "kube-system"): access.marker(config(), "another-ca")}),
                       lambda c: c.objects[("services", "-A")]["items"].append({"metadata": {"name": "other", "namespace": "other"}, "spec": {"externalIPs": ["10.50.0.76"]}})):
            client = Client()
            mutate(client)
            with self.subTest(mutate=mutate), self.assertRaises(ValueError):
                access.preflight(client, config(), "fingerprint")
            self.assertEqual(client.writes, [])

    def test_existing_unrelated_tls_secret_not_adopted_after_partial_run(self):
        client = Client()
        client.objects[("configmap", access.MARKER, "-n", "kube-system")] = access.marker(config(), "fingerprint")
        client.objects[("secret", "flow-like-tls", "-n", "flow-like")] = {"data": {"tls.crt": "unrelated"}}
        with self.assertRaisesRegex(ValueError, "unrelated leaf"):
            access.preflight(client, config(), "fingerprint")

    def test_controller_support_window_checked_before_mutation(self):
        client = Client()
        for version in ("v1.32.4", "v1.37.0", "v1.35.0-alpha.1"):
            client.version = version
            with self.subTest(version=version), self.assertRaisesRegex(ValueError, "1.34 through 1.36"):
                access.preflight(client, config(), "fingerprint")
        self.assertEqual(client.writes, [])

    def test_ip_pool_overlap_checks_ranges_and_networks(self):
        import ipaddress
        address = ipaddress.ip_address("10.50.0.76")
        self.assertTrue(access.contains_address("10.50.0.75-10.50.0.79", address))
        self.assertTrue(access.contains_address("10.50.0.0/24", address))
        self.assertFalse(access.contains_address("10.50.0.77/32", address))


class DNSTests(unittest.TestCase):
    def test_existing_dns_keys_are_not_included_in_owned_patch(self):
        client = Client()
        client.objects[("configmap", "coredns-custom", "-n", "kube-system")] = {"data": {"customer.server": "customer.example:53 { forward . 10.1.1.1 }"}}
        access.configure_dns(client, config())
        args, manifest = client.writes[0]
        self.assertIn("--server-side", args)
        self.assertNotIn("--force-conflicts", args)
        self.assertEqual(set(manifest["data"]), {access.DNS_KEY})
        self.assertTrue(manifest["data"][access.DNS_KEY].startswith("app.flow-like.home.arpa:53"))
        self.assertNotIn(".:53", manifest["data"][access.DNS_KEY])
        self.assertEqual(len(client.writes), 3)

    def test_unchanged_owned_dns_does_not_restart_coredns(self):
        client = Client()
        client.objects[("configmap", "coredns-custom", "-n", "kube-system")] = {
            "metadata": {"annotations": {access.DNS_OWNER: access.identifier(config())}}, "data": {access.DNS_KEY: access.dns_server(config())}}
        access.configure_dns(client, config())
        self.assertEqual(client.writes, [])

    def test_foreign_key_or_missing_mount_refused(self):
        for custom in ({"data": {access.DNS_KEY: "foreign"}}, {"data": {"customer.server": "app.flow-like.home.arpa:53 {}"}}):
            client = Client()
            client.objects[("configmap", "coredns-custom", "-n", "kube-system")] = custom
            with self.assertRaises(ValueError):
                access.preflight(client, config(), "fingerprint")
        client = Client()
        client.objects[("deployment", "coredns", "-n", "kube-system")] = {}
        with self.assertRaisesRegex(ValueError, "does not mount"):
            access.preflight(client, config(), "fingerprint")


class CertificateTests(unittest.TestCase):
    def test_real_ca_private_permissions_and_no_replacement(self):
        with tempfile.TemporaryDirectory() as temporary:
            ca = Path(temporary) / "ca"
            with patch("sys.stdout", new_callable=io.StringIO):
                access.init_ca(ca)
            cert, key, fingerprint = access.load_ca(ca)
            self.assertIn(b"BEGIN CERTIFICATE", cert)
            self.assertIn(b"PRIVATE KEY", key)
            self.assertEqual(len(fingerprint), 64)
            self.assertEqual(ca.stat().st_mode & 0o777, 0o700)
            self.assertEqual((ca / "ca.key").stat().st_mode & 0o777, 0o600)
            with self.assertRaisesRegex(ValueError, "never replaced"):
                access.init_ca(ca)
            (ca / "ca.key").chmod(0o644)
            with self.assertRaisesRegex(ValueError, "private files"):
                access.load_ca(ca)

    def test_real_leaf_matches_all_names_and_rejects_wrong_host_and_key(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            key, cert = directory / "leaf.key", directory / "leaf.crt"
            subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=app.flow-like.home.arpa",
                            "-addext", "basicConstraints=CA:FALSE", "-addext", "subjectAltName=DNS:app.flow-like.home.arpa,DNS:api.flow-like.home.arpa",
                            "-keyout", str(key), "-out", str(cert)], check=True, capture_output=True)
            secret = {"type": "kubernetes.io/tls", "data": {"tls.crt": base64.b64encode(cert.read_bytes()).decode(), "tls.key": base64.b64encode(key.read_bytes()).decode()}}
            access.validate_leaf(secret, config())
            bad = config()
            bad["dns"]["names"] = ["wrong.flow-like.home.arpa"]
            with self.assertRaises(ValueError):
                access.validate_leaf(secret, bad)
            secret["data"]["tls.key"] = base64.b64encode(b"not a key").decode()
            with self.assertRaises(ValueError):
                access.validate_leaf(secret, config())


if __name__ == "__main__":
    unittest.main()
