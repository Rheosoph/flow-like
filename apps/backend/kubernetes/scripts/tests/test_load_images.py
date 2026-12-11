"""Offline image imports must check every destination before mutation."""

import importlib.util
import io
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from contextlib import redirect_stdout

sys.path.insert(0, str(Path(__file__).parents[1]))
SPEC = importlib.util.spec_from_file_location("load_images", Path(__file__).parents[1] / "load-images.py")
images = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(images)


class ImageImportTest(unittest.TestCase):
    def test_only_selected_inventory_workers_can_receive_images(self):
        site = {"nodes": [{"name": "worker", "roles": ["control-plane", "worker"]},
                          {"name": "backup", "roles": ["backup"]}]}
        self.assertEqual([n["name"] for n in images.selected_nodes(site, [])], ["worker"])
        for selected in (["backup"], ["unknown"]):
            with self.assertRaises(ValueError):
                images.selected_nodes(site, selected)

    def test_bad_second_host_stops_before_any_import(self):
        class FakeClient:
            def __init__(self, args, site, node):
                self.node = node
            def preflight(self):
                if self.node["name"] == "wrong":
                    raise ValueError("Wrong host identity")
                return set()
            def load(self, artifact):
                raise AssertionError("No import is allowed before every preflight passes")
        args = SimpleNamespace(identity=Path(__file__), known_hosts=Path(__file__), values_output=None)
        with patch.object(images, "NodeClient", FakeClient), self.assertRaisesRegex(ValueError, "Wrong host"):
            images.apply(args, {}, [{"name": "correct"}, {"name": "wrong"}], [])

    def test_present_reference_is_still_checked_through_the_kubernetes_runtime(self):
        artifact = {"repository": "lab.example/api", "digest": "sha256:" + "a" * 64}
        reference = artifact["repository"] + "@" + artifact["digest"]
        checked = []
        class FakeClient:
            def __init__(self, args, site, node):
                self.node = node
            def preflight(self):
                return {reference}
            def load(self, artifact):
                raise AssertionError("Already-present immutable image must not be reimported")
            def verify(self, artifact, *, pin=False):
                if pin:
                    raise AssertionError("Pinning must remain opt-in")
                checked.append(artifact)
        args = SimpleNamespace(identity=Path(__file__), known_hosts=Path(__file__), values_output=None)
        with patch.object(images, "NodeClient", FakeClient):
            images.apply(args, {}, [{"name": "worker"}], [artifact])
        self.assertEqual(checked, [artifact])

    def test_cri_digest_must_match_the_manifest_not_the_image_config_id(self):
        client = object.__new__(images.NodeClient)
        client.node = {"name": "worker"}
        artifact = {"repository": "lab.example/api", "digest": "sha256:" + "a" * 64}
        with patch.object(client, "run", return_value=json.dumps({"status": {"id": artifact["digest"], "repoDigests": []}})):
            with self.assertRaisesRegex(ValueError, "did not confirm"):
                client.verify(artifact)

    def test_import_pinning_is_atomic_and_optional(self):
        client = object.__new__(images.NodeClient)
        with tempfile.TemporaryDirectory() as temporary:
            archive = Path(temporary) / "api.oci.tar"
            archive.write_bytes(b"verified archive fixture")
            artifact = {"repository": "lab.example/api", "archive": str(archive)}
            for pin in (False, True):
                with self.subTest(pin=pin), patch.object(client, "run") as run:
                    client.load(artifact, pin=pin)
                    command = run.call_args.args
                    self.assertEqual(command[-1], "-")
                    self.assertEqual("--label" in command, pin)
                    if pin:
                        self.assertEqual(command[command.index("--label") + 1], images.PIN_LABEL)
                    self.assertEqual(run.call_count, 1)

    def test_only_exact_digest_and_same_target_tag_are_pinned(self):
        artifact = {"repository": "lab.example/api", "digest": "sha256:" + "a" * 64, "tag": "reviewed"}
        reference = artifact["repository"] + "@" + artifact["digest"]
        tag = artifact["repository"] + ":" + artifact["tag"]
        for tag_target in (artifact["digest"], "sha256:" + "b" * 64, None):
            with self.subTest(tag_target=tag_target):
                client = object.__new__(images.NodeClient)
                client.node = {"name": "worker"}
                labeled = []
                def run(*command):
                    self.assertEqual(command[:7], ("sudo", "-n", "k3s", "ctr", "--namespace", "k8s.io", "images"))
                    if command[7] == "ls":
                        self.assertTrue(command[8].startswith("name=="))
                        selected = command[8][6:]
                        self.assertIn(selected, (reference, tag))
                        target = artifact["digest"] if selected == reference else tag_target
                        return "REF TYPE DIGEST SIZE PLATFORMS LABELS\n" + (
                            f"{selected} application/vnd.oci.image.manifest.v1+json {target} 1MiB linux/amd64 other=preserved\n" if target else "")
                    self.assertEqual(command[7], "label")
                    self.assertEqual(command[9:], (images.PIN_LABEL,))
                    labeled.append(command[8])
                    return ""
                with patch.object(client, "run", side_effect=run):
                    client.pin(artifact)
                self.assertEqual(labeled, [reference, tag] if tag_target == artifact["digest"] else [reference])

    def test_changed_immutable_target_stops_before_labeling(self):
        client = object.__new__(images.NodeClient)
        client.node = {"name": "worker"}
        artifact = {"repository": "lab.example/api", "digest": "sha256:" + "a" * 64, "tag": "reviewed"}
        with patch.object(client, "image_target", return_value="sha256:" + "b" * 64), patch.object(client, "run") as run:
            with self.assertRaisesRegex(ValueError, "target changed"):
                client.pin(artifact)
            run.assert_not_called()

    def test_requested_pin_must_be_confirmed_by_cri(self):
        client = object.__new__(images.NodeClient)
        client.node = {"name": "worker"}
        artifact = {"repository": "lab.example/api", "digest": "sha256:" + "a" * 64}
        reference = artifact["repository"] + "@" + artifact["digest"]
        for pinned in (False, None, "true", True):
            with self.subTest(pinned=pinned), patch.object(client, "run", return_value=json.dumps({"status": {"repoDigests": [reference], "pinned": pinned}})):
                client.verify(artifact)
                if pinned is True:
                    client.verify(artifact, pin=True)
                else:
                    with self.assertRaisesRegex(ValueError, "did not confirm the image is pinned"):
                        client.verify(artifact, pin=True)

    def test_existing_image_is_pinned_before_cri_confirmation_without_reimport(self):
        artifact = {"repository": "lab.example/api", "digest": "sha256:" + "a" * 64, "tag": "reviewed"}
        reference = artifact["repository"] + "@" + artifact["digest"]
        events = []
        class FakeClient:
            def __init__(self, args, site, node):
                self.node = node
            def preflight(self):
                events.append("preflight-" + self.node["name"])
                return {reference}
            def load(self, artifact, *, pin=False):
                raise AssertionError("Existing selected image must not be reimported")
            def pin(self, artifact):
                events.append("pin-" + self.node["name"])
            def verify(self, artifact, *, pin=False):
                if not pin:
                    raise AssertionError("CRI must confirm the requested pin")
                events.append("verify-" + self.node["name"])
        args = SimpleNamespace(identity=Path(__file__), known_hosts=Path(__file__), values_output=None, pin=True)
        with patch.object(images, "NodeClient", FakeClient), redirect_stdout(io.StringIO()):
            images.apply(args, {}, [{"name": "one"}, {"name": "two"}], [artifact])
        self.assertEqual(events, ["preflight-one", "preflight-two", "pin-one", "verify-one", "pin-two", "verify-two"])

    def test_dry_run_reports_pin_choice_without_contacting_nodes(self):
        site = {"nodes": [{"name": "worker", "ipv4": "192.0.2.1", "roles": ["worker"]}]}
        artifact = {"component": "api", "repository": "lab.example/api", "digest": "sha256:" + "a" * 64, "bytes": 123}
        for pin in (False, True):
            output = io.StringIO()
            with self.subTest(pin=pin), patch.object(images.nixos, "read_config", return_value=site), patch.object(images.nixos, "validate", return_value=site), patch.object(images, "load_records", return_value=[artifact]), patch.object(images, "NodeClient") as client, redirect_stdout(output):
                images.main(["--config", "site.json", "--artifacts", "artifacts.json"] + (["--pin"] if pin else []))
                client.assert_not_called()
            plan, _ = json.JSONDecoder().raw_decode(output.getvalue())
            self.assertIs(plan["pin"], pin)
            self.assertIs(plan["apply"], False)


if __name__ == "__main__":
    unittest.main()
