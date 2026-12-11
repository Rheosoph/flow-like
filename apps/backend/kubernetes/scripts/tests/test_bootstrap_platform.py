"""Check cluster targeting, mutation order and NixOS storage admission without a cluster."""

import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().parents[1] / "bootstrap-platform.py"
SPEC = importlib.util.spec_from_file_location("bootstrap_platform", SCRIPT)
platform = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(platform)


def args(*extra):
    return platform.arguments(["--kubeconfig", "/tmp/flow-like-test-kubeconfig", "--context", "lab",
                               "--server", "https://10.50.0.71:6443", *extra])


def context():
    return {"current-context": "lab", "clusters": [{"cluster": {"server": "https://10.50.0.71:6443"}}]}


def node(cidr="172.20.0.0/24"):
    return {"metadata": {"labels": {"node.longhorn.io/create-default-disk": "true", "flow-like.io/execution": "true"}},
            "spec": {"podCIDR": cidr},
            "status": {"nodeInfo": {"osImage": "NixOS 26.05", "kubeletVersion": "v1.35.10+k3s1"}}}


class FakeClient:
    def __init__(self):
        self.calls = []
        self.config = context()
        self.runtime = {"handler": "runsc", "scheduling": {"nodeSelector": {"flow-like.io/execution": "true"}}}
        self.mutate = True
        self.helm_version = "v4.0.4"

    def kubectl(self, *command, input_value=None):
        self.calls.append(("kubectl", command))
        if command[:2] == ("config", "view"):
            return json.dumps(self.config)
        if command[:2] == ("create", "--dry-run=server"):
            pod = json.loads(input_value)
            if self.mutate:
                for field in ("containers", "initContainers"):
                    for container in pod["spec"][field]:
                        container["env"] = [{"name": "PATH", "value": platform.NIXOS_PATH}]
            return json.dumps(pod)
        return ""

    def get(self, *command, optional=False):
        self.calls.append(("get", command))
        if command[0] == "nodes":
            return {"items": [node()]}
        if command[0] == "runtimeclass":
            return self.runtime
        if optional:
            return None
        if command[:2] == ("configmap", "cilium-config"):
            return {"data": {"allow-localhost": "policy"}}
        if command[0] in ("pods", "daemonsets"):
            return {"items": []}
        return {}

    def helm(self, *command):
        self.calls.append(("helm", command))
        if command[0] == "version":
            return self.helm_version
        return "[]" if command[0] == "list" else ""

    def apply(self, manifest):
        self.calls.append(("apply", manifest))


class BootstrapPlatformTest(unittest.TestCase):
    def test_default_plan_has_no_io_or_cluster_access(self):
        with patch.object(platform.subprocess, "run") as run, patch.object(platform.urllib.request, "urlopen") as fetch, patch("sys.stdout", new_callable=io.StringIO) as output:
            platform.main(["--kubeconfig", "/does/not/exist", "--context", "lab", "--server", "https://10.50.0.71:6443"])
        run.assert_not_called()
        fetch.assert_not_called()
        plan = json.loads(output.getvalue())
        self.assertEqual(plan["mode"], "plan")
        self.assertEqual(plan["storageClass"], "longhorn-r1")
        self.assertEqual(plan["podCIDR"], "172.20.0.0/16")

    def test_external_cni_uses_containerd_defaults_when_flannel_is_disabled(self):
        cilium = platform.values(args())["cilium"]
        self.assertEqual(cilium["cni"]["binPath"], "/opt/cni/bin")
        self.assertEqual(cilium["cni"]["confPath"], "/etc/cni/net.d")

    def test_network_daemonsets_roll_one_node_at_a_time(self):
        for replicas in (1, 3):
            cilium = platform.values(args("--replicas", str(replicas)))["cilium"]
            for component in (cilium, cilium["envoy"]):
                self.assertEqual(component["updateStrategy"]["rollingUpdate"]["maxUnavailable"], 1)

    def test_rejects_ambiguous_endpoint_or_overlapping_network(self):
        for extra in (("--server", "http://10.50.0.71:6443"), ("--server", "https://user:password@10.50.0.71:6443"),
                      ("--server", "https://10.50.0.71:6443/path"), ("--server", "https://10.50.0.71:6443?token=x"),
                      ("--pod-cidr", "10.0.0.0/8"), ("--pod-cidr", "172.20.0.1/16"), ("--context", " ")):
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                args(*extra)

    def test_target_and_certificate_checks_fail_before_writes(self):
        for change in (lambda cfg: cfg.update({"current-context": "customer"}),
                       lambda cfg: cfg["clusters"][0]["cluster"].update({"server": "https://10.50.0.99:6443"}),
                       lambda cfg: cfg["clusters"][0]["cluster"].update({"insecure-skip-tls-verify": True})):
            client = FakeClient()
            change(client.config)
            with tempfile.NamedTemporaryFile() as config:
                opts = args("--kubeconfig", config.name, "--apply")
                with self.assertRaises(ValueError):
                    platform.bootstrap(client, opts)
            self.assertFalse(any(kind == "apply" or (kind == "helm" and command[0] == "upgrade") for kind, command in client.calls))

    def test_context_is_explicit_on_every_tool_command(self):
        client = platform.Client(args())
        with patch.object(client, "run", return_value="") as run:
            client.kubectl("get", "nodes")
            client.helm("list", "--all")
        kubectl, helm = [call.args[0] for call in run.call_args_list]
        self.assertEqual(kubectl[kubectl.index("--context") + 1], "lab")
        self.assertEqual(helm[helm.index("--kube-context") + 1], "lab")
        for command in (kubectl, helm):
            self.assertEqual(command[command.index("--kubeconfig") + 1], str(args().kubeconfig))

    def test_release_listing_includes_all_statuses_on_helm_three_and_four(self):
        for version, uses_all in (("v3.19.3+gtest", True), ("v4.0.4", False)):
            client = FakeClient()
            client.helm_version = version
            self.assertEqual(platform.list_releases(client), [])
            command = next(command for kind, command in client.calls if kind == "helm" and command[0] == "list")
            self.assertEqual("--all" in command, uses_all)
            self.assertIn("--all-namespaces", command)
            self.assertFalse(any(flag in command for flag in ("--deployed", "--failed", "--pending")))

    def test_release_ownership_checks_include_later_pages(self):
        client = FakeClient()
        first = [{"name": f"release-{i}"} for i in range(256)]
        later = [{"name": "longhorn", "namespace": "longhorn-system", "chart": "longhorn-1.13.0", "status": "pending-install"}]
        with patch.object(client, "helm", side_effect=["v4.0.4", json.dumps(first), json.dumps(later)]) as helm:
            result = platform.list_releases(client)
        self.assertEqual(result[-1], later[0])
        self.assertEqual(helm.call_args_list[-1].args[-2:], ("--offset", "256"))
        with self.assertRaisesRegex(ValueError, "not owned"):
            platform.validate_existing(None, {"items": []}, result, args())

    def test_unsupported_helm_version_fails_before_mutation(self):
        for version in ("v2.17.0", "v5.0.0", "unexpected output"):
            client = FakeClient()
            client.helm_version = version
            with tempfile.NamedTemporaryFile() as config, self.assertRaisesRegex(ValueError, "Helm 3 or 4"):
                platform.bootstrap(client, args("--kubeconfig", config.name, "--apply"))
            self.assertFalse(any(kind == "apply" or (kind == "helm" and command[0] in ("list", "upgrade")) for kind, command in client.calls))

    def test_existing_cni_and_unowned_releases_are_never_adopted(self):
        for daemonsets, releases in (({"items": [{"metadata": {"name": "calico-node"}}]}, []),
                                    ({"items": [{"metadata": {"name": "cilium"}}]}, []),
                                    ({"items": []}, [{"name": "cilium", "namespace": "kube-system", "chart": "cilium-1.20.5"}])):
            with self.subTest(daemonsets=daemonsets, releases=releases), self.assertRaises(ValueError):
                platform.validate_existing(None, daemonsets, releases, args())
        with self.assertRaisesRegex(ValueError, "Another CNI"):
            platform.validate_existing(platform.marker(args()), {"items": [{"metadata": {"name": "flannel"}}]}, [], args())

    def test_retry_uses_the_same_chart_versions_and_network(self):
        release = {"name": "cilium", "namespace": "kube-system", "chart": "cilium-1.20.5", "status": "failed"}
        platform.validate_existing(platform.marker(args()), {"items": [{"metadata": {"name": "cilium"}}]}, [release], args())
        release["chart"] = "cilium-1.19.0"
        with self.assertRaisesRegex(ValueError, "pinned version"):
            platform.validate_existing(platform.marker(args()), {"items": []}, [release], args())
        with self.assertRaisesRegex(ValueError, "different configuration"):
            platform.validate_existing(platform.marker(args()), {"items": []}, [], args("--pod-cidr", "172.22.0.0/16"))

    def test_node_storage_roles_and_pod_ranges_are_required(self):
        platform.validate_nodes({"items": [node()]}, args())
        for invalid in ({"items": []}, {"items": [node(), node()]}, {"items": [node("10.42.0.0/24")]},
                        {"items": [{**node(), "metadata": {"labels": {}}}]},
                        {"items": [{**node(), "metadata": {"labels": {"node.longhorn.io/create-default-disk": "true"}, "annotations": {"flannel.alpha.coreos.com/backend-type": "vxlan"}}}]}):
            with self.subTest(nodes=invalid), self.assertRaises(ValueError):
                platform.validate_nodes(invalid, args())
        with self.assertRaises(ValueError):
            platform.validate_nodes({"items": [node()]}, args("--replicas", "3"))
        platform.validate_nodes({"items": [node(f"172.20.{i}.0/24") for i in range(3)]}, args("--replicas", "3"))

    def test_replica_change_creates_another_storage_class(self):
        first = platform.storage_class(args())
        larger = platform.storage_class(args("--replicas", "3"))
        self.assertNotEqual(first["metadata"]["name"], larger["metadata"]["name"])
        self.assertEqual(first["parameters"]["numberOfReplicas"], "1")
        self.assertEqual(larger["parameters"]["numberOfReplicas"], "3")
        for storage in (first, larger):
            self.assertEqual(storage["reclaimPolicy"], "Retain")
            self.assertNotIn("annotations", storage["metadata"])

    def test_error_output_does_not_expose_tool_credentials(self):
        result = subprocess.CompletedProcess([], 1, "secret-in-stdout", "secret-in-stderr")
        with patch.object(platform.subprocess, "run", return_value=result):
            with self.assertRaises(ValueError) as error:
                platform.Client(args()).kubectl("get", "nodes")
        self.assertNotIn("secret-in", str(error.exception))

    def test_download_checksum_mismatch_is_not_written(self):
        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory) / "chart.tgz"
            with patch.object(platform.urllib.request, "urlopen") as fetch:
                fetch.return_value.__enter__.return_value.read.return_value = b"changed artifact"
                with self.assertRaisesRegex(ValueError, "checksum"):
                    platform.fetch_chart(platform.CHARTS["cilium"], destination)
            self.assertFalse(destination.exists())

    def test_admission_is_required_before_longhorn_install(self):
        for mutate in (True, False):
            client = FakeClient()
            client.mutate = mutate
            with tempfile.NamedTemporaryFile() as config, patch.object(platform, "fetch_chart"), patch.object(platform.time, "sleep"), patch("sys.stdout", new_callable=io.StringIO):
                opts = args("--kubeconfig", config.name, "--apply")
                if mutate:
                    platform.bootstrap(client, opts)
                else:
                    with self.assertRaisesRegex(ValueError, "admission mutation"):
                        platform.bootstrap(client, opts)
            installs = [command[2] for kind, command in client.calls if kind == "helm" and command[0] == "upgrade"]
            self.assertEqual(installs, ["cilium", "flow-like-kyverno", "longhorn"] if mutate else ["cilium", "flow-like-kyverno"])
            first_write = next(i for i, (kind, _) in enumerate(client.calls) if kind == "apply")
            self.assertEqual(sum(kind == "helm" and command[0] == "template" for kind, command in client.calls[:first_write]), 3)

    def test_runtime_handler_mismatch_prevents_install(self):
        client = FakeClient()
        client.runtime = {"handler": "runc"}
        with tempfile.NamedTemporaryFile() as config, self.assertRaisesRegex(ValueError, "runsc handler"):
            platform.preflight(client, args("--kubeconfig", config.name))
        self.assertFalse(any(kind == "apply" for kind, _ in client.calls))

    def test_runtime_without_execution_selector_prevents_install(self):
        client = FakeClient()
        client.runtime.pop("scheduling")
        with tempfile.NamedTemporaryFile() as config, self.assertRaisesRegex(ValueError, "must select nodes"):
            platform.preflight(client, args("--kubeconfig", config.name))

    def test_cilium_host_bypass_and_disabled_policy_are_rejected(self):
        for data in ({"allow-localhost": "always"}, {"allow-localhost": "policy", "enable-policy": "never"},
                     {"allow-localhost": "policy", "enable-k8s-networkpolicy": "false"}):
            with self.subTest(data=data), self.assertRaises(ValueError):
                platform.validate_cilium({"data": data})

    @unittest.skipUnless(os.environ.get("KYVERNO_CLI"), "Set KYVERNO_CLI to the pinned v1.20.0 CLI for CEL integration checks")
    def test_policy_mutates_all_containers_preserves_env_and_limits_namespace(self):
        pod = {"apiVersion": "v1", "kind": "Pod", "metadata": {"name": "probe", "namespace": "longhorn-system"},
               "spec": {"containers": [{"name": "first", "image": "busybox:1.37.0", "env": [{"name": "KEEP", "value": "unchanged"}]},
                                       {"name": "second", "image": "busybox:1.37.0", "env": [{"name": "PATH", "valueFrom": {"fieldRef": {"fieldPath": "metadata.name"}}}]}],
                        "initContainers": [{"name": "setup", "image": "busybox:1.37.0"}]}}
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            policy_path = directory / "policy.yaml"
            resource_path = directory / "resource.yaml"
            output_path = directory / "mutated.yaml"
            policy_path.write_text(json.dumps(platform.path_policy()))
            for namespace, expected_count in (("longhorn-system", 3), ("another-namespace", 0)):
                resource = copy.deepcopy(pod)
                resource["metadata"]["namespace"] = namespace
                resource_path.write_text(json.dumps(resource))
                result = subprocess.run([os.environ["KYVERNO_CLI"], "apply", str(policy_path), "--resource", str(resource_path), "--output-file", str(output_path)], capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                mutated = output_path.read_text() if output_path.exists() else ""
                self.assertEqual(mutated.count(platform.NIXOS_PATH), expected_count)
                if expected_count:
                    self.assertIn("unchanged", mutated)
                    self.assertNotIn("valueFrom", mutated)
                output_path.unlink(missing_ok=True)


if __name__ == "__main__":
    unittest.main()
