"""Check offline connector preparation and preservation of existing deployment settings."""

import copy
import importlib.util
import json
from pathlib import Path
import stat
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("configure_microsoft", Path(__file__).parents[1] / "configure-microsoft.py")
connector = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(connector)
TENANT = "11111111-1111-4111-8111-111111111111"
CLIENT = "22222222-2222-4222-8222-222222222222"


def values():
    return {
        "api": {"image": {"digest": "sha256:accepted-api"},
                "runtimeConfig": {"existingSecret": "current-hub"},
                "env": [{"name": "AZURE_KEY", "valueFrom": {"secretKeyRef": {"name": "azure", "key": "key"}}}]},
        "executionManager": {"image": {"digest": "sha256:accepted-manager"},
                             "sandbox": {"image": "executor@sha256:accepted"},
                             "allowedHttpsHosts": ["models.example.com"]},
        "web": {"image": {"digest": "sha256:accepted-web"}},
    }


class MicrosoftConfigurationTests(unittest.TestCase):
    def test_merge_preserves_all_other_hub_fields_and_is_idempotent(self):
        original = {"name": "Company", "features": {"device_hosting": False},
                    "oauth_providers": {"other": {"client_id": "untouched"}}}
        before = copy.deepcopy(original)
        provider = connector.provider(TENANT, CLIENT)
        merged = connector.merge_hub(original, provider)
        self.assertEqual(original, before)
        self.assertEqual(merged["oauth_providers"].pop("microsoft"), provider)
        self.assertEqual(merged, before)
        configured = connector.merge_hub(original, provider)
        self.assertEqual(connector.merge_hub(configured, provider), configured)

    def test_provider_has_base_scopes_and_server_only_secret_reference(self):
        configured = connector.provider(TENANT, CLIENT, ["Contacts.Read", "User.Read"])
        self.assertEqual(configured["scopes"], ["User.Read", "offline_access", "Contacts.Read"])
        self.assertNotIn("client_secret", configured)
        self.assertEqual(configured["client_secret_env"], connector.SECRET_ENV)
        self.assertTrue(configured["pkce_required"] and configured["requires_secret_proxy"])
        self.assertIn(TENANT, configured["token_url"])

    def test_refuses_conflicting_provider_and_login_registration(self):
        provider = connector.provider(TENANT, CLIENT)
        for hub in ({"oauth_providers": {"microsoft": {"client_id": "another"}}},
                    {"authentication": {"openid": {"client_id": CLIENT}}},
                    {"authentication": {"openid": {"audience": CLIENT}}}):
            with self.subTest(hub=hub), self.assertRaises(ValueError):
                connector.merge_hub(hub, provider)

    def test_only_approved_values_change_and_image_pins_remain(self):
        original = values()
        before = copy.deepcopy(original)
        changed = connector.merge_values(original, "microsoft-secret", "next-hub")
        self.assertEqual(original, before)
        expected = copy.deepcopy(original)
        expected["api"]["runtimeConfig"]["existingSecret"] = "next-hub"
        expected["api"]["env"].append({"name": connector.SECRET_ENV,
            "valueFrom": {"secretKeyRef": {"name": "microsoft-secret", "key": connector.SECRET_ENV}}})
        expected["executionManager"]["allowedHttpsHosts"].append("graph.microsoft.com")
        self.assertEqual(changed, expected)
        self.assertEqual(connector.merge_values(changed, "microsoft-secret", "next-hub"), changed)
        self.assertEqual(json.dumps(changed).count('"microsoft-secret"'), 1)

    def test_runtime_volume_default_key_and_env_alternative(self):
        self.assertEqual(connector.runtime_reference(values())["key"], "flow-like.config.json")
        initial = values()
        initial["api"]["runtimeConfig"] = {"secretKeyRef": {"name": "old", "key": "custom"}}
        result = connector.merge_values(initial, "microsoft-secret", "next-hub")
        self.assertEqual(result["api"]["runtimeConfig"], {"secretKeyRef": {"name": "next-hub", "key": "custom"}})

    def test_rejects_ambiguous_runtime_and_secret_environment(self):
        first = values()
        first["api"]["runtimeConfig"]["existingConfigMap"] = "other"
        second = values()
        second["api"]["env"].append({"name": connector.SECRET_ENV, "value": "do-not-copy"})
        third = values()
        third["api"]["env"] *= 2
        for initial in (first, second, third):
            with self.subTest(initial=initial), self.assertRaises(ValueError):
                connector.merge_values(initial, "microsoft-secret", "next-hub")

    def test_rejects_other_audiences_and_malformed_public_identifiers(self):
        for tenant, client, scopes in (("common", CLIENT, []), (TENANT, CLIENT, ["https://api.powerplatform.com/.default"]),
                                       (TENANT, CLIENT, ["Mail.Read Mail.Send"]), (TENANT, "invalid", [])):
            with self.subTest(scopes=scopes), self.assertRaises(ValueError):
                connector.provider(tenant, client, scopes)
        for name in ("", "../secret", "Microsoft", "name/secret"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                connector.merge_values(values(), name, "next-hub")

    def test_cli_writes_private_files_and_refuses_overwrite(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory).resolve()
            hub = directory / "current.json"
            settings = directory / "values.json"
            hub.write_text('{"name":"Company"}')
            settings.write_text(json.dumps(values()))
            output = directory / "prepared"
            args = ["--hub", str(hub), "--values", str(settings), "--tenant-id", TENANT,
                    "--client-id", CLIENT, "--secret-name", "microsoft-secret", "--runtime-secret-name", "next-hub",
                    "--output-dir", str(output)]
            connector.main(args)
            self.assertEqual(stat.S_IMODE(output.stat().st_mode), 0o700)
            for name in ("hub.json", "values-site.json"):
                self.assertEqual(stat.S_IMODE((output / name).stat().st_mode), 0o600)
            before = (output / "hub.json").read_bytes()
            with self.assertRaises(FileExistsError):
                connector.main(args)
            self.assertEqual((output / "hub.json").read_bytes(), before)


if __name__ == "__main__":
    unittest.main()
