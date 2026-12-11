"""Site generation must bind identity, TLS and database inputs without rotating secrets."""

import copy
import importlib.util
import json
import os
from pathlib import Path
import stat
import sys
import tempfile
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).parents[1]))
SPEC = importlib.util.spec_from_file_location("prepare_application", Path(__file__).parents[1] / "prepare-application.py")
app = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(app)


def inputs():
    identity = {"provider": "entra", "tenantId": "11111111-1111-4111-8111-111111111111",
                "apiClientId": "22222222-2222-4222-8222-222222222222", "webClientId": "33333333-3333-4333-8333-333333333333",
                "scope": "access_as_user", "webOrigin": "https://app.example.test", "apiOrigin": "https://api.example.test",
                "objectOrigin": "https://s3.example.test", "signalingOrigin": "https://signaling.example.test"}
    access = json.loads((app.ROOT / "access.example.json").read_text())
    access["dns"]["names"] = [identity[key].removeprefix("https://") for key in identity if key.endswith("Origin")]
    db = app.database.validate({"schemaVersion": 1, "namespace": "flow-like", "cluster": "flow-like-db",
                                "instances": 1, "storageClass": "longhorn-r3", "storageSizeGiB": 10})
    return identity, access, db


class ApplicationPreparationTest(unittest.TestCase):
    def test_entra_uses_the_api_audience_and_delegated_scope(self):
        identity, access, db = inputs()
        hub, values = app.settings(identity, access, db, "Example", [], False)
        oidc = hub["authentication"]["openid"]
        self.assertEqual(oidc["audience"], identity["apiClientId"])
        self.assertEqual(oidc["client_id"], identity["webClientId"])
        self.assertEqual(oidc["user_info_source"], "access_token_claims")
        self.assertIsNone(oidc["user_info_url"])
        self.assertEqual(oidc["required_access_token_scopes"], ["access_as_user"])
        self.assertIn("api://" + identity["apiClientId"] + "/access_as_user", oidc["scope"])
        self.assertFalse(hub["features"]["unauthorized_read"])
        self.assertEqual(values["executionManager"]["allowedHttpsHosts"], [])
        self.assertEqual(values["toolExecutor"], {"enabled": True})
        self.assertEqual(values["signaling"]["allowedOrigins"], [identity["webOrigin"]])
        self.assertNotIn("allowPrivateNetworks", values["query"])

    def test_invalid_identity_and_cross_site_tls_are_rejected(self):
        identity, access, db = inputs()
        for key, value in (("webClientId", identity["apiClientId"]), ("tenantId", "common"),
                           ("apiOrigin", "https://api.example.test/path"), ("scope", "openid profile"),
                           ("objectOrigin", "http://s3.example.test")):
            with self.subTest(key=key), self.assertRaises(ValueError):
                app.settings({**identity, key: value}, access, db, "Example", [], False)
        access["dns"]["names"].remove("s3.example.test")
        with self.assertRaisesRegex(ValueError, "all four"):
            app.settings(identity, access, db, "Example", [], False)

    def test_egress_does_not_open_the_private_network_or_sandbox_database(self):
        identity, access, db = inputs()
        _, values = app.settings(identity, access, db, "Example", ["api.example.org"], True)
        gateway = values["networkPolicy"]["executionGatewayExtraEgress"]
        self.assertNotIn("5432", json.dumps(gateway))
        self.assertEqual(gateway[0]["to"], [{"ipBlock": {"cidr": "10.50.0.76/32"}}])
        self.assertEqual(gateway[1]["to"][0]["namespaceSelector"]["matchLabels"], {"kubernetes.io/metadata.name": "traefik"})
        for host in ("*.example.org", "10.50.0.1", "https://api.example.org", "API.example.org"):
            with self.subTest(host=host), self.assertRaises(ValueError):
                app.settings(identity, access, db, "Example", [host], False)

    def test_real_generation_reuses_secrets_and_refuses_site_or_password_changes(self):
        identity, access, db = inputs()
        hub, values = app.settings(identity, access, db, "Example", [], False)
        previous = os.umask(0o077)
        try:
            with tempfile.TemporaryDirectory() as root:
                root = Path(root)
                ca = root / "ca.pem"
                ca.write_text("-----BEGIN CERTIFICATE-----\ntest\n-----END CERTIFICATE-----\n")
                env = app.database.connection_environment(db, {role: str(i + 1) * 64 for i, role in enumerate(app.database.ROLES)}, ca)
                envpath = root / "environment.json"
                envpath.write_text(json.dumps(env))
                args = SimpleNamespace(database_environment=envpath, output_dir=root / "application")
                app.initialize(args, identity, access, db, hub, values)
                secrets = args.output_dir / "secrets.yaml"
                before = secrets.read_bytes()
                self.assertEqual(stat.S_IMODE(secrets.stat().st_mode), 0o600)
                app.initialize(args, identity, access, db, hub, values)
                self.assertEqual(before, secrets.read_bytes())
                public_file = args.output_dir / "hub.json"
                saved = public_file.read_bytes()
                public_file.write_text('{"authentication": null}')
                with self.assertRaisesRegex(ValueError, "files changed"):
                    app.initialize(args, identity, access, db, hub, values)
                self.assertEqual(public_file.read_text(), '{"authentication": null}')
                public_file.write_bytes(saved)
                modified = copy.deepcopy(values)
                modified["query"]["enabled"] = True
                with self.assertRaisesRegex(ValueError, "inputs changed"):
                    app.initialize(args, identity, access, db, hub, modified)
                env["API_DATABASE_URL"] = env["API_DATABASE_URL"].replace("2" * 64, "a" * 64)
                envpath.write_text(json.dumps(env))
                with self.assertRaisesRegex(ValueError, "credentials changed"):
                    app.initialize(args, identity, access, db, hub, values)
                self.assertEqual(before, secrets.read_bytes())
        finally:
            os.umask(previous)


if __name__ == "__main__":
    unittest.main()
