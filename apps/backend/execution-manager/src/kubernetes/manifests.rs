use super::{Config, Slot, launch, now};
use serde_json::{Map, Value, json};

pub const INSTALLATION: &str = "app.kubernetes.io/instance";
pub const COMPONENT: &str = "app.kubernetes.io/component";
pub const SLOT: &str = "flow-like.io/slot";
pub const RUN: &str = "flow-like.io/run";
pub const MANAGER: &str = "flow-like.io/manager";
pub const DEADLINE: &str = "flow-like.io/deadline";
const RUN_SOCKET: &str = "/run/flow-like";
/// Connections a run of a shared slot keeps open through the gateway at most:
/// Lance's reads, the object store, callbacks and the model providers.
const RUN_GATEWAY_CONNECTIONS: usize = 32;
const GATEWAY_CONNECTIONS: (usize, usize) = (64, 1024);

impl Config {
    pub(super) fn labels(&self, slot: Option<&Slot>, component: Option<&str>) -> Value {
        let mut labels = json!({"app.kubernetes.io/name":self.app_name, INSTALLATION:self.common.installation, MANAGER:self.pod_uid});
        if let Some(slot) = slot {
            labels[SLOT] = slot.name.clone().into();
        }
        if let Some(component) = component {
            labels[COMPONENT] = component.into();
        }
        labels
    }

    fn metadata(&self, name: &str, labels: Value) -> Value {
        json!({"name":name,"labels":labels,"ownerReferences":[{"apiVersion":"v1","kind":"Pod","name":self.pod_name,"uid":self.pod_uid,"controller":true,"blockOwnerDeletion":false}]})
    }

    pub(super) fn policy(&self, slot: &Slot, gateway: bool) -> Value {
        let manager = json!({INSTALLATION:self.common.installation, COMPONENT:"execution-manager"});
        let runner = json!({INSTALLATION:self.common.installation,SLOT:slot.name,COMPONENT:"execution-sandbox"});
        let egress = json!({INSTALLATION:self.common.installation,SLOT:slot.name,COMPONENT:"execution-egress"});
        let (name, spec) = if gateway {
            (
                format!("{}-gateway", slot.name),
                json!({
                    "podSelector":{"matchLabels":self.labels(Some(slot),Some("execution-egress"))},"policyTypes":["Ingress"],
                    "ingress":[{"from":[{"podSelector":{"matchLabels":manager}}],"ports":[{"protocol":"TCP","port":9001}]},
                        {"from":[{"podSelector":{"matchLabels":runner}}],"ports":[{"protocol":"TCP","port":3128}]}]
                }),
            )
        } else {
            (
                slot.name.clone(),
                json!({
                    "podSelector":{"matchLabels":runner},"policyTypes":["Ingress","Egress"],
                    "ingress":[{"from":[{"podSelector":{"matchLabels":manager}}],"ports":[{"protocol":"TCP","port":8080}]}],
                    "egress":[{"to":[{"podSelector":{"matchLabels":egress}}],"ports":[{"protocol":"TCP","port":3128}]}]
                }),
            )
        };
        json!({"apiVersion":"networking.k8s.io/v1","kind":"NetworkPolicy","metadata":self.metadata(&name,self.labels(Some(slot),None)),"spec":spec})
    }

    pub(super) fn pod(&self, slot: &Slot, gateway: bool) -> Value {
        let common = &self.common;
        let mut env = Map::new();
        env.insert(
            "EXECUTION_TIMEOUT_SECONDS".into(),
            (if gateway {
                self.execution_budget()
            } else {
                common.timeout
            })
            .to_string()
            .into(),
        );
        if gateway {
            env.insert("GATEWAY_TOKEN".into(), slot.gateway_token.clone().into());
            env.insert(
                "GATEWAY_CONNECTIONS".into(),
                self.gateway_connections().to_string().into(),
            );
        } else {
            env.insert(
                "SLOT_MEMORY_LIMIT_MB".into(),
                self.slot_memory_mb().to_string().into(),
            );
            if self.shared() {
                env.insert(
                    "SLOT_RUN_MEMORY_MB".into(),
                    self.run_memory_mb.to_string().into(),
                );
                if self.lance_io_threads > 0 {
                    env.insert(
                        "LANCE_IO_THREADS".into(),
                        self.lance_io_threads.to_string().into(),
                    );
                }
            }
            if self.ca_config_map.is_some() {
                for key in [
                    "SSL_CERT_FILE",
                    "REQUESTS_CA_BUNDLE",
                    "AWS_CA_BUNDLE",
                    "CURL_CA_BUNDLE",
                ] {
                    env.insert(key.into(), "/etc/flow-like/trust/ca-bundle.crt".into());
                }
                env.insert(
                    "NODE_EXTRA_CA_CERTS".into(),
                    "/etc/flow-like/trust/ca.crt".into(),
                );
            }
            // The supervisor points each executor at its own loopback relay.
            for (key, value) in [
                ("SLOT_TOKEN", slot.runner_token.clone()),
                ("SLOT_MAX_AGE_SECONDS", common.warm_idle_seconds.to_string()),
                ("SLOT_RUNS", self.runs_per_slot.to_string()),
                ("SLOT_TMP_MB", self.tmp_mb.to_string()),
                ("SLOT_PACKAGE_CACHE_MB", self.package_cache_mb.to_string()),
                ("HOME", "/tmp".into()),
                ("TMPDIR", "/tmp".into()),
                ("RUST_LOG", "warn".into()),
                ("BACKEND_PUB", common.backend_pub.clone()),
                ("BACKEND_KID", self.key_id.clone()),
                ("API_URL", format!("{}/api/v1", common.callback_url)),
                ("EXECUTOR_REQUIRE_DISPATCH_BINDING", "true".into()),
                (
                    "SLOT_DENIED_ENDPOINT",
                    json!([self.kubernetes_host, self.kubernetes_port]).to_string(),
                ),
                (
                    "SLOT_GATEWAY_ENDPOINT",
                    json!([slot.gateway_ip, 3128]).to_string(),
                ),
            ] {
                env.insert(key.into(), value.into());
            }
        }
        let mut env: Vec<Value> = env
            .into_iter()
            .map(|(key, value)| json!({"name":key,"value":value}))
            .collect();
        env.push(json!({"name":"POD_IP","valueFrom":{"fieldRef":{"fieldPath":"status.podIP"}}}));
        if !gateway {
            env.push(json!({"name":"SLOT_NODE_IP","valueFrom":{"fieldRef":{"fieldPath":"status.hostIP"}}}));
        }
        let uid = if gateway { 65532 } else { 1000 };
        let lifetime = common.warm_idle_seconds + self.execution_budget() + 240;
        let memory = format!("{}Mi", self.slot_memory_mb());
        let gateway_memory = format!("{}Mi", self.gateway_memory_mb());
        let cpu_request = self.runner_cpu_request();
        // Each run of a shared slot has its own /tmp; the Pod's holds their sockets.
        let tmp = if self.shared() && !gateway {
            "16Mi".to_owned()
        } else {
            format!("{}Mi", self.tmp_mb)
        };
        let mut spec = json!({
            "automountServiceAccountToken":false,"enableServiceLinks":false,"restartPolicy":"Never","terminationGracePeriodSeconds":5,
            "activeDeadlineSeconds":lifetime,"nodeSelector":self.node_selector,"tolerations":self.tolerations,"imagePullSecrets":self.pull_secrets,
            "securityContext":{"fsGroup":uid},"volumes":[{"name":"tmp","emptyDir":{"medium":"Memory","sizeLimit":tmp}}],
            "containers":[{
                "name":if gateway {"gateway"} else {"runner"},"image":if gateway {&self.gateway_image} else {&self.image},"imagePullPolicy":"IfNotPresent",
                "command":if gateway {vec!["/app/execution-gateway","--tcp"]} else {vec!["/app/execution-slot"]},"env":env,
                "securityContext":{"runAsNonRoot":true,"runAsUser":uid,"runAsGroup":uid,"allowPrivilegeEscalation":false,"readOnlyRootFilesystem":true,
                    "capabilities":{"drop":["ALL"]},"seccompProfile":{"type":"RuntimeDefault"}},
                "resources":{"requests":{"cpu":if gateway {"50m"} else {cpu_request.as_str()},"memory":if gateway {"32Mi"} else {memory.as_str()}},
                    "limits":{"cpu":if gateway {"500m".to_owned()} else {self.cpus.to_string()},"memory":if gateway {gateway_memory.as_str()} else {memory.as_str()}}},
                "volumeMounts":[{"name":"tmp","mountPath":"/tmp"}],
                "readinessProbe":{"httpGet":{"path":if gateway {"/health"} else {"/ready"},"port":if gateway {9001} else {8080}},"periodSeconds":1,"timeoutSeconds":1,"failureThreshold":3}
            }]
        });
        if self
            .affinity
            .as_object()
            .is_some_and(|affinity| !affinity.is_empty())
        {
            spec["affinity"] = self.affinity.clone();
        }
        if !gateway {
            if let Some(name) = &self.ca_config_map {
                spec["volumes"]
                    .as_array_mut()
                    .expect("pod volumes")
                    .push(json!({
                        "name":"site-trust", "configMap":{"name":name,"items":[
                            {"key":"ca-bundle.crt","path":"ca-bundle.crt"},
                            {"key":"ca.crt","path":"ca.crt"}
                        ]}
                    }));
                spec["containers"][0]["volumeMounts"]
                    .as_array_mut()
                    .expect("runner mounts")
                    .push(json!({
                        "name":"site-trust","mountPath":"/etc/flow-like/trust","readOnly":true
                    }));
            }
            if !self.shared() {
                spec["volumes"].as_array_mut().expect("pod volumes").push(
                    json!({"name":"run-socket","emptyDir":{"medium":"Memory","sizeLimit":"1Mi"}}),
                );
                spec["containers"][0]["volumeMounts"]
                    .as_array_mut()
                    .expect("runner mounts")
                    .push(json!({"name":"run-socket","mountPath":RUN_SOCKET}));
            } else {
                // On disk, not memory: runs map package code from it. Twice the
                // supervisor's budget, because an evicted file stays allocated
                // until the runs that map it end.
                spec["volumes"].as_array_mut().expect("pod volumes").push(json!({
                    "name":"packages",
                    "emptyDir":{"sizeLimit":format!("{}Mi", self.package_cache_mb * 2)}
                }));
                spec["containers"][0]["volumeMounts"]
                    .as_array_mut()
                    .expect("runner mounts")
                    .push(json!({"name":"packages","mountPath":launch::PACKAGE_CACHE}));
            }
            spec["runtimeClassName"] = self.runtime_class.clone().into();
            spec["dnsPolicy"] = "None".into();
            spec["dnsConfig"] = json!({"nameservers":["127.0.0.1"]});
        }
        let name = format!(
            "{}-{}",
            slot.name,
            if gateway { "gateway" } else { "runner" }
        );
        let mut metadata = self.metadata(
            &name,
            self.labels(
                Some(slot),
                Some(if gateway {
                    "execution-egress"
                } else {
                    "execution-sandbox"
                }),
            ),
        );
        metadata["annotations"] =
            json!({DEADLINE:(slot.born + lifetime as f64).floor().to_string()});
        json!({"apiVersion":"v1","kind":"Pod","metadata":metadata,"spec":spec})
    }

    pub(super) fn gateway_connections(&self) -> usize {
        (self.runs_per_slot * RUN_GATEWAY_CONNECTIONS)
            .clamp(GATEWAY_CONNECTIONS.0, GATEWAY_CONNECTIONS.1)
    }

    /// Each tunnel holds two copy buffers and a parked HTTP read buffer.
    fn gateway_memory_mb(&self) -> usize {
        128 + self.gateway_connections().div_ceil(8)
    }

    pub(super) fn bind(&self, run_id: &str, deadline: f64, started: f64) -> Value {
        json!({"metadata":{"labels":{RUN:super::run_hash(run_id)},"annotations":{DEADLINE:deadline.floor().to_string(),"flow-like.io/run-id":run_id}},
            "spec":{"activeDeadlineSeconds":((deadline-started).ceil().max(1.0) as u64)}})
    }

    pub(super) fn cancellation(&self, run_id: &str) -> Value {
        json!({"apiVersion":"v1","kind":"ConfigMap","metadata":{
            "name":self.marker_name(run_id),"labels":{INSTALLATION:self.common.installation,COMPONENT:"execution-cancellation"},
            "annotations":{DEADLINE:(now() + 86400.0 + self.common.budget() as f64 + 240.0).floor().to_string()}
        }})
    }
}
