"""Exercise proof identity checks and guarded cleanup without a Kubernetes cluster."""

import copy
import importlib.util
import io
import json
from pathlib import Path
import stat
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("verify_foundation", Path(__file__).resolve().parents[1] / "verify-foundation.py")
proof = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(proof)


class FakeClient:
    def __init__(self):
        self.objects = {}
        self.calls = []
        self.pod_index = 0
        self.marker = ""
        self.fail_create = None
        self.node = {"metadata": {"name": "first-node", "uid": "node-original"}, "status": {"nodeInfo": {"bootID": "boot-original"}}}

    def new_pod(self, deployment):
        self.pod_index += 1
        labels = deployment["metadata"]["labels"]
        self.pod = {"metadata": {"name": f"check-{self.pod_index}", "uid": f"pod-{self.pod_index}", "labels": labels,
                                 "ownerReferences": [{"uid": "replicaset-original", "controller": True}]},
                    "spec": {**copy.deepcopy(deployment["spec"]["template"]["spec"]), "nodeName": "first-node"},
                    "status": {"conditions": [{"type": "Ready", "status": "True"}]}}

    def get(self, kind, name=None, *flags, optional=False):
        if kind == "runtimeclass":
            return {"handler": "runsc"}
        if kind == "storageclass":
            return {"provisioner": "driver.longhorn.io", "reclaimPolicy": "Retain"}
        if kind == "node":
            return copy.deepcopy(self.node)
        if kind == "replicasets":
            return {"items": [{"metadata": {"uid": "replicaset-original", "ownerReferences": [{"uid": "uid-Deployment", "controller": True}]}}]}
        if kind == "pods":
            return {"items": [copy.deepcopy(self.pod)]}
        result = self.objects.get((kind, name))
        if result is None and not optional:
            raise ValueError(f"missing {kind}")
        return copy.deepcopy(result)

    def kubectl(self, *command, input_value=None):
        self.calls.append((command, input_value))
        if command[:2] == ("config", "view"):
            return json.dumps({"current-context": "lab", "clusters": [{"cluster": {"server": "https://10.50.0.71:6443"}}]})
        if command[0] == "create":
            obj = json.loads(input_value)
            kind = {"Namespace": "namespace", "Deployment": "deployment", "PersistentVolumeClaim": "pvc"}[obj["kind"]]
            obj["metadata"]["uid"] = "uid-" + obj["kind"]
            self.objects[kind, obj["metadata"]["name"]] = obj
            if kind == "deployment":
                self.new_pod(obj)
            if kind == "pvc":
                obj["spec"]["volumeName"] = "pv-original"
                self.objects["pv", "pv-original"] = {"metadata": {"uid": "pv-original-uid"}, "spec": {
                    "claimRef": {"uid": obj["metadata"]["uid"], "namespace": obj["metadata"]["namespace"], "name": proof.NAME},
                    "persistentVolumeReclaimPolicy": "Retain", "csi": {"driver": "driver.longhorn.io", "volumeHandle": "volume-original"}}}
                self.objects["volumes.longhorn.io", "volume-original"] = {"metadata": {"uid": "volume-original-uid"}, "status": {"state": "detached", "robustness": "healthy"}}
            if obj["kind"] == self.fail_create:
                raise ValueError("simulated lost create response")
            return json.dumps(obj)
        if command[0] == "exec":
            if command[-2:] == ("cat", "/data/marker"):
                return self.marker
            self.marker = command[-1]
            return ""
        if command[:2] == ("delete", "--raw"):
            resource, name = command[2].rsplit("/", 2)[-2:]
            if resource == "pods":
                if json.loads(input_value)["preconditions"]["uid"] != self.pod["metadata"]["uid"]:
                    raise ValueError("pod UID conflict")
                self.new_pod(self.objects["deployment", proof.NAME])
            else:
                kind = {"deployments": "deployment", "persistentvolumeclaims": "pvc", "persistentvolumes": "pv", "volumes": "volumes.longhorn.io", "namespaces": "namespace"}[resource]
                obj = self.objects[kind, name]
                if json.loads(input_value)["preconditions"]["uid"] != obj["metadata"]["uid"]:
                    raise ValueError("UID conflict")
                del self.objects[kind, name]
            return "{}"
        return ""


class FoundationProofTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.state = Path(self.directory.name) / "proof.json"
        self.client = FakeClient()
        self.stdout = patch("sys.stdout", new_callable=io.StringIO)
        self.stdout.start()

    def tearDown(self):
        self.stdout.stop()
        self.directory.cleanup()

    def args(self, command="prepare", *extra):
        return proof.arguments(["--kubeconfig", "/tmp/no-kubeconfig", "--context", "lab", "--server", "https://10.50.0.71:6443", "--state", str(self.state), command, *extra])

    def prepare(self):
        args = self.args()
        proof.prepare(self.client, args)
        return proof.load(args)

    def test_prepare_proves_new_pod_and_writes_private_state(self):
        state = self.prepare()
        self.assertEqual(state["phase"], "prepared")
        self.assertNotEqual(state["firstPodUID"], state["podUID"])
        self.assertEqual(state["pvcUID"], "uid-PersistentVolumeClaim")
        self.assertEqual(state["pvUID"], "pv-original-uid")
        self.assertEqual(state["volumeUID"], "volume-original-uid")
        self.assertEqual(stat.S_IMODE(self.state.stat().st_mode), 0o600)
        self.assertEqual(self.client.marker, state["marker"])

    def test_existing_state_is_not_overwritten_or_cluster_touched(self):
        self.state.write_text("existing evidence")
        with self.assertRaisesRegex(ValueError, "already exists"):
            proof.prepare(self.client, self.args())
        self.assertEqual(self.client.calls, [])
        self.assertEqual(self.state.read_text(), "existing evidence")

    def test_reboot_proof_requires_original_nodes_boot_id_to_change(self):
        self.prepare()
        args = self.args("verify", "--after-reboot")
        with self.assertRaisesRegex(ValueError, "has not changed"):
            proof.verify(self.client, args, proof.load(args))
        self.client.node["status"]["nodeInfo"]["bootID"] = "boot-after-reboot"
        proof.verify(self.client, args, proof.load(args))
        self.assertEqual(proof.load(args)["phase"], "verified-after-reboot")
        self.client.node["metadata"]["uid"] = "replacement-node"
        with self.assertRaisesRegex(ValueError, "node was replaced"):
            proof.verify(self.client, args, proof.load(args))

    def test_marker_verification_never_rewrites_the_marker(self):
        self.prepare()
        self.client.marker = "corrupt"
        before = len(self.client.calls)
        args = self.args("verify")
        with self.assertRaisesRegex(ValueError, "not recovered"):
            proof.verify(self.client, args, proof.load(args))
        execs = [command for command, _ in self.client.calls[before:] if command[0] == "exec"]
        self.assertEqual(len(execs), 1)
        self.assertEqual(execs[0][-2:], ("cat", "/data/marker"))

    def test_rebound_pvc_or_replaced_volume_prevents_cleanup(self):
        for resource, identity in (("pvc", "uid-replacement"), ("pv", "pv-replacement"), ("volumes.longhorn.io", "volume-replacement")):
            with self.subTest(resource=resource):
                self.client = FakeClient()
                self.state.unlink(missing_ok=True)
                self.prepare()
                name = proof.NAME if resource == "pvc" else "pv-original" if resource == "pv" else "volume-original"
                self.client.objects[resource, name]["metadata"]["uid"] = identity
                before = len(self.client.calls)
                args = self.args("cleanup")
                with self.assertRaises(ValueError):
                    proof.cleanup(self.client, args, proof.load(args))
                self.assertFalse(any(command[0] == "delete" for command, _ in self.client.calls[before:]))

    def test_cleanup_deletes_in_order_with_server_uid_preconditions(self):
        self.prepare()
        before = len(self.client.calls)
        args = self.args("cleanup")
        proof.cleanup(self.client, args, proof.load(args))
        deleted = [(command[2].rsplit("/", 2)[-2], json.loads(body)["preconditions"]["uid"]) for command, body in self.client.calls[before:] if command[0] == "delete"]
        self.assertEqual([resource for resource, _ in deleted], ["deployments", "persistentvolumeclaims", "volumes", "persistentvolumes", "namespaces"])
        self.assertTrue(all(uid for _, uid in deleted))
        self.assertEqual(self.client.objects, {})
        self.assertEqual(proof.load(args)["phase"], "cleaned")
        proof.cleanup(self.client, args, proof.load(args))

    def test_failed_creation_leaves_recoverable_state_and_owned_resources(self):
        self.client.fail_create = "PersistentVolumeClaim"
        with self.assertRaisesRegex(ValueError, "lost create response"):
            proof.prepare(self.client, self.args())
        state = proof.load(self.args())
        self.assertEqual(state["namespaceUID"], "uid-Namespace")
        self.assertNotIn("pvcUID", state)
        self.assertTrue(self.client.objects)
        args = self.args("cleanup")
        proof.cleanup(self.client, args, state)
        self.assertEqual(self.client.objects, {})

    def test_foreign_namespace_and_stale_target_are_rejected(self):
        state = self.prepare()
        self.client.objects["namespace", state["namespace"]]["metadata"]["labels"][proof.LABEL] = "other"
        with self.assertRaisesRegex(ValueError, "ownership"):
            proof.cleanup(self.client, self.args("cleanup"), state)
        args = self.args("verify")
        args.context = "another-context"
        with self.assertRaisesRegex(ValueError, "selected server and context"):
            proof.load(args)

    def test_altered_runtime_or_volume_binding_fails_verification(self):
        self.prepare()
        args = self.args("verify")
        self.client.pod["spec"]["runtimeClassName"] = "runc"
        with self.assertRaisesRegex(ValueError, "not the runsc pod"):
            proof.verify(self.client, args, proof.load(args))
        self.client.pod["spec"]["runtimeClassName"] = "runsc"
        self.client.pod["spec"]["volumes"][0]["persistentVolumeClaim"]["claimName"] = "another-pvc"
        with self.assertRaisesRegex(ValueError, "original proof PVC"):
            proof.verify(self.client, args, proof.load(args))

    def test_state_in_flake_or_world_readable_state_is_rejected(self):
        flake_state = Path(__file__).resolve().parents[2] / "nix" / "proof.json"
        with self.assertRaisesRegex(ValueError, "outside the Nix flake"):
            proof.arguments(["--kubeconfig", "/tmp/config", "--context", "lab", "--server", "https://10.50.0.71:6443", "--state", str(flake_state), "prepare"])
        self.prepare()
        self.state.chmod(0o644)
        with self.assertRaisesRegex(ValueError, "0600"):
            proof.load(self.args("verify"))

    def test_completed_state_cannot_silently_adopt_missing_identities(self):
        state = self.prepare()
        state.pop("volumeUID")
        proof.save(self.state, state)
        with self.assertRaisesRegex(ValueError, "immutable resource identities"):
            proof.load(self.args("cleanup"))

    def test_readable_marker_does_not_hide_unhealthy_volume(self):
        self.prepare()
        self.client.objects["volumes.longhorn.io", "volume-original"]["status"]["robustness"] = "degraded"
        args = self.args("verify")
        with self.assertRaisesRegex(ValueError, "not healthy"):
            proof.verify(self.client, args, proof.load(args))


if __name__ == "__main__":
    unittest.main()
