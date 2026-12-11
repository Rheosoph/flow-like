"""Render and inspect security-sensitive chart combinations (requires helm and PyYAML)."""
import importlib.util
import json
import os
import re
from pathlib import Path
import subprocess
import tempfile
import unittest
import urllib.parse
from unittest.mock import patch

try:
    import yaml
except ImportError:
    yaml = None

BASE = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("setup_config", BASE / "scripts/setup-config.py")
setup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(setup)

def mapping(loader, node, deep=False):
    result = {}
    for key_node, value_node in node.value:
        key = loader.construct_object(key_node, deep=deep)
        if key in result:
            raise AssertionError(f"Duplicate YAML key: {key}")
        result[key] = loader.construct_object(value_node, deep=deep)
    return result

if yaml:
    class UniqueLoader(yaml.SafeLoader):
        pass

    UniqueLoader.add_constructor(yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, mapping)

@unittest.skipUnless(yaml, "PyYAML required (pip install PyYAML)")
class ChartTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory(prefix="flow-like-chart-test-")
        with patch.dict(os.environ, {}, clear=True):
            cls.secrets, cls.values = setup.generate("flow-like", "flow-like")
        cls.values["executionManager"] = {"image": {"digest": "sha256:" + "a" * 64}, "sandbox": {"image": "example.invalid/executor@sha256:" + "b" * 64}}
        cls.values_path = Path(cls.tmp.name) / "values.json"
        cls.values_path.write_text(json.dumps(cls.values))
        cls.docs = cls.render()

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    @classmethod
    def render(cls, *args, valid=True):
        result = subprocess.run(["helm", "template", "flow-like", str(BASE / "helm"), "--namespace", "flow-like", "-f", str(cls.values_path), *args], capture_output=True, text=True)
        if not valid:
            if result.returncode == 0:
                raise AssertionError("unsafe configuration rendered successfully")
            return result.stderr
        if result.returncode:
            raise AssertionError(result.stderr)
        return [doc for doc in yaml.load_all(result.stdout, Loader=UniqueLoader) if doc]

    def resource(self, kind, suffix, docs=None):
        return next(x for x in docs or self.docs if x["kind"] == kind and x["metadata"]["name"] == "flow-like-" + suffix)

    def env(self, component, docs=None):
        pod = self.resource("Deployment", component, docs)["spec"]["template"]["spec"]
        result = {}
        for item in pod["containers"][0].get("env", []):
            self.assertNotIn(item["name"], result)
            result[item["name"]] = item
        return result

    def job(self, prefix, docs=None):
        return next(x for x in docs or self.docs if x["kind"] == "Job" and re.fullmatch(f"flow-like-{prefix}(-[0-9a-f]{{10}})?", x["metadata"]["name"]))

    def job_name(self, prefix, docs=None):
        return self.job(prefix, docs)["metadata"]["name"]

    def job_env(self, prefix, docs=None):
        return {item["name"]: item for item in self.job(prefix, docs)["spec"]["template"]["spec"]["containers"][0]["env"]}

    def assert_worker_config_is_compiled_in(self, docs=None):
        env = self.env("audit-worker", docs)
        self.assertFalse(any(name.startswith("FLOW_LIKE_CONFIG") or name in ("AUDIT_WORKER_PAUSED", "AUDIT_API_DATABASE_ROLE") for name in env))
        worker = self.resource("Deployment", "audit-worker", docs)["spec"]["template"]["spec"]
        self.assertNotIn("hub-config", json.dumps(worker))
        self.assertNotIn("/etc/flow-like", [x["mountPath"] for x in worker["containers"][0]["volumeMounts"]])

    def test_default_isolation_and_queue_consumer(self):
        api = self.env("api")
        queue = self.env("queue-bridge")
        self.assertEqual(api["EXECUTION_ISOLATION_MODE"]["value"], "per_run")
        self.assertEqual(api["EXECUTION_STATE_BACKEND"]["value"], "redis")
        self.assertEqual(api["REDIS_EXECUTION_QUEUE"]["value"], "exec:jobs:v3")
        self.assertEqual(queue["REDIS_EXECUTION_QUEUE"]["value"], api["REDIS_EXECUTION_QUEUE"]["value"])
        self.assertFalse(any(x["metadata"]["name"] == "flow-like-executor-pool" for x in self.docs))

    def embedding_args(self):
        return ["--set", "embeddings.enabled=true,embeddings.existingSecret=embedding-auth",
                "--set", "embeddings.gateway.image.repository=example.invalid/any-embedding-gateway,embeddings.worker.image.repository=example.invalid/embeddinggemma-2",
                "--set", "embeddings.gateway.image.digest=sha256:" + "c" * 64 + ",embeddings.worker.image.digest=sha256:" + "d" * 64]

    def test_internal_embeddings_are_opt_in_and_credentials_stay_on_api_and_gateway(self):
        self.assertNotIn("INTERNAL_EMBEDDING_SECRET", self.env("api"))
        self.assertFalse(any("embedding" in d["metadata"]["name"] for d in self.docs))
        docs = self.render(*self.embedding_args())
        api, gateway, worker = [self.env(c, docs) for c in ["api", "embedding-gateway", "embedding-worker"]]
        self.assertEqual(api["INTERNAL_EMBEDDING_ENDPOINT"]["value"], "http://flow-like-embedding-gateway:8080")
        ref = {"name": "embedding-auth", "key": "INTERNAL_EMBEDDING_SECRET"}
        self.assertEqual(api["INTERNAL_EMBEDDING_SECRET"]["valueFrom"]["secretKeyRef"], ref)
        self.assertEqual(gateway["API_KEY"]["valueFrom"]["secretKeyRef"], ref)
        self.assertEqual(gateway["WORKER_URL_EMBEDDINGGEMMA_2"]["value"], "http://flow-like-embedding-worker:8080")
        self.assertFalse(any("KEY" in k or "SECRET" in k for k in worker))
        for doc in docs:
            if doc["kind"] in ("Deployment", "StatefulSet", "Job") and doc["metadata"]["name"] not in ("flow-like-api", "flow-like-embedding-gateway"):
                self.assertNotIn("embedding-auth", json.dumps(doc))

    def test_embedding_worker_is_offline_bounded_and_uses_verified_model_image(self):
        docs = self.render(*self.embedding_args())
        worker = self.resource("Deployment", "embedding-worker", docs)
        pod = worker["spec"]["template"]["spec"]
        container = pod["containers"][0]
        env = self.env("embedding-worker", docs)
        self.assertEqual(worker["spec"]["strategy"]["type"], "Recreate")
        self.assertFalse(pod["automountServiceAccountToken"])
        self.assertNotIn("initContainers", pod)
        self.assertEqual(container["image"], "example.invalid/embeddinggemma-2@sha256:" + "d" * 64)
        self.assertEqual(env["MODEL_NAME"]["value"], "google/embeddinggemma-2")
        self.assertEqual(env["MODEL_TYPE"]["value"], "multimodal")
        self.assertEqual(env["MODEL_DTYPE"]["value"], "float32")
        self.assertEqual(env["HF_HUB_OFFLINE"]["value"], "1")
        self.assertEqual(env["TRANSFORMERS_OFFLINE"]["value"], "1")
        self.assertEqual(env["WORKER_ENCODE_PARALLELISM"]["value"], "1")
        self.assertEqual(pod["volumes"], [{"name": "tmp", "emptyDir": {"sizeLimit": "1Gi"}}])
        self.assertTrue(container["securityContext"]["readOnlyRootFilesystem"])
        self.assertEqual(container["startupProbe"]["httpGet"]["path"], "/health")
        config = yaml.safe_load(self.resource("ConfigMap", "embedding-models", docs)["data"]["config.yaml"])
        self.assertEqual(config["models"][0]["model_revision"], "914f7f89142e33e77833254d9c9b90c3cef7303b")
        self.assertEqual(config["models"][0]["dimensions"], 768)
        for role in ["gateway", "worker"]:
            self.assertEqual(self.resource("Service", "embedding-" + role, docs)["spec"]["type"], "ClusterIP")

    def test_embedding_network_policy_limits_service_hops_and_excludes_monitoring_bypass(self):
        docs = self.render(*self.embedding_args())
        for role, allowed in [("gateway", "api"), ("worker", "embedding-gateway")]:
            policy = self.resource("NetworkPolicy", "embedding-" + role, docs)["spec"]
            self.assertEqual(policy["ingress"][0]["from"][0]["podSelector"]["matchLabels"]["app.kubernetes.io/component"], allowed)
            self.assertEqual(policy["ingress"][0]["ports"], [{"protocol": "TCP", "port": 8080}])
        self.assertEqual(self.resource("NetworkPolicy", "embedding-worker", docs)["spec"]["egress"], [])
        gateway = self.resource("NetworkPolicy", "embedding-gateway", docs)["spec"]
        self.assertEqual(gateway["egress"][0]["to"][0]["podSelector"]["matchLabels"]["app.kubernetes.io/component"], "embedding-worker")
        api = self.resource("NetworkPolicy", "api-embeddings", docs)["spec"]
        self.assertEqual(api["podSelector"]["matchLabels"]["app.kubernetes.io/component"], "api")
        monitor = self.resource("NetworkPolicy", "monitoring", docs)["spec"]["podSelector"]["matchExpressions"][0]["values"]
        self.assertIn("embedding-worker", monitor)
        self.assertIn("embedding-gateway", monitor)

    def test_embeddings_reject_unpinned_or_ambiguous_runtime_configuration(self):
        for setting, message in [
            ("embeddings.existingSecret=", "embeddings.existingSecret"),
            ("embeddings.worker.image.digest=", "must pin a verified image"),
            ("embeddings.gateway.image.digest=latest", "must pin a verified image"),
            ("embeddings.model.revision=main", "40-character model commit"),
            ("embeddings.worker.dtype=float16", "cannot use float16"),
            ("embeddings.worker.encodeParallelism=0", "positive whole number"),
            ("embeddings.worker.batchSize=1.5", "positive whole number"),
            ("api.env[0].name=INTERNAL_EMBEDDING_SECRET,api.env[0].value=wrong", "remove duplicate api.env"),
        ]:
            with self.subTest(setting=setting):
                self.assertIn(message, self.render(*self.embedding_args(), "--set", setting, valid=False))
        message = self.render(*self.embedding_args(), "--set", "execution.isolationMode=trusted_shared,execution.asyncBackend=http,networkPolicy.enabled=false,audit.worker=false", valid=False)
        self.assertIn("embeddings.enabled requires networkPolicy.enabled", message)

    def test_rustfs_console_is_opt_in_and_loopback_only(self):
        container = self.resource("StatefulSet", "rustfs")["spec"]["template"]["spec"]["containers"][0]
        env = {item["name"]: item.get("value") for item in container["env"]}
        self.assertEqual(env["RUSTFS_CONSOLE_ENABLE"], "false")
        self.assertNotIn("RUSTFS_CONSOLE_ADDRESS", env)
        docs = self.render("--set", "rustfs.console.enabled=true")
        container = self.resource("StatefulSet", "rustfs", docs)["spec"]["template"]["spec"]["containers"][0]
        env = {item["name"]: item.get("value") for item in container["env"]}
        self.assertEqual(env["RUSTFS_CONSOLE_ENABLE"], "true")
        self.assertEqual(env["RUSTFS_CONSOLE_ADDRESS"], "127.0.0.1:9001")
        service = self.resource("Service", "rustfs", docs)
        self.assertEqual([port["port"] for port in service["spec"]["ports"]], [9000])

    def test_nats_broker_uses_public_trust_and_only_api_receives_signer(self):
        api = self.env("api")
        self.assertEqual(api["CHANNEL_TRANSPORT"]["value"], "nats")
        self.assertEqual(api["CHANNEL_NATS_URL"]["value"], "nats://flow-like-nats:4222")
        self.assertEqual(self.env("execution-manager")["CHANNEL_NATS_URL"]["value"], api["CHANNEL_NATS_URL"]["value"])
        self.assertEqual(api["CHANNEL_NATS_ACCOUNT_SEED"]["valueFrom"]["secretKeyRef"]["name"], "flow-like-nats-issuer")
        broker = self.resource("Deployment", "nats")
        self.assertEqual(broker["spec"]["replicas"], 1)
        self.assertEqual(broker["spec"]["strategy"]["type"], "Recreate")
        pod = broker["spec"]["template"]["spec"]
        self.assertFalse(pod["automountServiceAccountToken"])
        self.assertEqual(pod["volumes"][0]["secret"]["secretName"], "flow-like-nats-server")
        self.assertNotIn("nats-issuer", json.dumps(pod))
        service = self.resource("Service", "nats")
        self.assertEqual({item["port"] for item in service["spec"]["ports"]}, {4222, 8080})
        policy = self.resource("NetworkPolicy", "nats-access")
        sources = policy["spec"]["ingress"][0]["from"][0]["podSelector"]["matchExpressions"][0]["values"]
        self.assertIn("execution-egress", sources)
        self.assertNotIn("execution-sandbox", sources)

    def test_api_admits_the_execution_manager_but_not_sandboxes(self):
        policy = self.resource("NetworkPolicy", "api-access")
        sources = policy["spec"]["ingress"][0]["from"][0]["podSelector"]["matchExpressions"][0]["values"]
        self.assertIn("execution-manager", sources)
        self.assertIn("execution-egress", sources)
        self.assertNotIn("execution-sandbox", sources)

    def test_nats_ingress_and_external_broker_configuration(self):
        docs = self.render("--set", "ingress.enabled=true")
        ingress = next(item for item in docs if item["kind"] == "Ingress" and item["metadata"]["name"] == "flow-like")
        self.assertNotIn("/nats", [route["path"] for route in ingress["spec"]["rules"][0]["http"]["paths"]])
        broker_ingress = self.resource("Ingress", "nats", docs)
        nats = broker_ingress["spec"]["rules"][0]["http"]["paths"][0]
        self.assertEqual(nats["path"], "/nats")
        self.assertEqual(nats["pathType"], "Exact")
        self.assertEqual(nats["backend"]["service"], {"name": "flow-like-nats", "port": {"number": 8080}})
        priority = "traefik.ingress.kubernetes.io/router.priority"
        self.assertEqual(broker_ingress["metadata"]["annotations"][priority], "1000")
        self.assertNotIn(priority, ingress["metadata"]["annotations"])
        self.assertIn("one replica", self.render("--set", "channels.nats.replicaCount=2", valid=False))
        docs = self.render("--set", "ingress.enabled=true,channels.nats.enabled=false,channels.nats.url=nats://nats.example.test:4222")
        self.assertFalse(any(item["kind"] == "Deployment" and item["metadata"]["name"] == "flow-like-nats" for item in docs))
        self.assertFalse(any(item["kind"] == "Ingress" and item["metadata"]["name"] == "flow-like-nats" for item in docs))
        self.assertEqual(self.env("api", docs)["CHANNEL_NATS_URL"]["value"], "nats://nats.example.test:4222")
        self.assertIn("trusted_shared", self.render("--set", "channels.nats.enabled=false,channels.nats.url=tls://nats.example.test:4222", valid=False))

    def test_nats_ingress_preserves_hosts_tls_and_annotation_overrides(self):
        priority = "traefik.ingress.kubernetes.io/router.priority"
        settings = {
            "ingress": {
                "enabled": True,
                "className": "custom-controller",
                "annotations": {"example.test/shared": "yes", priority: "50"},
                "natsAnnotations": {"example.test/broker": "yes", priority: "2000"},
                "hosts": [
                    {"host": "api.example.test", "paths": [{"path": "/", "pathType": "Prefix", "service": "api"}]},
                    {"host": "app.example.test", "paths": [{"path": "/", "pathType": "Prefix", "service": "web"}]},
                ],
                "tls": [{"hosts": ["api.example.test", "app.example.test"], "secretName": "existing-tls"}],
            },
            "channels": {"nats": {"websocketPath": "/broker-ws"}},
        }
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "ingress.json"
            path.write_text(json.dumps(settings))
            docs = self.render("-f", str(path))
        broker = self.resource("Ingress", "nats", docs)
        main = next(item for item in docs if item["kind"] == "Ingress" and item["metadata"]["name"] == "flow-like")
        self.assertEqual(broker["spec"]["ingressClassName"], "custom-controller")
        self.assertEqual(broker["spec"]["tls"], main["spec"]["tls"])
        self.assertEqual([rule["host"] for rule in broker["spec"]["rules"]], ["api.example.test", "app.example.test"])
        for rule in broker["spec"]["rules"]:
            self.assertEqual(rule["http"]["paths"], [{"path": "/broker-ws", "pathType": "Exact", "backend": {"service": {"name": "flow-like-nats", "port": {"number": 8080}}}}])
        self.assertEqual(broker["metadata"]["annotations"]["example.test/shared"], "yes")
        self.assertEqual(broker["metadata"]["annotations"][priority], "2000")
        self.assertEqual(main["metadata"]["annotations"][priority], "50")
        self.assertNotIn("example.test/broker", main["metadata"]["annotations"])
        for args in [(), ("--set", "ingress.enabled=true,channels.transport=http")]:
            self.assertFalse(any(item["kind"] == "Ingress" and item["metadata"]["name"] == "flow-like-nats" for item in self.render(*args)))

    def test_aws_bucket_keys_default_on_and_preserve_explicit_opt_out(self):
        args = ("--set", "storage.provider=aws,rustfs.enabled=false,execution.isolationMode=trusted_shared,execution.asyncBackend=http", "--set-string", "storage.aws.existingSecret=")
        docs = self.render(*args)
        self.assertEqual(self.resource("Secret", "storage", docs)["stringData"]["S3_KMS_BUCKET_KEY"], "true")
        docs = self.render(*args, "--set", "storage.aws.kmsBucketKey=false")
        self.assertEqual(self.resource("Secret", "storage", docs)["stringData"]["S3_KMS_BUCKET_KEY"], "false")

    def test_hosted_media_provider_secrets_only_reach_api(self):
        providers = {"openrouter": ["OPENROUTER_API_KEY"],
                     **{name: [f"HOSTED_{name.upper()}_API_KEY"] for name in ("openai", "groq", "mistral", "together", "xai", "gemini")},
                     "azure": ["HOSTED_AZURE_API_KEY", "HOSTED_AZURE_ENDPOINT"],
                     "cloudflare": ["HOSTED_CLOUDFLARE_API_TOKEN", "HOSTED_CLOUDFLARE_ACCOUNT_ID"]}
        settings = ",".join(f"llm.{name}.enabled=true,llm.{name}.existingSecret=media-{name}" for name in providers)
        docs = self.render("--set", settings)
        api = self.env("api", docs)
        for name, keys in providers.items():
            for key in keys:
                self.assertEqual(api[key]["valueFrom"]["secretKeyRef"], {"name": f"media-{name}", "key": key})
            for resource in docs:
                if resource["kind"] in {"Deployment", "StatefulSet", "Job"} and resource["metadata"]["name"] != "flow-like-api":
                    self.assertNotIn(f"media-{name}", json.dumps(resource))
        disabled = self.render("--set", settings, "--set", "llm.groq.enabled=false")
        self.assertNotIn("HOSTED_GROQ_API_KEY", self.env("api", disabled))
        inline = self.render("--set", "llm.groq.enabled=true,llm.groq.apiKey=fixture-key,llm.cloudflare.enabled=true,llm.cloudflare.apiToken=fixture-token,llm.cloudflare.accountId=fixture-account")
        self.assertEqual(self.env("api", inline)["HOSTED_GROQ_API_KEY"]["value"], "fixture-key")
        self.assertEqual(self.env("api", inline)["HOSTED_CLOUDFLARE_ACCOUNT_ID"]["value"], "fixture-account")
        error = self.render("--set", "llm.cloudflare.enabled=true,llm.cloudflare.apiToken=fixture-token", valid=False)
        self.assertIn("llm.cloudflare.accountId is required", error)

    def test_stripe_api_secret_is_not_inherited_by_other_workloads(self):
        api_secret = {"secretRef": {"name": self.values["api"]["existingSecret"]}}
        api = self.resource("Deployment", "api")["spec"]["template"]["spec"]
        self.assertIn(api_secret, api["containers"][0]["envFrom"])
        for resource in self.docs:
            if resource["kind"] not in {"Deployment", "StatefulSet", "Job"} or resource["metadata"]["name"] == "flow-like-api":
                continue
            for container in resource["spec"]["template"]["spec"]["containers"]:
                self.assertNotIn(api_secret, container.get("envFrom", []))

    def test_namespace_reaches_api_without_sink_services(self):
        env = self.env("api", self.render("--set", "sinkServices.enabled=false"))
        self.assertEqual(env["K8S_NAMESPACE"]["valueFrom"]["fieldRef"]["fieldPath"], "metadata.namespace")
        self.assertEqual(env["KUBERNETES_NAMESPACE"]["valueFrom"], env["K8S_NAMESPACE"]["valueFrom"])
        self.assertNotIn("SINK_SCHEDULER_PROVIDER", env)

    def test_generated_hub_config_is_secret_mounted_read_only_at_runtime(self):
        env = self.env("api")
        self.assertEqual(env["FLOW_LIKE_CONFIG_FILE"]["value"], "/etc/flow-like/flow-like.config.json")
        self.assertNotIn("FLOW_LIKE_CONFIG_JSON", env)
        self.assertNotIn("FLOW_LIKE_CONFIG_SECRET_REF", env)
        pod = self.resource("Deployment", "api")["spec"]["template"]["spec"]
        mount = next(x for x in pod["containers"][0]["volumeMounts"] if x["name"] == "api-runtime-config")
        self.assertEqual(mount["mountPath"], "/etc/flow-like")
        self.assertTrue(mount["readOnly"])
        volume = next(x for x in pod["volumes"] if x["name"] == "api-runtime-config")
        self.assertEqual(volume["secret"]["secretName"], "flow-like-hub-config")
        self.assertEqual(volume["secret"]["defaultMode"], 0o440)
        self.assertEqual(volume["secret"]["items"], [{"key": "flow-like.config.json", "path": "flow-like.config.json"}])
        secret = next(x for x in self.secrets["items"] if x["metadata"]["name"] == "flow-like-hub-config")
        self.assertIsInstance(json.loads(secret["stringData"]["flow-like.config.json"]), dict)
        self.assertNotIn("stringData", json.dumps(self.values))
        # The worker's audit policy is compiled into its image; no audit-only copy exists.
        self.assert_worker_config_is_compiled_in()
        self.assertFalse(any(x["metadata"]["name"] == "flow-like-audit-config" for x in self.secrets["items"]))
        self.assertNotIn("runtimeConfig", self.values["audit"])

    def test_api_configmap_and_secret_key_env_sources(self):
        docs = self.render("--set-string", "api.runtimeConfig.existingSecret=,api.runtimeConfig.existingConfigMap=public-hub,api.runtimeConfig.key=hub.json")
        pod = self.resource("Deployment", "api", docs)["spec"]["template"]["spec"]
        volume = next(x for x in pod["volumes"] if x["name"] == "api-runtime-config")
        self.assertEqual(volume["configMap"]["name"], "public-hub")
        self.assertEqual(volume["configMap"]["items"][0]["key"], "hub.json")
        self.assert_worker_config_is_compiled_in(docs)
        docs = self.render("--set-string", "api.runtimeConfig.existingSecret=,api.runtimeConfig.secretKeyRef.name=private-hub,api.runtimeConfig.secretKeyRef.key=json")
        env = self.env("api", docs)
        self.assertEqual(env["FLOW_LIKE_CONFIG_JSON"]["valueFrom"]["secretKeyRef"], {"name": "private-hub", "key": "json"})
        self.assertNotIn("FLOW_LIKE_CONFIG_FILE", env)
        pod = self.resource("Deployment", "api", docs)["spec"]["template"]["spec"]
        self.assertNotIn("api-runtime-config", [x["name"] for x in pod["volumes"]])
        self.assert_worker_config_is_compiled_in(docs)
        self.assertNotIn("private-hub", json.dumps(self.resource("Deployment", "audit-worker", docs)))

    def test_api_secret_store_reference_and_embedded_fallback(self):
        docs = self.render("--set-string", "api.runtimeConfig.existingSecret=,api.runtimeConfig.secretRef=hub_config")
        env = self.env("api", docs)
        self.assertEqual(env["FLOW_LIKE_CONFIG_SECRET_REF"]["value"], "hub_config")
        self.assertNotIn("FLOW_LIKE_CONFIG_FILE", env)
        self.assert_worker_config_is_compiled_in(docs)
        docs = self.render("--set-string", "api.runtimeConfig.existingSecret=")
        self.assertFalse(any(key.startswith("FLOW_LIKE_CONFIG_") for key in self.env("api", docs)))
        self.assert_worker_config_is_compiled_in(docs)

    def test_api_conflicting_sources_and_duplicate_env_fail_render(self):
        for settings in ("api.runtimeConfig.existingConfigMap=hub", "api.runtimeConfig.secretKeyRef.name=hub", "api.runtimeConfig.secretRef=hub"):
            error = self.render("--set-string", settings, valid=False)
            self.assertIn("api.runtimeConfig must select at most one", error)
        error = self.render("--set-string", "api.env[0].name=FLOW_LIKE_CONFIG_JSON,api.env[0].value=example", valid=False)
        self.assertIn("Use api.runtimeConfig", error)

    def test_hour_long_deadline_allowances_match_between_components(self):
        api = self.env("api")
        bridge = self.env("queue-bridge")
        manager = self.env("execution-manager")
        keys = ["EXECUTION_TIMEOUT_SECONDS", "EXECUTION_STARTUP_GRACE_SECONDS", "EXECUTION_TERMINAL_GRACE_SECONDS", "EXECUTION_CLEANUP_TIMEOUT_SECONDS"]
        for key in keys:
            self.assertEqual(api[key]["value"], bridge[key]["value"])
            self.assertEqual(api[key]["value"], manager[key]["value"])
        lifetime = sum(int(api[key]["value"]) for key in keys) + int(api["EXECUTION_QUEUE_MAX_WAIT_SECONDS"]["value"]) + int(api["EXECUTION_CREDENTIAL_MARGIN_SECONDS"]["value"])
        self.assertEqual(lifetime, 4140)
        self.assertGreater(int(api["STS_SESSION_TTL_SECONDS"]["value"]), lifetime)

    def test_manager_redis_claims_share_configured_endpoint(self):
        api = self.env("api")
        manager = self.env("execution-manager")
        self.assertEqual(api["REDIS_URL"], manager["REDIS_URL"])
        policy = self.resource("NetworkPolicy", "redis-access")
        components = policy["spec"]["ingress"][0]["from"][0]["podSelector"]["matchExpressions"][0]["values"]
        self.assertIn("execution-manager", components)

    def test_slot_admission_reads_node_use_with_a_read_only_cluster_role(self):
        manager = self.env("execution-manager")
        self.assertEqual(manager["SANDBOX_CPU_TARGET"]["value"], "0.85")
        self.assertEqual(manager["SANDBOX_LANCE_IO_THREADS"]["value"], "16")
        self.assertEqual(manager["NODE_PRESSURE_CPU"]["value"], "0.85")
        self.assertEqual(json.loads(manager["SANDBOX_AFFINITY"]["value"]), {})
        role = self.resource("ClusterRole", "flow-like-execution-nodes")
        self.assertEqual({group for rule in role["rules"] for group in rule["apiGroups"]}, {"", "metrics.k8s.io"})
        self.assertTrue(all(rule["resources"] == ["nodes"] and rule["verbs"] == ["get", "list"] for rule in role["rules"]))
        binding = self.resource("ClusterRoleBinding", "flow-like-execution-nodes")
        self.assertEqual(binding["subjects"], [{"kind": "ServiceAccount", "name": "flow-like-execution-manager", "namespace": "flow-like"}])
        preference = {"nodeAffinity": {"preferredDuringSchedulingIgnoredDuringExecution": [{"weight": 30, "preference": {"matchExpressions": [{"key": "flow-like.io/dedicated", "operator": "DoesNotExist"}]}}]}}
        values = Path(self.tmp.name) / "affinity.json"
        values.write_text(json.dumps({"executionManager": {"nodePressureCpu": 0, "sandbox": {"affinity": preference}}}))
        docs = self.render("-f", str(values))
        self.assertEqual(json.loads(self.env("execution-manager", docs)["SANDBOX_AFFINITY"]["value"]), preference)
        self.assertFalse(any(doc["metadata"]["name"] == "flow-like-flow-like-execution-nodes" for doc in docs))

    def test_apis_find_each_other_to_route_table_commits(self):
        peers = self.resource("Service", "api-peers")["spec"]
        self.assertEqual(peers["clusterIP"], "None")
        self.assertFalse(peers["publishNotReadyAddresses"])
        self.assertEqual(peers["selector"], self.resource("Deployment", "api")["spec"]["selector"]["matchLabels"])
        env = self.env("api")
        self.assertEqual(env["POD_IP"]["valueFrom"]["fieldRef"]["fieldPath"], "status.podIP")
        self.assertEqual(env["FLOW_LIKE_TABLE_COMMIT_PEERS"]["value"], "flow-like-api-peers.flow-like.svc:8080")
        sources = self.resource("NetworkPolicy", "api-access")["spec"]["ingress"][0]["from"][0]["podSelector"]["matchExpressions"][0]["values"]
        self.assertIn("api", sources)

    def test_replicated_api_spreads_softly_and_keeps_one_pod_through_disruptions(self):
        self.assertFalse(any(doc["kind"] == "PodDisruptionBudget" and doc["metadata"]["name"] == "flow-like-api" for doc in self.docs))
        self.assertNotIn("topologySpreadConstraints", self.resource("Deployment", "api")["spec"]["template"]["spec"])
        docs = self.render("--set", "api.replicaCount=2")
        self.assertEqual(self.resource("PodDisruptionBudget", "api", docs)["spec"]["maxUnavailable"], 1)
        spread = self.resource("Deployment", "api", docs)["spec"]["template"]["spec"]["topologySpreadConstraints"]
        self.assertEqual(spread[0]["whenUnsatisfiable"], "ScheduleAnyway")

    def test_native_manager_worker_configuration(self):
        docs = self.render("--set", "executionManager.workerThreads=3")
        self.assertEqual(self.env("execution-manager", docs)["EXECUTION_MANAGER_WORKER_THREADS"]["value"], "3")
        for threads in (0, 65):
            error = self.render("--set", f"executionManager.workerThreads={threads}", valid=False)
            self.assertIn("executionManager.workerThreads must be between 1 and 64", error)

    def test_store_api_never_receives_root_credentials(self):
        api = self.resource("Deployment", "api")["spec"]["template"]["spec"]["containers"][0]
        names = [x["secretRef"]["name"] for x in api["envFrom"]]
        self.assertNotIn("flow-like-rustfs-root", names)
        env = self.env("api")
        self.assertEqual(env["RUNTIME_CREDENTIALS_PROVIDER"]["value"], "aws")
        self.assertEqual(env["S3_STS_PROVIDER"]["value"], "rustfs")
        self.assertNotEqual(env["STS_ENDPOINT_URL"]["value"], env["S3_PUBLIC_ENDPOINT"]["value"])
        self.assertEqual(env["STS_SESSION_TTL_SECONDS"]["value"], "7200")

    def test_web_runtime_config_is_public_and_keeps_read_only_filesystem(self):
        env = self.env("web")
        self.assertEqual(set(env), {"FLOW_LIKE_WEB_API_URL", "FLOW_LIKE_WEB_HOSTED_API_URL", "FLOW_LIKE_WEB_REDIRECT_URL", "FLOW_LIKE_WEB_LOGOUT_URL"})
        self.assertEqual(env["FLOW_LIKE_WEB_API_URL"]["value"], self.values["api"]["publicUrl"])
        self.assertEqual(env["FLOW_LIKE_WEB_REDIRECT_URL"]["value"], "")
        self.assertEqual(env["FLOW_LIKE_WEB_LOGOUT_URL"]["value"], "")
        pod = self.resource("Deployment", "web")["spec"]["template"]["spec"]
        container = pod["containers"][0]
        self.assertNotIn("envFrom", container)
        self.assertTrue(container["securityContext"]["readOnlyRootFilesystem"])
        self.assertEqual(container["securityContext"]["runAsUser"], 1000)
        self.assertIn("/tmp", [mount["mountPath"] for mount in container["volumeMounts"]])

    def test_ingress_backends_keep_serving_until_the_ingress_drops_them(self):
        for component in ("api", "web"):
            container = self.resource("Deployment", component)["spec"]["template"]["spec"]["containers"][0]
            self.assertEqual(container["lifecycle"]["preStop"]["exec"]["command"], ["sleep", "5"], component)
        api = self.resource("Deployment", "api")["spec"]["template"]["spec"]
        self.assertGreater(api["terminationGracePeriodSeconds"], 5)
        disabled = self.render("--set", "api.preStopSleepSeconds=0,web.preStopSleepSeconds=0")
        for component in ("api", "web"):
            self.assertNotIn("lifecycle", self.resource("Deployment", component, disabled)["spec"]["template"]["spec"]["containers"][0])
        self.assertIn("preStopSleepSeconds", self.render("--set", "api.preStopSleepSeconds=120", valid=False))

    def test_web_runtime_config_supports_explicit_domain_overrides(self):
        docs = self.render("--set-string", "web.runtimeConfig.apiUrl=https://other-api.example.test,web.runtimeConfig.redirectUrl=https://web.example.test/callback,web.runtimeConfig.logoutUrl=https://web.example.test/")
        env = self.env("web", docs)
        self.assertEqual(env["FLOW_LIKE_WEB_API_URL"]["value"], "https://other-api.example.test")
        self.assertEqual(env["FLOW_LIKE_WEB_REDIRECT_URL"]["value"], "https://web.example.test/callback")
        self.assertEqual(env["FLOW_LIKE_WEB_LOGOUT_URL"]["value"], "https://web.example.test/")

    def test_web_branding_renders_env_vars_and_configmap_only_when_configured(self):
        default_pod = self.resource("Deployment", "web")["spec"]["template"]["spec"]
        self.assertNotIn("web-branding-assets", [v["name"] for v in default_pod["volumes"]])
        docs = self.render(
            "--set-string",
            "web.branding.name=Acme Hub,web.branding.title=Acme Portal,web.branding.description=Workflow Hub,web.branding.siteUrl=https://portal.acme.test,web.branding.logoUrl=/app-logo.webp,web.branding.logoLightUrl=/app-logo-light.webp,web.branding.faviconUrl=/favicon.svg,web.branding.ogImageUrl=https://cdn.acme.test/og.png,web.branding.themeColor=#123456,web.branding.assetsConfigMapName=acme-branding-assets",
        )
        env = self.env("web", docs)
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_NAME"]["value"], "Acme Hub")
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_TITLE"]["value"], "Acme Portal")
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_DESCRIPTION"]["value"], "Workflow Hub")
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_SITE_URL"]["value"], "https://portal.acme.test")
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_LOGO_URL"]["value"], "/app-logo.webp")
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_LOGO_LIGHT_URL"]["value"], "/app-logo-light.webp")
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_FAVICON_URL"]["value"], "/favicon.svg")
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_OG_IMAGE_URL"]["value"], "https://cdn.acme.test/og.png")
        self.assertEqual(env["FLOW_LIKE_WEB_BRAND_THEME_COLOR"]["value"], "#123456")
        pod = self.resource("Deployment", "web", docs)["spec"]["template"]["spec"]
        volumes = {v["name"]: v for v in pod["volumes"]}
        self.assertEqual(volumes["web-branding-assets"]["configMap"]["name"], "acme-branding-assets")
        mounts = {m["name"]: m for m in pod["containers"][0]["volumeMounts"]}
        self.assertEqual(mounts["web-branding-assets"]["mountPath"], "/etc/flow-like/branding")
        self.assertTrue(mounts["web-branding-assets"]["readOnly"])

    def test_hosted_frontend_destination_is_configurable_and_chart_managed(self):
        self.assertEqual(self.env("api")["FRONTEND_BASE_URL"]["value"], "http://localhost:3001")
        self.assertEqual(self.env("api")["FRONTEND_SHELL_URL"]["value"], "http://flow-like-web:3001/a")
        self.assertEqual(self.env("web")["FLOW_LIKE_WEB_HOSTED_API_URL"]["value"], "http://flow-like-api:8080")
        docs = self.render("--set-string", "api.frontendBaseUrl=https://app.example.test")
        self.assertEqual(self.env("api", docs)["FRONTEND_BASE_URL"]["value"], "https://app.example.test")
        error = self.render("--set-string", "api.env[0].name=FRONTEND_BASE_URL,api.env[0].value=https://other.example.test", valid=False)
        self.assertIn("api.env cannot override chart-managed FRONTEND_BASE_URL", error)

    def test_hosted_page_internal_addresses_use_service_ports_and_allow_overrides(self):
        docs = self.render("--set", "api.service.port=8181,web.service.port=3131")
        self.assertEqual(self.env("api", docs)["FRONTEND_SHELL_URL"]["value"], "http://flow-like-web:3131/a")
        self.assertEqual(self.env("web", docs)["FLOW_LIKE_WEB_HOSTED_API_URL"]["value"], "http://flow-like-api:8181")
        docs = self.render("--set-string", "api.frontendShellUrl=http://shell.internal/a,web.hostedApiUrl=http://hub.internal/prefix")
        self.assertEqual(self.env("api", docs)["FRONTEND_SHELL_URL"]["value"], "http://shell.internal/a")
        self.assertEqual(self.env("web", docs)["FLOW_LIKE_WEB_HOSTED_API_URL"]["value"], "http://hub.internal/prefix")
        error = self.render("--set-string", "api.env[0].name=FRONTEND_SHELL_URL,api.env[0].value=http://other.internal/a", valid=False)
        self.assertIn("api.env cannot override chart-managed FRONTEND_SHELL_URL", error)

    def test_hosted_page_network_policy_allows_web_and_api_to_exchange_html(self):
        api_access = self.resource("NetworkPolicy", "api-access")["spec"]["ingress"][0]
        self.assertIn("web", api_access["from"][0]["podSelector"]["matchExpressions"][0]["values"])
        web_access = self.resource("NetworkPolicy", "web-access")["spec"]["ingress"][0]
        self.assertEqual(web_access["from"][0]["podSelector"]["matchExpressions"][0]["values"], ["api"])
        policy = self.resource("NetworkPolicy", "web-hosted-pages")["spec"]
        self.assertEqual(policy["podSelector"]["matchLabels"]["app.kubernetes.io/component"], "web")
        self.assertEqual(len(policy["egress"]), 1)
        self.assertEqual(policy["egress"][0]["to"][0]["podSelector"]["matchLabels"]["app.kubernetes.io/component"], "api")
        self.assertEqual(policy["egress"][0]["ports"], [{"protocol": "TCP", "port": 8080}])

    def test_custom_hosted_api_egress_applies_only_to_the_web_server(self):
        rule = {
            "to": [{"ipBlock": {"cidr": "203.0.113.40/32"}}],
            "ports": [{"protocol": "TCP", "port": 443}],
        }
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "hosted-api.json"
            path.write_text(json.dumps({
                "api": {"enabled": False},
                "web": {"hostedApiUrl": "https://external-api.example.test"},
                "networkPolicy": {"webExtraEgress": [rule]},
            }))
            docs = self.render("-f", str(path))
        self.assertEqual(self.env("web", docs)["FLOW_LIKE_WEB_HOSTED_API_URL"]["value"], "https://external-api.example.test")
        policy = self.resource("NetworkPolicy", "web-hosted-pages", docs)["spec"]
        self.assertEqual(policy["podSelector"]["matchLabels"]["app.kubernetes.io/component"], "web")
        self.assertEqual(policy["egress"][1:], [rule])
        control = self.resource("NetworkPolicy", "control-plane-egress", docs)["spec"]
        self.assertNotIn(rule, control["egress"])

    def test_shared_origin_ingress_example_serves_frontends_from_web(self):
        text = (BASE / "helm/values.yaml").read_text()
        example = text.split("# Example with path-based routing on single host:\n", 1)[1].split("  hosts:\n", 1)[0]
        hosts = yaml.safe_load("\n".join(line.removeprefix("  # ") for line in example.splitlines()))["hosts"]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "ingress.json"
            path.write_text(json.dumps({"ingress": {"enabled": True, "hosts": hosts}}))
            docs = self.render("-f", str(path))
        ingress = next(doc for doc in docs if doc["kind"] == "Ingress" and doc["metadata"]["name"] == "flow-like")
        paths = {item["path"]: item["backend"]["service"]["name"] for item in ingress["spec"]["rules"][0]["http"]["paths"]}
        for path in ["/a", "/"]:
            self.assertEqual(paths[path], "flow-like-web")
        for path in ["/frontend", "/api", "/r", "/m"]:
            self.assertEqual(paths[path], "flow-like-api")

    def test_only_migration_init_mounts_api_token(self):
        pod = self.resource("Deployment", "api")["spec"]["template"]["spec"]
        self.assertFalse(pod["automountServiceAccountToken"])
        self.assertNotIn("migration-api-access", [v["name"] for v in pod["containers"][0]["volumeMounts"]])
        self.assertEqual(len(pod["initContainers"]), 2)
        rules = self.resource("Role", "api")["rules"]
        self.assertEqual(rules[0]["verbs"], ["get"])
        self.assertEqual(set(rules[0]["resourceNames"]), {self.job_name("db-migrate"), self.job_name("object-init")})

    def test_job_names_change_only_with_their_specs(self):
        migrate, init = self.job_name("db-migrate"), self.job_name("object-init")
        self.assertRegex(migrate, r"^flow-like-db-migrate-[0-9a-f]{10}$")
        self.assertRegex(init, r"^flow-like-object-init-[0-9a-f]{10}$")
        docs = self.render("--set", "api.image.tag=next")
        self.assertEqual((self.job_name("db-migrate", docs), self.job_name("object-init", docs)), (migrate, init))
        docs = self.render("--set", "database.migration.image.tag=next")
        self.assertNotEqual(self.job_name("db-migrate", docs), migrate)
        self.assertEqual(self.job_name("object-init", docs), init)
        self.assertEqual(self.resource("Deployment", "api", docs)["spec"]["template"]["spec"]["initContainers"][0]["env"][0]["value"], self.job_name("db-migrate", docs))
        docs = self.render("--set", "rustfs.bootstrap.resources.limits.memory=300Mi")
        self.assertEqual(self.job_name("db-migrate", docs), migrate)
        self.assertNotEqual(self.job_name("object-init", docs), init)

    def test_worker_waits_for_the_migration_job_with_its_own_read_only_role(self):
        api = self.resource("Deployment", "api")["spec"]["template"]["spec"]
        worker = self.resource("Deployment", "audit-worker")["spec"]["template"]["spec"]
        self.assertFalse(worker["automountServiceAccountToken"])
        self.assertNotIn("migration-api-access", [v["name"] for v in worker["containers"][0]["volumeMounts"]])
        self.assertEqual([c["name"] for c in worker["initContainers"]], ["wait-for-database-migration"])
        init = worker["initContainers"][0]
        self.assertEqual(init["image"], api["initContainers"][0]["image"])
        self.assertEqual(init["command"], ["bun", "/usr/local/bin/wait-for-migration.ts"])
        self.assertEqual({x["name"]: x.get("value") for x in init["env"]}["MIGRATION_JOB_NAME"], self.job_name("db-migrate"))
        self.assertEqual(init["volumeMounts"], [{"name": "migration-api-access", "mountPath": "/var/run/secrets/kubernetes.io/serviceaccount", "readOnly": True}])
        volume = next(v for v in worker["volumes"] if v["name"] == "migration-api-access")
        self.assertEqual(volume["projected"]["sources"][0]["serviceAccountToken"]["expirationSeconds"], 3600)
        role = self.resource("Role", "audit-worker")
        self.assertEqual(role["rules"], [{"apiGroups": ["batch"], "resources": ["jobs"], "resourceNames": [self.job_name("db-migrate")], "verbs": ["get"]}])
        binding = self.resource("RoleBinding", "audit-worker")
        self.assertEqual(binding["roleRef"]["name"], "flow-like-audit-worker")
        self.assertEqual(binding["subjects"], [{"kind": "ServiceAccount", "name": "flow-like-audit-worker", "namespace": "flow-like"}])
        selector = self.resource("NetworkPolicy", "kubernetes-api")["spec"]["podSelector"]["matchExpressions"][0]["values"]
        self.assertIn("audit-worker", selector)
        docs = self.render("--set", "database.migration.enabled=false")
        worker = self.resource("Deployment", "audit-worker", docs)["spec"]["template"]["spec"]
        self.assertNotIn("initContainers", worker)
        self.assertNotIn("migration-api-access", [v["name"] for v in worker["volumes"]])
        self.assertFalse(any(x["kind"] in ("Role", "RoleBinding") and x["metadata"]["name"] == "flow-like-audit-worker" for x in docs))
        self.assertNotIn("audit-worker", self.resource("NetworkPolicy", "kubernetes-api", docs)["spec"]["podSelector"]["matchExpressions"][0]["values"])

    def test_infrastructure_security_and_pvc_rollout(self):
        redis = self.resource("Deployment", "redis")
        self.assertEqual(redis["spec"]["strategy"]["type"], "Recreate")
        container = redis["spec"]["template"]["spec"]["containers"][0]
        self.assertTrue(container["securityContext"]["readOnlyRootFilesystem"])
        self.assertIn("maxmemory-policy noeviction", container["args"][0])
        self.assertNotIn("--requirepass", container["args"][0])
        for name in ["web", "queue-bridge", "object-gateway", "redis", "api"]:
            pod = self.resource("Deployment", name)["spec"]["template"]["spec"]
            self.assertFalse(pod["automountServiceAccountToken"])
        rustfs = self.resource("StatefulSet", "rustfs")
        self.assertEqual(rustfs["spec"]["replicas"], 1)

    def test_object_gateway_temp_files_use_its_writable_volume(self):
        import re
        pod = self.resource("Deployment", "object-gateway")["spec"]["template"]["spec"]
        container = pod["containers"][0]
        self.assertTrue(container["securityContext"]["readOnlyRootFilesystem"])
        writable = {volume["name"] for volume in pod["volumes"] if "emptyDir" in volume}
        mounts = [mount["mountPath"] for mount in container["volumeMounts"]
                  if mount["name"] in writable and not mount.get("readOnly", False)]
        config = self.resource("ConfigMap", "object-gateway")["data"]["nginx.conf"]
        paths = dict(re.findall(r"^\s*(\w+_temp_path)\s+([^;]+);", config, re.MULTILINE))
        self.assertEqual(set(paths), {"client_body_temp_path", "proxy_temp_path", "fastcgi_temp_path", "uwsgi_temp_path", "scgi_temp_path"})
        for path in paths.values():
            self.assertTrue(any(path.startswith(mount.rstrip("/") + "/") for mount in mounts), path)

    def test_sandbox_never_receives_static_network_grants(self):
        def selects(selector, component):
            labels = {"app.kubernetes.io/name": "flow-like", "app.kubernetes.io/instance": "flow-like", "app.kubernetes.io/component": component}
            if any(labels.get(k) != v for k, v in selector.get("matchLabels", {}).items()):
                return False
            for expr in selector.get("matchExpressions", []):
                value = labels.get(expr["key"])
                if expr["operator"] == "In" and value not in expr["values"]:
                    return False
                if expr["operator"] == "NotIn" and value in expr["values"]:
                    return False
            return True
        policies = [d for d in self.docs if d["kind"] == "NetworkPolicy" and selects(d["spec"]["podSelector"], "execution-sandbox")]
        self.assertTrue(policies)
        for policy in policies:
            self.assertFalse(policy["spec"].get("egress"))
            self.assertFalse(policy["spec"].get("ingress"))

    def test_cilium_host_denial_is_mandatory_for_isolated_mode(self):
        policy = self.resource("CiliumNetworkPolicy", "sandbox-host-deny")
        self.assertEqual(policy["spec"]["endpointSelector"]["matchLabels"]["app.kubernetes.io/component"], "execution-sandbox")
        self.assertEqual(set(policy["spec"]["egressDeny"][0]["toEntities"]), {"host", "remote-node", "kube-apiserver"})
        self.assertTrue({
            "169.254.0.0/16", "100.100.100.200/32", "168.63.129.16/32",
            "fd00:ec2::254/128", "fd00:ec2::23/128", "fd20:ce::254/128",
        } <= set(policy["spec"]["egressDeny"][1]["toCIDR"]))
        probes = self.resource("CiliumNetworkPolicy", "node-health-probes")["spec"]["ingress"][0]
        ports = {port["port"] for port in probes["toPorts"][0]["ports"]}
        self.assertTrue({"8080", "9001"} <= ports)
        docs = self.render("--set", "execution.isolationMode=trusted_shared,execution.asyncBackend=http")
        self.assertFalse(any(x["kind"] == "CiliumNetworkPolicy" for x in docs))

    def test_tool_executor_is_opt_in_gvisor_and_reachable_only_from_the_api(self):
        self.assertNotIn("EXECUTOR_TOOL_URL", self.env("api"))
        self.assertFalse(any("tool-executor" in d["metadata"]["name"] for d in self.docs))
        docs = self.render("--set", "toolExecutor.enabled=true")
        self.assertEqual(self.env("api", docs)["EXECUTOR_TOOL_URL"]["value"], "http://flow-like-tool-executor:8080")
        pod = self.resource("Deployment", "tool-executor", docs)["spec"]["template"]["spec"]
        self.assertEqual(pod["runtimeClassName"], "runsc")
        self.assertFalse(pod["automountServiceAccountToken"])
        self.assertEqual(pod["containers"][0]["image"], "example.invalid/executor@sha256:" + "b" * 64)
        self.assertTrue(pod["containers"][0]["securityContext"]["readOnlyRootFilesystem"])
        env = self.env("tool-executor", docs)
        self.assertFalse(any(("KEY" in k or "SECRET" in k or "TOKEN" in k) and k != "BACKEND_KID" for k in env))
        access = self.resource("NetworkPolicy", "tool-executor-access", docs)["spec"]["ingress"]
        self.assertEqual(len(access), 1)
        self.assertEqual(access[0]["from"][0]["podSelector"]["matchExpressions"][0]["values"], ["api"])
        for target in ["api", "object-gateway"]:
            sources = self.resource("NetworkPolicy", f"{target}-access", docs)["spec"]["ingress"][0]["from"][0]["podSelector"]["matchExpressions"][0]["values"]
            self.assertIn("tool-executor", sources)
        redis = self.resource("NetworkPolicy", "redis-access", docs)["spec"]["ingress"][0]["from"][0]["podSelector"]["matchExpressions"][0]["values"]
        self.assertNotIn("tool-executor", redis)
        internal = [rule["to"][0]["podSelector"]["matchLabels"].get("app.kubernetes.io/component", "api")
                    for rule in self.resource("NetworkPolicy", "tool-executor-egress", docs)["spec"]["egress"] if "podSelector" in rule["to"][0]]
        self.assertEqual(sorted(internal), ["api", "object-gateway"])
        deny = self.resource("CiliumNetworkPolicy", "tool-executor-host-deny", docs)["spec"]["egressDeny"]
        self.assertEqual(set(deny[0]["toEntities"]), {"host", "remote-node", "kube-apiserver"})
        shared = self.render("--set", "toolExecutor.enabled=true,execution.isolationMode=trusted_shared,execution.asyncBackend=http")
        self.assertFalse(any("tool-executor" in d["metadata"]["name"] for d in shared))

    def test_unsafe_configurations_fail(self):
        for overrides in ["networkPolicy.enabled=false", "execution.asyncBackend=kubernetes_job", "redis.auth.enabled=false", "signaling.enabled=true,signaling.replicaCount=2", "compiler.enabled=true,compiler.maxConcurrentJobs=0", "storage.provider=azure", "execution.isolationMode=trusted_shared"]:
            with self.subTest(overrides=overrides):
                self.render("--set", overrides, valid=False)

    def test_external_tls_store_and_redis(self):
        docs = self.render("--set", "rustfs.enabled=false,redis.enabled=false,redis.externalExistingSecret=external-redis", "--set", "storage.s3.publicEndpoint=https://s3.example.com,storage.s3.internalEndpoint=https://s3.internal.example.com,storage.s3.stsEndpoint=https://sts.internal.example.com")
        env = self.env("api", docs)
        self.assertEqual(env["REDIS_URL"]["valueFrom"]["secretKeyRef"]["name"], "external-redis")
        self.assertEqual(env["S3_PUBLIC_ENDPOINT"]["value"], "https://s3.example.com")
        self.assertFalse(any(x["kind"] == "StatefulSet" and x["metadata"]["name"].endswith("rustfs") for x in docs))

    def test_audit_worker_has_exclusive_signing_and_bucket_credentials(self):
        api = self.resource("Deployment", "api")["spec"]["template"]["spec"]
        worker = self.resource("Deployment", "audit-worker")["spec"]["template"]["spec"]
        self.assertNotEqual(api["serviceAccountName"], worker["serviceAccountName"])
        self.assertFalse(worker["automountServiceAccountToken"])
        self.assertNotIn("ports", worker["containers"][0])
        self.assertEqual(worker["containers"][0]["readinessProbe"]["exec"]["command"], ["/app/flow-like-audit-worker", "--health-check"])
        api_env, worker_env = self.env("api"), self.env("audit-worker")
        self.assertEqual(api_env["AUDIT_WORKER"]["value"], "off")
        self.assertFalse(any(name.startswith(("AUDIT_BUCKET", "AUDIT_SIGNING", "AUDIT_KMS", "AUDIT_VAULT")) for name in api_env))
        self.assertEqual(api_env["AUDIT_ENTRY_KEY"], worker_env["AUDIT_ENTRY_KEY"])
        self.assertNotEqual(api_env["DATABASE_URL"], worker_env["DATABASE_URL"])
        self.assertEqual(worker_env["AUDIT_BUCKET"]["value"], "flow-like-audit")
        self.assertIn("rustfs:9000", worker_env["AUDIT_BUCKET_ENDPOINT"]["value"])
        self.assertNotIn("flow-like-audit", [x["secretRef"]["name"] for x in api["containers"][0]["envFrom"]])
        self.assertEqual(worker["containers"][0]["envFrom"], [{"secretRef": {"name": "flow-like-audit"}}])
        secrets = {x["metadata"]["name"]: x["stringData"] for x in self.secrets["items"]}
        self.assertEqual(set(secrets["flow-like-audit"]), {"AUDIT_SIGNING_KEY"})
        self.assertEqual(set(secrets["flow-like-audit-bucket"]), {"AUDIT_BUCKET_ACCESS_KEY_ID", "AUDIT_BUCKET_SECRET_ACCESS_KEY"})
        self.assertNotIn(secrets["flow-like-audit-bucket"]["AUDIT_BUCKET_SECRET_ACCESS_KEY"], json.dumps(self.values))
        init = next(x for x in self.docs if x["kind"] == "Job" and x["metadata"]["labels"].get("app.kubernetes.io/component") == "object-store-init")
        container = init["spec"]["template"]["spec"]["containers"][0]
        self.assertNotIn("flow-like-audit", [x["secretRef"]["name"] for x in container["envFrom"]])
        env = {x["name"]: x for x in container["env"]}
        self.assertEqual(env["AUDIT_BUCKET_ACCESS_KEY_ID"]["valueFrom"]["secretKeyRef"]["name"], "flow-like-audit-bucket")
        self.assertEqual(env["AUDIT_BUCKET_LOCK_MODE"]["value"], "COMPLIANCE")
        self.assertEqual(env["AUDIT_BUCKET_RETENTION_YEARS"]["value"], "4")
        policy = self.resource("NetworkPolicy", "audit-worker")
        self.assertEqual(policy["spec"]["ingress"], [])
        self.assertEqual(policy["spec"]["podSelector"]["matchLabels"]["app.kubernetes.io/component"], "audit-worker")
        for override in ["audit.bucket=flow-like-logs", "audit.bucketSecret=", "audit.retentionYears=3", "audit.lockMode=legal", "audit.entrySecret=", "audit.database.existingSecret=flow-like-database", "database.migration.existingSecret=flow-like-database", "sinkServices.enabled=true"]:
            with self.subTest(override=override):
                self.render("--set", override, valid=False)

    def test_pausing_the_worker_scales_it_to_zero_and_keeps_its_configuration(self):
        docs = self.render("--set", "audit.replicaCount=0")
        self.assertEqual(self.resource("Deployment", "audit-worker", docs)["spec"]["replicas"], 0)
        self.assertEqual(self.env("audit-worker", docs), self.env("audit-worker"))
        self.assert_worker_config_is_compiled_in(docs)

    def test_disabling_worker_stops_the_deployment_without_an_api_fallback(self):
        docs = self.render("--set", "audit.worker=false")
        self.assertFalse(any(x["kind"] == "Deployment" and x["metadata"]["name"] == "flow-like-audit-worker" for x in docs))
        self.assertEqual(self.env("api", docs)["AUDIT_WORKER"]["value"], "off")
        self.assertNotIn("AUDIT_BUCKET", self.env("api", docs))

    def test_locked_storage_stays_off_without_a_bucket(self):
        for env in [self.env("api"), self.env("execution-manager"), self.job_env("object-init"), self.job_env("object-store-conformance")]:
            self.assertFalse(any(name.startswith("LOCKED_") for name in env))
        self.assertIn("location ~ ^/(flow-like-meta|flow-like-content|flow-like-logs)(/|$) {", self.resource("ConfigMap", "object-gateway")["data"]["nginx.conf"])
        docs = self.render("--set", "audit.worker=false", "--set-string", "audit.bucket=")
        conformance = self.resource("Job", "object-store-conformance", docs)["spec"]["template"]["spec"]["containers"][0]
        self.assertNotIn({"secretRef": {"name": "flow-like-rustfs-root"}}, conformance["envFrom"])

    def test_locked_bucket_reaches_only_the_api_its_bootstrap_and_the_gateways(self):
        def holders(docs):
            return {doc["metadata"]["name"] for doc in docs if doc["kind"] in ("Deployment", "StatefulSet", "Job", "Secret") and "flow-like-locked" in json.dumps(doc)}
        docs = self.render("--set", "lockedStorage.bucket=flow-like-locked")
        self.assertEqual({name: item["value"] for name, item in self.env("api", docs).items() if name.startswith("LOCKED_")}, {
            "LOCKED_BUCKET": "flow-like-locked", "LOCKED_BUCKET_ENFORCEMENT": "object", "LOCKED_BUCKET_LOCK_MODE": "COMPLIANCE",
            "LOCKED_BUCKET_RETENTION_DAYS": "3650", "LOCKED_BUCKET_MIN_RETENTION_DAYS": "1", "LOCKED_BUCKET_MAX_FILE_BYTES": "5368709120"})
        self.assertEqual({name: item["value"] for name, item in self.job_env("object-init", docs).items() if name.startswith("LOCKED_")}, {
            "LOCKED_BUCKET": "flow-like-locked", "LOCKED_BUCKET_ENFORCEMENT": "object", "LOCKED_BUCKET_LOCK_MODE": "COMPLIANCE", "LOCKED_BUCKET_RETENTION_DAYS": "3650"})
        self.assertEqual(self.env("execution-manager", docs)["LOCKED_BUCKET"]["value"], "flow-like-locked")
        self.assertEqual(self.job_env("object-store-conformance", docs)["LOCKED_BUCKET"]["value"], "flow-like-locked")
        conformance = self.resource("Job", "object-store-conformance", docs)["spec"]["template"]["spec"]["containers"][0]
        self.assertIn({"secretRef": {"name": "flow-like-rustfs-root"}}, conformance["envFrom"])
        nginx = self.resource("ConfigMap", "object-gateway", docs)["data"]["nginx.conf"]
        self.assertIn("location ~ ^/(flow-like-meta|flow-like-content|flow-like-logs|flow-like-locked)(/|$) {", nginx)
        self.assertEqual(holders(docs), {"flow-like-api", "flow-like-execution-manager", self.job_name("object-init", docs), "flow-like-object-store-conformance"})
        docs = self.render("--set", "lockedStorage.bucket=flow-like-locked,execution.isolationMode=trusted_shared,execution.asyncBackend=http")
        self.assertEqual(holders(docs), {"flow-like-api", self.job_name("object-init", docs), "flow-like-object-store-conformance"})

    def test_locked_storage_rejects_unsafe_settings(self):
        locked = "lockedStorage.bucket=flow-like-locked,"
        for overrides, problem in [
            ("lockedStorage.bucket=flow.like.locked", "without periods"),
            ("lockedStorage.bucket=Flow-Like-Locked", "without periods"),
            ("lockedStorage.bucket=flow-like-content", "separate from the metadata, content, logs and audit buckets"),
            ("lockedStorage.bucket=flow-like-audit", "separate from the metadata, content, logs and audit buckets"),
            (locked + "lockedStorage.enforcement=foo", "lockedStorage.enforcement must be object or bucket"),
            (locked + "lockedStorage.lockMode=legal", "lockedStorage.lockMode must be GOVERNANCE or COMPLIANCE"),
            (locked + "lockedStorage.retentionDays=0", "lockedStorage.retentionDays must be between 1 and 36500"),
            (locked + "lockedStorage.retentionDays=36501", "lockedStorage.retentionDays must be between 1 and 36500"),
            (locked + "lockedStorage.retentionDays=1.5", "lockedStorage.retentionDays must be a whole number"),
            (locked + "lockedStorage.minRetentionDays=3651", "lockedStorage.minRetentionDays must be between 1 and lockedStorage.retentionDays"),
            (locked + "lockedStorage.maxFileBytes=0", "lockedStorage.maxFileBytes must be a positive number of bytes"),
            ("api.env[0].name=LOCKED_BUCKET,api.env[0].value=flow-like-locked", "api.env cannot override chart-managed LOCKED_BUCKET"),
        ]:
            with self.subTest(overrides=overrides):
                self.assertIn(problem, self.render("--set", overrides, valid=False))
        docs = self.render("--set", locked + "lockedStorage.enforcement=bucket,lockedStorage.lockMode=GOVERNANCE,lockedStorage.retentionDays=30,lockedStorage.minRetentionDays=30")
        init = self.job_env("object-init", docs)
        self.assertEqual((init["LOCKED_BUCKET_ENFORCEMENT"]["value"], init["LOCKED_BUCKET_LOCK_MODE"]["value"], init["LOCKED_BUCKET_RETENTION_DAYS"]["value"]), ("bucket", "GOVERNANCE", "30"))

    def test_tls_database_separates_migration_api_and_worker_credentials(self):
        database = self.resource("StatefulSet", "cockroachdb")["spec"]["template"]["spec"]
        command = database["containers"][0]["command"]
        self.assertNotIn("--insecure", command)
        self.assertIn("--certs-dir=/cockroach/certs", command)
        self.assertEqual(database["volumes"][0]["secret"]["secretName"], "flow-like-database-node")
        api = self.resource("Deployment", "api")["spec"]["template"]["spec"]
        worker = self.resource("Deployment", "audit-worker")["spec"]["template"]["spec"]
        for pod in [api, worker]:
            volume_secrets = [x.get("secret", {}).get("secretName") for x in pod["volumes"]]
            self.assertIn("flow-like-database-ca", volume_secrets)
            self.assertNotIn("flow-like-database-init", volume_secrets)
            self.assertNotIn("flow-like-database-node", volume_secrets)
            self.assertNotIn("flow-like-database-ca-admin", volume_secrets)
        migration = next(x for x in self.docs if x["kind"] == "Job" and x["metadata"]["labels"].get("app.kubernetes.io/component") == "db-migration")
        env = {x["name"]: x for x in migration["spec"]["template"]["spec"]["containers"][0]["env"]}
        self.assertEqual(env["DATABASE_URL"]["valueFrom"]["secretKeyRef"]["name"], "flow-like-database-migration")
        self.assertEqual(env["API_DATABASE_URL"], {"name": "API_DATABASE_URL", **{k: v for k, v in self.env("api")["DATABASE_URL"].items() if k != "name"}})
        self.render("--set", "database.internal.tls.nodeSecret=", valid=False)

    def test_kms_and_vault_configuration_reaches_only_the_worker(self):
        settings = "audit.kmsKeyId=transit/audit,audit.kmsProvider=vault,audit.vaultAddress=https://vault.vault:8200,audit.vaultTokenFile=/vault/secrets/token"
        docs = self.render("--set", settings)
        worker = self.env("audit-worker", docs)
        self.assertEqual(worker["AUDIT_VAULT_ADDR"]["value"], "https://vault.vault:8200")
        self.assertEqual(worker["AUDIT_VAULT_TOKEN_FILE"]["value"], "/vault/secrets/token")
        self.assertNotIn("AUDIT_VAULT_ADDR", self.env("api", docs))
        for environment in [
            {"AUDIT_KMS_KEY_ID": "projects/p/locations/l/keyRings/r/cryptoKeys/k/cryptoKeyVersions/1"},
            {"AUDIT_KMS_KEY_ID": "alias/audit", "AUDIT_KMS_AWS_ACCESS_KEY_ID": "AKIAKMS", "AUDIT_KMS_AWS_SECRET_ACCESS_KEY": "kms-secret"},
            {"AUDIT_KMS_KEY_ID": "transit/audit", "AUDIT_VAULT_ADDR": "https://vault.vault:8200", "AUDIT_VAULT_TOKEN": "hvs.exampletoken"},
        ]:
            with self.subTest(key=environment["AUDIT_KMS_KEY_ID"]), patch.dict(os.environ, environment, clear=True):
                manifest, values = setup.generate("flow-like", "flow-like")
            data = {x["metadata"]["name"]: x["stringData"] for x in manifest["items"]}
            self.assertNotIn("AUDIT_SIGNING_KEY", data.get("flow-like-audit", {}))
            self.assertEqual(set(data["flow-like-audit-bucket"]), {"AUDIT_BUCKET_ACCESS_KEY_ID", "AUDIT_BUCKET_SECRET_ACCESS_KEY"})
            self.assertEqual(values["audit"]["kmsKeyId"], environment["AUDIT_KMS_KEY_ID"])
            self.assertNotIn("kms-secret", json.dumps(values))
            self.assertNotIn("hvs.exampletoken", json.dumps(values))
        for environment, problem in [({"AUDIT_KMS_KEY_ID": "alias/audit"}, "bundled RustFS"), ({"AUDIT_KMS_KEY_ID": "alias/audit", "AUDIT_SIGNING_KEY": "key"}, "not both"), ({"AUDIT_KMS_KEY_ID": "transit/audit", "AUDIT_VAULT_ADDR": "https://vault:8200"}, "AUDIT_VAULT_TOKEN")]:
            with self.subTest(problem=problem), patch.dict(os.environ, environment, clear=True):
                with self.assertRaisesRegex(ValueError, problem):
                    setup.generate("flow-like", "flow-like")

    def test_trusted_mode_uses_direct_http_for_async(self):
        docs = self.render("--set", "execution.isolationMode=trusted_shared,execution.asyncBackend=http")
        self.assertTrue(self.resource("Deployment", "executor-pool", docs))
        self.assertEqual(self.env("api", docs)["ASYNC_EXECUTION_BACKEND"]["value"], "http")
        self.assertFalse(any(x["metadata"]["name"] == "flow-like-queue-bridge" for x in docs))

    def test_compiler_origin_preserves_http_and_port(self):
        docs = self.render("--set", "compiler.enabled=true")
        value = self.env("compiler", docs)["COMPILER_ALLOWED_STORAGE_HOSTS"]["value"]
        self.assertIn("http://flow-like-object-gateway.flow-like.svc.cluster.local:9000", value)

    def test_setup_encodes_redis_and_keeps_secrets_out_of_values(self):
        password = 'x:@/%?# $ complex'
        with patch.dict(os.environ, {"REDIS_PASSWORD": password}, clear=True):
            manifest, values = setup.generate("flow-like", "flow-like")
        redis = next(x["stringData"] for x in manifest["items"] if x["metadata"]["name"] == "flow-like-redis")
        self.assertEqual(urllib.parse.unquote(urllib.parse.urlsplit(redis["REDIS_URL"]).password), password)
        self.assertNotIn(password, json.dumps(values))
        self.assertNotIn("BACKEND_KEY", json.dumps(values))

    def test_enabled_service_volume_mounts_resolve_at_pod_level(self):
        docs = self.render("--set", "compiler.enabled=true,signaling.enabled=true")
        for name in ["api", "compiler", "signaling", "web", "queue-bridge", "object-gateway"]:
            pod = self.resource("Deployment", name, docs)["spec"]["template"]["spec"]
            volumes = {volume["name"] for volume in pod["volumes"]}
            for container in pod["containers"]:
                self.assertIn("image", container)
                self.assertNotIn("volumes", container)
                self.assertIn("resources", container)
                for mount in container.get("volumeMounts", []):
                    self.assertIn(mount["name"], volumes)

    def test_published_tags_are_pulled_always_and_digests_pin_every_first_party_image(self):
        for name in ["api", "web", "queue-bridge"]:
            container = self.resource("Deployment", name)["spec"]["template"]["spec"]["containers"][0]
            self.assertTrue(container["image"].startswith("ghcr.io/rheosoph/flow-like-"), container["image"])
            self.assertTrue(container["image"].endswith(":dev"))
            self.assertEqual(container["imagePullPolicy"], "Always")
        api = self.resource("Deployment", "api")["spec"]["template"]["spec"]
        self.assertEqual(api["containers"][0]["image"], "ghcr.io/rheosoph/flow-like-kubernetes-api:dev")
        self.assertEqual({c["image"] for c in api["initContainers"]}, {"ghcr.io/rheosoph/flow-like-kubernetes-migration:dev"})
        env = self.env("api")
        self.assertEqual(env["K8S_EXECUTOR_IMAGE"]["value"], "ghcr.io/rheosoph/flow-like-kubernetes-executor:dev")
        self.assertEqual(env["K8S_IMAGE_PULL_SECRETS"]["value"], "")
        digest = "sha256:" + "d" * 64
        pins = ",".join(f"{key}.image.digest={digest}" for key in ["api", "audit", "web", "executor", "database.migration", "executionManager", "executionManager.queueBridge", "rustfs.bootstrap", "compiler", "query", "signaling", "executorPool", "sinkServices"])
        docs = self.render("--set-string", pins + ",global.imageRegistry=mirror.example.com/", "--set", "compiler.enabled=true,signaling.enabled=true")
        images = {c["image"] for d in docs if d["kind"] in ("Deployment", "Job") for c in d["spec"]["template"]["spec"].get("containers", []) + d["spec"]["template"]["spec"].get("initContainers", [])}
        first_party = {i for i in images if "flow-like-" in i}
        self.assertEqual(len(first_party), 10, first_party)
        for image in first_party:
            self.assertTrue(image.startswith("mirror.example.com/ghcr.io/rheosoph/flow-like-"), image)
            self.assertTrue(image.endswith("@" + digest), image)
        self.assertEqual(self.env("api", docs)["K8S_EXECUTOR_IMAGE"]["value"], "mirror.example.com/ghcr.io/rheosoph/flow-like-kubernetes-executor@" + digest)
        for bad in ("sha256:short", "md5:" + "d" * 64, "D" * 71):
            error = self.render("--set-string", f"api.image.digest={bad}", valid=False)
            self.assertIn("sha256:<64 hex characters>", error)

    def test_pull_secrets_reach_every_pod_and_the_pod_creating_controllers(self):
        docs = self.render("--set", "global.imagePullSecrets[0].name=ghcr-pull,global.imagePullSecrets[1].name=mirror-pull,sinkServices.enabled=true,audit.worker=false")
        for doc in docs:
            if doc["kind"] in ("Deployment", "Job", "StatefulSet"):
                pod = doc["spec"]["template"]["spec"]
                images = [c["image"] for c in pod.get("containers", []) + pod.get("initContainers", [])]
                if any("flow-like-" in image for image in images):
                    self.assertEqual(pod.get("imagePullSecrets"), [{"name": "ghcr-pull"}, {"name": "mirror-pull"}], doc["metadata"]["name"])
        env = self.env("api", docs)
        self.assertEqual(env["K8S_IMAGE_PULL_SECRETS"]["value"], "ghcr-pull,mirror-pull")
        self.assertEqual(env["SINK_IMAGE_PULL_SECRETS"]["value"], "ghcr-pull,mirror-pull")
        self.assertEqual(env["SINK_TRIGGER_IMAGE"]["value"], "ghcr.io/rheosoph/flow-like-kubernetes-sink-trigger:dev")
        self.assertEqual(env["SINK_SCHEDULER_PROVIDER"]["value"], "kubernetes")
        self.assertEqual(env["K8S_CONFIGMAP_NAME"]["value"], "flow-like-sink-config")
        self.assertEqual(env["K8S_SECRET_NAME"]["value"], "flow-like-sink-secrets")
        self.assertEqual(self.env("execution-manager", docs)["SANDBOX_IMAGE_PULL_SECRETS"]["value"], json.dumps([{"name": "ghcr-pull"}, {"name": "mirror-pull"}], separators=(",", ":")))
        self.assertNotIn("SINK_TRIGGER_IMAGE", self.env("api"))

    def test_production_example_mirrors_published_names_by_digest(self):
        docs = self.render("-f", str(BASE / "helm/values-production.yaml"))
        images = {c["image"] for d in docs if d["kind"] in ("Deployment", "Job") for c in d["spec"]["template"]["spec"].get("containers", []) + d["spec"]["template"]["spec"].get("initContainers", [])}
        first_party = sorted(i for i in images if "flow-like-" in i)
        self.assertTrue(first_party)
        for image in first_party:
            self.assertRegex(image, r"^registry\.example\.com/flow-like-((kubernetes|docker-compose)-[a-z-]+|audit-worker)@sha256:[0-9a-f]{64}$")
        pod = self.resource("Deployment", "api", docs)["spec"]["template"]["spec"]
        self.assertEqual(pod["imagePullSecrets"], [{"name": "registry-credentials"}])
        self.assertEqual(self.env("execution-manager", docs)["SANDBOX_IMAGE"]["value"], self.env("api", docs)["K8S_EXECUTOR_IMAGE"]["value"])

    def test_resolved_image_values_render_pinned_per_run_deployment(self):
        spec = importlib.util.spec_from_file_location("resolve_images", BASE / "scripts/resolve-images.py")
        resolver = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(resolver)
        resolved = {component: (f"ghcr.io/rheosoph/{name}", "sha256:" + format(index, "x").rjust(64, "0")) for index, (component, name) in enumerate(resolver.REPOSITORIES.items(), start=1)}
        with tempfile.NamedTemporaryFile("w", suffix=".yaml", dir=self.tmp.name, delete=False) as handle:
            json.dump(resolver.image_values(resolved, "1.2.3", pull_secrets=["ghcr-pull"], arch="arm64"), handle)
        docs = self.render("-f", handle.name)
        manager = self.resource("Deployment", "execution-manager", docs)["spec"]["template"]["spec"]
        self.assertEqual(manager["containers"][0]["image"], "ghcr.io/rheosoph/flow-like-kubernetes-execution-manager@" + resolved["execution-manager"][1])
        self.assertEqual(manager["containers"][0]["imagePullPolicy"], "IfNotPresent")
        self.assertEqual(manager["nodeSelector"], {"kubernetes.io/arch": "arm64"})
        env = self.env("execution-manager", docs)
        self.assertEqual(env["SANDBOX_IMAGE"]["value"], "ghcr.io/rheosoph/flow-like-kubernetes-executor@" + resolved["executor"][1])
        self.assertEqual(json.loads(env["SANDBOX_NODE_SELECTOR"]["value"]), {"kubernetes.io/arch": "arm64"})
        self.assertEqual(self.env("api", docs)["K8S_EXECUTOR_IMAGE"]["value"], env["SANDBOX_IMAGE"]["value"])
        self.assertEqual(self.env("api", docs)["K8S_IMAGE_PULL_SECRETS"]["value"], "ghcr-pull")
        self.assertEqual(self.resource("Deployment", "queue-bridge", docs)["spec"]["template"]["spec"]["containers"][0]["image"], "ghcr.io/rheosoph/flow-like-docker-compose-runtime@" + resolved["runtime"][1])

    def test_signaling_scales_with_redis_and_hpa_owns_replicas(self):
        docs = self.render("--set", "compiler.enabled=true,compiler.autoscaling.enabled=true,signaling.enabled=true,signaling.replicaCount=2,signaling.fanoutMode=redis")
        self.assertNotIn("replicas", self.resource("Deployment", "compiler", docs)["spec"])
        self.assertIn("REDIS_URL", self.env("signaling", docs))

if __name__ == "__main__":
    unittest.main()
