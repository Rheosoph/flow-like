use super::*;

type KubeEvent = (Method, String, String, Option<Value>);

#[derive(Default)]
struct FakeKube {
    objects: Mutex<HashMap<(String, String), Value>>,
    events: Mutex<Vec<KubeEvent>>,
    refuse_termination: AtomicBool,
    fail_runner_create: AtomicBool,
}

#[async_trait]
impl KubeApi for FakeKube {
    async fn request(
        &self,
        method: Method,
        kind: &str,
        name: Option<&str>,
        body: Option<Value>,
        query: &[(&str, String)],
    ) -> transport::TransportResult<Value> {
        self.events.lock().unwrap().push((
            method.clone(),
            kind.into(),
            name.unwrap_or_default().into(),
            body.clone(),
        ));
        let mut objects = self.objects.lock().unwrap();
        if method == Method::GET {
            if let Some(name) = name {
                return objects
                    .get(&(kind.into(), name.into()))
                    .cloned()
                    .ok_or(TransportError::Status(404));
            }
            let selector = query
                .iter()
                .find(|(key, _)| *key == "labelSelector")
                .map(|(_, value)| value.as_str())
                .unwrap_or_default();
            let values = objects
                .iter()
                .filter(|((stored, _), value)| {
                    stored == kind
                        && selector
                            .split(',')
                            .filter(|part| !part.is_empty())
                            .all(|part| {
                                if let Some((key, expected)) = part.split_once('=') {
                                    value["metadata"]["labels"][key] == expected
                                } else {
                                    value["metadata"]["labels"].get(part).is_some()
                                }
                            })
                })
                .map(|(_, value)| value.clone())
                .collect::<Vec<_>>();
            return Ok(json!({"items":values,"metadata":{}}));
        }
        if method == Method::POST {
            let mut value = body.unwrap();
            let name = value["metadata"]["name"].as_str().unwrap().to_owned();
            if self.fail_runner_create.load(Ordering::Relaxed)
                && kind == "pods"
                && name.ends_with("-runner")
            {
                return Err(TransportError::Status(500));
            }
            if objects.contains_key(&(kind.into(), name.clone())) {
                return Err(TransportError::Status(409));
            }
            value["metadata"]["uid"] = format!("{name}-uid").into();
            if kind == "pods" && value.get("status").is_none() {
                value["status"] = json!({"phase":"Running","podIP":"10.0.0.2","startTime":"2026-01-01T00:00:00Z","conditions":[{"type":"Ready","status":"True"}]});
            }
            objects.insert((kind.into(), name), value.clone());
            return Ok(value);
        }
        let key = (kind.into(), name.unwrap().into());
        if method == Method::DELETE {
            objects.remove(&key);
            return Ok(json!({}));
        }
        if method == Method::PATCH {
            let value = objects.get_mut(&key).ok_or(TransportError::Status(404))?;
            let body = body.unwrap();
            if let Some(metadata) = body["metadata"].as_object() {
                for (key, data) in metadata {
                    if !value["metadata"][key].is_object() {
                        value["metadata"][key] = json!({});
                    }
                    value["metadata"][key]
                        .as_object_mut()
                        .unwrap()
                        .extend(data.as_object().unwrap().clone());
                }
            }
            if body.get("spec").is_some()
                && body.get("metadata").is_none()
                && !self.refuse_termination.load(Ordering::Relaxed)
            {
                value["status"]["phase"] = "Failed".into();
            }
            return Ok(value.clone());
        }
        panic!("unexpected request");
    }
}

#[derive(Default)]
struct FakeClaims {
    values: Mutex<HashMap<String, String>>,
    ambiguous: AtomicBool,
}
#[async_trait]
impl ClaimStore for FakeClaims {
    async fn ping(&self) -> transport::TransportResult<()> {
        Ok(())
    }
    async fn claim(&self, run_id: &str, slot_id: &str) -> transport::TransportResult<bool> {
        let mut values = self.values.lock().unwrap();
        let added = if values.contains_key(run_id) {
            false
        } else {
            values.insert(run_id.into(), slot_id.into());
            true
        };
        if self.ambiguous.load(Ordering::Relaxed) {
            Err(TransportError::Unavailable)
        } else {
            Ok(added)
        }
    }
    async fn slot(&self, run_id: &str) -> transport::TransportResult<Option<String>> {
        Ok(self.values.lock().unwrap().get(run_id).cloned())
    }
}

fn config() -> Config {
    Config {
        common: Arc::new(CommonConfig {
            token: "t".repeat(64),
            callback_url: "http://api:8080".into(),
            object_store_url: "http://objects:9000".into(),
            allowed_https_hosts: vec![],
            buckets: vec![
                "flow-like-meta".into(),
                "flow-like-content".into(),
                "flow-like-logs".into(),
            ],
            object_store_tls_gateway: false,
            channel_nats_url: None,
            backend_pub: "public-key".into(),
            capacity: 10,
            timeout: 3600,
            startup_grace: 30,
            terminal_grace: 60,
            cleanup_timeout: 30,
            warm_pool_size: 2,
            warm_create_concurrency: 2,
            warm_idle_seconds: 600,
            admission_wait: 0,
            installation: "test".into(),
        }),
        image: format!("test/runner@sha256:{}", "a".repeat(64)),
        gateway_image: format!("test/gateway@sha256:{}", "b".repeat(64)),
        namespace: "test".into(),
        pod_name: "manager".into(),
        pod_uid: "manager-uid".into(),
        memory_mb: 1024,
        cpus: 1,
        tmp_mb: 256,
        package_cache_mb: 2048,
        runs_per_slot: 1,
        run_memory_mb: 512,
        shared_memory_mb: None,
        runtime_class: "runsc".into(),
        key_id: "kid".into(),
        cpu_target: 0.85,
        lance_io_threads: 16,
        node_pressure: 0.0,
        node_selector: json!({}),
        tolerations: json!([]),
        affinity: json!({}),
        pull_secrets: json!([]),
        ca_config_map: None,
        app_name: "flow-like".into(),
        kubernetes_host: "10.0.0.1".into(),
        kubernetes_port: 443,
    }
}

fn payload(run: &str) -> Dispatch {
    serde_json::from_value(json!({"job_id":"job","run_id":run,"app_id":"app","board_id":"board","node_id":"node","user_id":"user","credentials":{},"executor_jwt":"signed-run-capability","callback_url":"http://api:8080"})).unwrap()
}

fn controller() -> (Arc<Manager>, Arc<FakeKube>, Arc<FakeClaims>) {
    controller_with(config())
}

fn shared_controller(runs: usize) -> (Arc<Manager>, Arc<FakeKube>, Arc<FakeClaims>) {
    let mut config = config();
    config.runs_per_slot = runs;
    controller_with(config)
}

fn controller_with(config: Config) -> (Arc<Manager>, Arc<FakeKube>, Arc<FakeClaims>) {
    let kube = Arc::new(FakeKube::default());
    let claims = Arc::new(FakeClaims::default());
    let manager = Manager::new(config, kube.clone(), claims.clone()).unwrap();
    manager.ready.store(true, Ordering::Release);
    (manager, kube, claims)
}

const MIB: u64 = 1024 * 1024;

fn app_payload(run: &str, app: &str, board: &str) -> Dispatch {
    let mut payload = payload(run);
    payload.app_id = app.into();
    payload.board_id = board.into();
    payload
}

#[test]
fn runner_and_gateway_have_independent_capabilities_and_security_contexts() {
    let config = config();
    let mut slot = Slot::new();
    slot.gateway_ip = "fd00::1234".into();
    let runner = config.pod(&slot, false);
    let gateway = config.pod(&slot, true);
    assert_eq!(runner["spec"]["runtimeClassName"], "runsc");
    assert!(gateway["spec"].get("runtimeClassName").is_none());
    assert_eq!(runner["spec"]["automountServiceAccountToken"], false);
    assert_eq!(gateway["spec"]["automountServiceAccountToken"], false);
    assert_eq!(runner["spec"]["dnsPolicy"], "None");
    assert_eq!(
        runner["spec"]["containers"][0]["command"],
        json!(["/app/execution-slot"])
    );
    let env = runner["spec"]["containers"][0]["env"].as_array().unwrap();
    let variable = |name: &str| {
        env.iter()
            .find(|item| item["name"] == name)
            .map(|item| item["value"].clone())
    };
    assert_eq!(
        variable("SLOT_GATEWAY_ENDPOINT"),
        Some(json!("[\"fd00::1234\",3128]"))
    );
    assert_eq!(variable("SLOT_RUNS"), Some(json!("1")));
    assert!(variable("HTTP_PROXY").is_none());
    assert!(variable("SLOT_RUN_MEMORY_MB").is_none());
    assert_eq!(variable("SLOT_MEMORY_LIMIT_MB"), Some(json!("1024")));
    assert_eq!(
        runner["spec"]["containers"][0]["resources"]["limits"]["memory"],
        "1024Mi"
    );
    assert_eq!(
        runner["spec"]["containers"][0]["resources"]["requests"]["cpu"],
        "100m"
    );
    assert!(
        runner["spec"]["containers"][0]["volumeMounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|mount| mount["mountPath"] == "/run/flow-like")
    );
    for secret in [
        "GATEWAY_TOKEN",
        "BACKEND_KEY",
        "REDIS_URL",
        "AWS_SECRET_ACCESS_KEY",
        "EXECUTION_MANAGER_TOKEN",
    ] {
        assert!(!env.iter().any(|item| item["name"] == secret));
    }
    assert_eq!(
        runner["spec"]["containers"][0]["securityContext"]["capabilities"]["drop"],
        json!(["ALL"])
    );
    assert!(runner["spec"]["activeDeadlineSeconds"].as_u64().unwrap() >= 3600 + 600);
}

#[test]
fn runner_site_trust_preserves_public_roots_without_mounting_secrets() {
    let mut config = config();
    let slot = Slot::new();
    assert!(
        !config.pod(&slot, false)["spec"]["volumes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|volume| volume["name"] == "site-trust")
    );
    config.ca_config_map = Some("flow-like-trust".into());
    let runner = config.pod(&slot, false);
    let spec = &runner["spec"];
    let trust = &spec["volumes"][1];
    assert_eq!(trust["configMap"]["name"], "flow-like-trust");
    assert_eq!(trust["configMap"]["items"][0]["key"], "ca-bundle.crt");
    assert!(trust.get("secret").is_none());
    assert!(trust.get("hostPath").is_none());
    assert_eq!(spec["containers"][0]["volumeMounts"][1]["readOnly"], true);
    let env = spec["containers"][0]["env"].as_array().unwrap();
    assert!(env.iter().any(|entry| entry["name"] == "SSL_CERT_FILE"
        && entry["value"] == "/etc/flow-like/trust/ca-bundle.crt"));
    assert!(
        env.iter()
            .any(|entry| entry["name"] == "NODE_EXTRA_CA_CERTS"
                && entry["value"] == "/etc/flow-like/trust/ca.crt")
    );
    assert_eq!(
        config.pod(&slot, true)["spec"]["volumes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(spec["automountServiceAccountToken"], false);
    assert_eq!(spec["dnsPolicy"], "None");
}

#[test]
fn runner_policy_grants_only_its_paired_gateway() {
    let config = config();
    let slot = Slot::new();
    let policy = config.policy(&slot, false);
    assert_eq!(policy["spec"]["policyTypes"], json!(["Ingress", "Egress"]));
    assert_eq!(policy["spec"]["egress"].as_array().unwrap().len(), 1);
    assert_eq!(
        policy["spec"]["egress"][0]["to"][0]["podSelector"]["matchLabels"][SLOT],
        slot.name
    );
    assert_eq!(policy["spec"]["egress"][0]["ports"][0]["port"], 3128);
    let gateway = config.policy(&slot, true);
    assert_eq!(gateway["spec"]["ingress"][0]["ports"][0]["port"], 9001);
    assert_eq!(
        gateway["spec"]["ingress"][1]["from"][0]["podSelector"]["matchLabels"][SLOT],
        slot.name
    );
}

#[tokio::test]
async fn both_policies_precede_any_pod_creation_and_cleanup_preserves_them_until_termination() {
    let (manager, kube, _) = controller();
    let slot = manager.create_slot().await.unwrap();
    let events = kube.events.lock().unwrap().clone();
    assert_eq!(
        (&events[0].0, events[0].1.as_str()),
        (&Method::POST, "networkpolicies")
    );
    assert_eq!(
        (&events[1].0, events[1].1.as_str()),
        (&Method::POST, "networkpolicies")
    );
    manager.discard(&slot).await.unwrap();
    let count = {
        let events = kube.events.lock().unwrap();
        let deletes = events
            .iter()
            .filter(|(method, _, _, _)| *method == Method::DELETE)
            .collect::<Vec<_>>();
        assert!(deletes[0].2.ends_with("-runner"));
        assert!(deletes[1].2.ends_with("-gateway"));
        assert_eq!(deletes[2].1, "networkpolicies");
        events.len()
    };
    manager.discard(&slot).await.unwrap();
    assert_eq!(kube.events.lock().unwrap().len(), count);
}

#[tokio::test]
async fn partial_creation_removes_gateway_and_policies() {
    let (manager, kube, _) = controller();
    kube.fail_runner_create.store(true, Ordering::Release);
    assert!(manager.create_slot().await.is_err());
    assert!(kube.objects.lock().unwrap().is_empty());
}

#[tokio::test]
async fn no_force_deletion_or_policy_removal_without_kubelet_confirmation() {
    let (manager, kube, _) = controller();
    let slot = manager.create_slot().await.unwrap();
    kube.refuse_termination.store(true, Ordering::Release);
    let pod = kube
        .get("pods", &format!("{}-runner", slot.name))
        .await
        .unwrap()
        .unwrap();
    assert!(manager.finish_pod(pod, Instant::now()).await.is_err());
    assert!(
        !kube
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _, _, _)| *method == Method::DELETE)
    );
    assert!(
        kube.get("networkpolicies", &slot.name)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn cancellation_marker_precedes_termination_and_survives_manager_ownership() {
    let (manager, kube, _) = controller();
    let slot = manager.create_slot().await.unwrap();
    for suffix in ["-runner", "-gateway"] {
        kube.request(
            Method::PATCH,
            "pods",
            Some(&format!("{}{suffix}", slot.name)),
            Some(manager.config.bind("run", now() + 3600.0, now())),
            &[],
        )
        .await
        .unwrap();
    }
    kube.events.lock().unwrap().clear();
    let answer = manager.cancel("run").await.unwrap();
    assert_eq!(answer["terminated"], true);
    {
        let events = kube.events.lock().unwrap();
        assert_eq!(events[0].0, Method::POST);
        assert_eq!(events[0].1, "configmaps");
    }
    let marker = kube
        .get("configmaps", &manager.config.marker_name("run"))
        .await
        .unwrap()
        .unwrap();
    assert!(marker["metadata"].get("ownerReferences").is_none());
    assert!(!expired_object(&marker));
}

#[tokio::test]
async fn concurrent_reservations_assign_each_slot_once_without_pod_mutations() {
    let (manager, kube, _) = controller();
    manager
        .state
        .lock()
        .unwrap()
        .warm
        .push_back(Arc::new(Slot::new()));
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..32 {
        let manager = manager.clone();
        tasks.spawn(async move { manager.reserve(&payload(&format!("run-{i}"))).await });
    }
    let mut reserved = Vec::new();
    while let Some(result) = tasks.join_next().await {
        if let Ok(reservation) = result.unwrap() {
            reserved.push(reservation);
        }
    }
    assert_eq!(reserved.len(), 1);
    assert!(kube.events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn two_manager_replicas_cannot_assign_the_same_run() {
    let (first, kube, claims) = controller();
    let second = Manager::new(config(), kube, claims).unwrap();
    second.ready.store(true, Ordering::Release);
    for manager in [&first, &second] {
        manager
            .state
            .lock()
            .unwrap()
            .warm
            .push_back(Arc::new(Slot::new()));
    }
    let dispatch = payload("same-run");
    let (one, two) = tokio::join!(first.reserve(&dispatch), second.reserve(&dispatch));
    assert_ne!(one.is_ok(), two.is_ok());
    assert_eq!(
        first.state.lock().unwrap().active.len() + second.state.lock().unwrap().active.len(),
        1
    );
    assert_eq!(
        first.state.lock().unwrap().warm.len() + second.state.lock().unwrap().warm.len(),
        1
    );
}

#[tokio::test]
async fn ambiguous_claim_preserves_tombstone_and_only_returns_pristine_slot() {
    let (manager, _, claims) = controller();
    manager
        .state
        .lock()
        .unwrap()
        .warm
        .push_back(Arc::new(Slot::new()));
    claims.ambiguous.store(true, Ordering::Release);
    assert!(matches!(
        manager.reserve(&payload("run")).await,
        Err(Error::Internal(_))
    ));
    assert!(claims.values.lock().unwrap().contains_key("run"));
    assert_eq!(manager.state.lock().unwrap().warm.len(), 1);
    assert!(manager.state.lock().unwrap().active.is_empty());
    claims.ambiguous.store(false, Ordering::Release);
    assert!(matches!(
        manager.reserve(&payload("run")).await,
        Err(Error::Cancelled)
    ));
}

#[tokio::test]
async fn expired_slots_are_skipped_even_if_preparation_completed_out_of_order() {
    let (manager, _, _) = controller();
    let mut old = Slot::new();
    old.born -= 1000.0;
    let fresh = Arc::new(Slot::new());
    manager
        .state
        .lock()
        .unwrap()
        .warm
        .extend([Arc::new(old), fresh.clone()]);
    let _reservation = manager.reserve(&payload("run")).await.unwrap();
    assert!(
        manager
            .state
            .lock()
            .unwrap()
            .active
            .contains_key(&fresh.name)
    );
    assert!(matches!(
        manager.reserve(&payload("next-run")).await,
        Err(Error::NoCapacity)
    ));
}

fn waiting_controller(wait: u64, runs: usize) -> (Arc<Manager>, Arc<FakeKube>, Arc<FakeClaims>) {
    let mut config = config();
    config.runs_per_slot = runs;
    let common = Arc::make_mut(&mut config.common);
    common.admission_wait = wait;
    common.warm_pool_size = 1;
    controller_with(config)
}

async fn reserve_all(manager: &Arc<Manager>, runs: usize) -> Vec<Box<dyn Reservation>> {
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..runs {
        let manager = manager.clone();
        tasks.spawn(async move { manager.reserve(&payload(&format!("run-{i}"))).await });
    }
    let mut reserved = Vec::new();
    while let Some(result) = tasks.join_next().await {
        reserved.push(result.unwrap().unwrap());
    }
    reserved
}

#[tokio::test]
async fn waiting_runs_get_slots_started_for_them_beyond_the_warm_reserve() {
    let (manager, _, _) = waiting_controller(30, 1);
    tokio::spawn(manager.clone().refill());
    let _reserved = reserve_all(&manager, 4).await;
    {
        let state = manager.state.lock().unwrap();
        assert_eq!(state.active.len(), 4);
        assert_eq!(state.waiting_runs(), 0);
    }
    manager.stopping.cancel();
}

#[tokio::test]
async fn a_manager_without_a_warm_reserve_starts_slots_only_for_waiting_runs() {
    let mut config = config();
    let common = Arc::make_mut(&mut config.common);
    common.admission_wait = 30;
    common.warm_pool_size = 0;
    let (manager, kube, _) = controller_with(config);
    tokio::spawn(manager.clone().refill());
    tokio::time::sleep(Duration::from_millis(300)).await;
    {
        let state = manager.state.lock().unwrap();
        assert_eq!(state.warm.len() + state.creating, 0);
    }
    assert!(kube.objects.lock().unwrap().is_empty());
    let _reserved = reserve_all(&manager, 2).await;
    assert_eq!(manager.state.lock().unwrap().active.len(), 2);
    manager.stopping.cancel();
}

#[tokio::test]
async fn waiting_runs_of_one_app_ask_for_as_many_shared_slots_as_they_fill() {
    let (manager, _, _) = waiting_controller(30, 4);
    tokio::spawn(manager.clone().refill());
    let _reserved = reserve_all(&manager, 8).await;
    {
        let state = manager.state.lock().unwrap();
        assert_eq!(state.active.len(), 2);
        assert!(state.active.len() + state.warm.len() + state.creating <= 3);
        assert_eq!(state.demanded_slots(|_| 4), 0);
    }
    manager.stopping.cancel();
}

#[test]
fn shared_slot_pods_size_the_gateway_by_runs_and_carry_the_operators_affinity() {
    let mut shared = config();
    shared.runs_per_slot = 8;
    shared.affinity = json!({"nodeAffinity":{"preferredDuringSchedulingIgnoredDuringExecution":[{"weight":30,"preference":{"matchExpressions":[{"key":"flow-like.io/dedicated","operator":"DoesNotExist"}]}}]}});
    let slot = Slot::new();
    let env = |pod: &Value, name: &str| {
        pod["spec"]["containers"][0]["env"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == name)
            .map(|item| item["value"].clone())
    };
    let (runner, gateway) = (shared.pod(&slot, false), shared.pod(&slot, true));
    assert_eq!(env(&gateway, "GATEWAY_CONNECTIONS"), Some(json!("256")));
    assert_eq!(
        gateway["spec"]["containers"][0]["resources"]["limits"]["memory"],
        "160Mi"
    );
    assert_eq!(env(&runner, "LANCE_IO_THREADS"), Some(json!("16")));
    assert_eq!(runner["spec"]["affinity"], shared.affinity);
    assert_eq!(gateway["spec"]["affinity"], shared.affinity);
    shared.lance_io_threads = 0;
    assert!(env(&shared.pod(&slot, false), "LANCE_IO_THREADS").is_none());
    let single = config();
    assert_eq!(
        env(&single.pod(&slot, true), "GATEWAY_CONNECTIONS"),
        Some(json!("64"))
    );
    let runner = single.pod(&slot, false);
    assert!(env(&runner, "LANCE_IO_THREADS").is_none());
    assert!(runner["spec"].get("affinity").is_none());
}

#[tokio::test]
async fn a_slot_seats_a_run_only_while_the_expected_cost_fits_and_prefers_the_busiest() {
    let (manager, _, _) = shared_controller(4);
    let cost = |cpu: f64| Cost {
        cpu,
        memory: 64.0 * MIB as f64,
    };
    let (busy, quiet) = (Arc::new(Slot::new()), Arc::new(Slot::new()));
    for slot in [&busy, &quiet] {
        manager
            .state
            .lock()
            .unwrap()
            .active
            .insert(slot.name.clone(), slot.clone());
    }
    busy.admit(&app_payload("run-a", "app", "board"), cost(0.5));
    quiet.admit(&app_payload("run-b", "app", "board"), cost(0.3));
    let state = manager.state.lock().unwrap();
    let next = app_payload("run-c", "app", "board");
    let chosen = manager.pack(&state, &next, cost(0.2)).unwrap();
    assert_eq!(chosen.name, busy.name, "the busiest slot that fits");
    let chosen = manager.pack(&state, &next, cost(0.5)).unwrap();
    assert_eq!(chosen.name, quiet.name, "0.5 + 0.5 cores exceed 0.85");
    assert!(manager.pack(&state, &next, cost(0.6)).is_none());
    assert!(
        manager
            .pack(&state, &app_payload("run-d", "other", "board"), cost(0.1))
            .is_none(),
        "a slot never takes another app's runs"
    );
}

#[tokio::test]
async fn busy_nodes_raise_pressure_and_new_runners_prefer_the_cool_ones() {
    let mut settings = config();
    settings.runs_per_slot = 4;
    settings.node_pressure = 0.8;
    let (manager, kube, _) = controller_with(settings);
    let node = |name: &str| {
        json!({"metadata":{"name":name,"labels":{}},"spec":{},
            "status":{"allocatable":{"cpu":"4"},"conditions":[{"type":"Ready","status":"True"}]}})
    };
    let usage =
        |name: &str, cpu: &str| json!({"metadata":{"name":name,"labels":{}},"usage":{"cpu":cpu}});
    {
        let mut objects = kube.objects.lock().unwrap();
        for name in ["hot", "cool"] {
            objects.insert(("nodes".into(), name.into()), node(name));
        }
        objects.insert(
            ("nodes.metrics".into(), "hot".into()),
            usage("hot", "3900m"),
        );
        objects.insert(
            ("nodes.metrics".into(), "cool".into()),
            usage("cool", "1000m"),
        );
    }
    tokio::spawn(manager.clone().watch_nodes());
    for _ in 0..200 {
        if !manager.placement().1.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (pressure, cool) = manager.placement();
    assert!(!pressure);
    assert_eq!(
        cool.iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["cool"]
    );
    let slot = manager.create_slot().await.unwrap();
    let pod = |suffix: &str| {
        kube.objects.lock().unwrap()[&("pods".to_owned(), format!("{}-{suffix}", slot.name))]
            .clone()
    };
    let preferred = &pod("runner")["spec"]["affinity"]["nodeAffinity"]["preferredDuringSchedulingIgnoredDuringExecution"];
    assert_eq!(
        preferred[0]["preference"]["matchFields"][0]["values"][0],
        "cool"
    );
    assert!(pod("gateway")["spec"].get("affinity").is_none());
    *manager.nodes.lock().unwrap() =
        nodes::assess(&[node("hot")], &[usage("hot", "3900m")], &json!([]), 0.8).unwrap();
    assert!(manager.placement().0);
    assert!(manager.metrics().contains("executor_node_pressure 1\n"));
    manager.stopping.cancel();
}

#[test]
fn demand_rounds_up_per_app_because_a_slot_never_mixes_apps() {
    let mut state = State::default();
    state.waiting.insert("a".into(), 5);
    state.waiting.insert("b".into(), 1);
    assert_eq!(state.demanded_slots(|_| 4), 3);
    assert_eq!(state.demanded_slots(|_| 1), 6);
    assert_eq!(
        state.demanded_slots(|app| if app == "a" { 2 } else { 4 }),
        4,
        "an app whose runs cost more is offered fewer seats per slot"
    );
    state.stop_waiting("b");
    assert!(!state.waiting.contains_key("b"));
    assert_eq!(state.waiting_runs(), 5);
}

#[tokio::test]
async fn spare_warm_slots_beyond_the_reserve_retire_once_unused_for_a_while() {
    let (manager, _, _) = waiting_controller(0, 1);
    let mut old = Slot::new();
    old.born -= LINGER_SECONDS + 1.0;
    let young = [Arc::new(Slot::new()), Arc::new(Slot::new())];
    manager
        .state
        .lock()
        .unwrap()
        .warm
        .extend([Arc::new(old), young[0].clone(), young[1].clone()]);
    manager.sweep_once().await.unwrap();
    let names: Vec<_> = {
        let state = manager.state.lock().unwrap();
        state.warm.iter().map(|slot| slot.name.clone()).collect()
    };
    assert_eq!(names, [young[0].name.clone(), young[1].name.clone()]);
}

#[tokio::test]
async fn a_waiting_run_is_refused_at_its_deadline_and_stops_counting_as_demand() {
    let (manager, _, _) = waiting_controller(1, 1);
    let started = Instant::now();
    let waiter = tokio::spawn({
        let manager = manager.clone();
        async move { manager.reserve(&payload("run")).await.map(|_| ()) }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(manager.state.lock().unwrap().waiting_runs(), 1);
    assert!(matches!(waiter.await.unwrap(), Err(Error::NoCapacity)));
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!(manager.state.lock().unwrap().waiting_runs(), 0);
}

#[tokio::test]
async fn a_permit_released_before_the_deadline_admits_the_waiting_request() {
    let capacity = Arc::new(Semaphore::new(1));
    let held = capacity.clone().try_acquire_owned().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let waiter = tokio::spawn({
        let capacity = capacity.clone();
        async move { crate::acquire_until(&capacity, deadline).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(held);
    let admitted = waiter.await.unwrap();
    assert!(admitted.is_some());
    assert!(
        crate::acquire_until(&capacity, Instant::now() + Duration::from_millis(200))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn startup_deadline_bounds_headers_without_shortening_execution_stream() {
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_http_head(&mut socket).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(150)).await;
        socket.write_all(b"hello").await.unwrap();
    });
    let request = Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://{address}/"));
    let response = send_with_header_deadline(request, Duration::from_millis(100))
        .await
        .unwrap();
    assert_eq!(response.bytes().await.unwrap(), "hello");
    server.await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_http_head(&mut socket).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
    });
    let request = Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://{address}/"));
    assert!(
        matches!(send_with_header_deadline(request,Duration::from_millis(50)).await,Err(Error::Internal(message)) if message.contains("startup budget"))
    );
    server.await.unwrap();
}

async fn read_http_head(socket: &mut tokio::net::TcpStream) {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(Duration::from_secs(1), async {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            assert!(head.len() < 8192, "HTTP fixture received oversized headers");
            head.push(socket.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"GET / HTTP/1.1\r\n"));
    })
    .await
    .unwrap();
}

#[test]
fn shared_slot_pays_shared_pages_once_plus_each_run_budget() {
    let mut config = config();
    config.runs_per_slot = 4;
    let slot = Slot::new();
    let runner = config.pod(&slot, false);
    let container = &runner["spec"]["containers"][0];
    assert_eq!(container["resources"]["limits"]["memory"], "2304Mi");
    assert_eq!(container["resources"]["requests"]["memory"], "2304Mi");
    assert_eq!(container["resources"]["requests"]["cpu"], "200m");
    assert_eq!(container["resources"]["limits"]["cpu"], "1");
    let env = container["env"].as_array().unwrap();
    let variable = |name: &str| {
        env.iter()
            .find(|item| item["name"] == name)
            .map(|item| item["value"].clone())
    };
    assert_eq!(variable("SLOT_RUNS"), Some(json!("4")));
    assert_eq!(variable("SLOT_RUN_MEMORY_MB"), Some(json!("512")));
    assert_eq!(variable("SLOT_MEMORY_LIMIT_MB"), Some(json!("2304")));
    config.shared_memory_mb = Some(1536);
    let overcommitted = config.pod(&slot, false);
    assert_eq!(
        overcommitted["spec"]["containers"][0]["resources"]["limits"]["memory"],
        "1536Mi"
    );
    assert_eq!(variable("SLOT_TMP_MB"), Some(json!("256")));
    assert_eq!(
        runner["spec"]["volumes"][0]["emptyDir"]["sizeLimit"],
        "16Mi"
    );
    assert!(
        !container["volumeMounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|mount| mount["mountPath"] == "/run/flow-like")
    );
    assert_eq!(
        config.pod(&slot, true)["spec"]["containers"][0]["resources"]["limits"]["memory"],
        "144Mi",
        "128 MiB plus 1 MiB per 8 of the 4 runs' 128 connections"
    );
}

#[tokio::test]
async fn shared_slots_pack_runs_of_one_app_and_keep_apps_apart() {
    let (manager, kube, _) = shared_controller(2);
    let (first, second) = (Arc::new(Slot::new()), Arc::new(Slot::new()));
    manager
        .state
        .lock()
        .unwrap()
        .warm
        .extend([first.clone(), second.clone()]);
    let _one = manager
        .reserve(&app_payload("run-1", "app", "board"))
        .await
        .unwrap();
    let _two = manager
        .reserve(&app_payload("run-2", "app", "board"))
        .await
        .unwrap();
    assert_eq!(first.tenancy().runs.len(), 2);
    assert_eq!(manager.state.lock().unwrap().warm.len(), 1);
    let _three = manager
        .reserve(&app_payload("run-3", "app", "board"))
        .await
        .unwrap();
    assert_eq!(second.tenancy().runs.len(), 1);
    assert!(matches!(
        manager
            .reserve(&app_payload("run-4", "other", "board"))
            .await,
        Err(Error::NoCapacity)
    ));
    assert!(matches!(
        manager.reserve(&app_payload("run-3", "app", "board")).await,
        Err(Error::Cancelled)
    ));
    assert!(second.tenancy().runs.contains_key("run-3"));
    assert!(manager.metrics().contains("executor_active 3\n"));
    assert!(manager.metrics().contains("executor_active_slots 2\n"));
    assert!(kube.events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_shared_slot_that_fails_an_admission_takes_no_more_runs() {
    let (manager, _, _) = shared_controller(2);
    let slot = Arc::new(Slot::new());
    manager
        .state
        .lock()
        .unwrap()
        .active
        .insert(slot.name.clone(), slot.clone());
    let run = app_payload("run-1", "app", "board");
    slot.admit(&run, Cost::default());
    assert!(
        manager
            .execute_slot(&slot, run, Mode::Stream, EventSink::default())
            .await
            .is_err()
    );
    assert!(slot.tenancy().closed);
    assert!(
        manager
            .pack(
                &manager.state.lock().unwrap(),
                &app_payload("run-2", "app", "board"),
                Cost::default()
            )
            .is_none()
    );
}

#[tokio::test]
async fn a_fresh_slot_another_run_joined_keeps_it_when_the_first_claim_fails() {
    let (manager, _, claims) = shared_controller(2);
    let slot = Arc::new(Slot::new());
    slot.admit(&app_payload("run-b", "app", "board"), Cost::default());
    manager.state.lock().unwrap().warm.push_back(slot.clone());
    claims
        .values
        .lock()
        .unwrap()
        .insert("run-a".into(), "elsewhere".into());
    assert!(matches!(
        manager.reserve(&app_payload("run-a", "app", "board")).await,
        Err(Error::Cancelled)
    ));
    let state = manager.state.lock().unwrap();
    assert!(
        state.warm.is_empty(),
        "A slot bound to an app is never warm"
    );
    assert!(state.active.contains_key(&slot.name));
    let tenancy = slot.tenancy();
    assert!(tenancy.runs.contains_key("run-b"));
    assert!(!tenancy.runs.contains_key("run-a"));
    assert_eq!(tenancy.app.as_deref(), Some("app"));
}

#[tokio::test]
async fn memory_exhaustion_names_the_same_culprit_to_every_run() {
    let (manager, kube, _) = shared_controller(3);
    let slot = manager.create_slot().await.unwrap();
    for (run, board) in [
        ("run-a", "board-a"),
        ("run-b", "board-b"),
        ("run-c", "board-c"),
    ] {
        slot.admit(&app_payload(run, "app", board), Cost::default());
    }
    slot.observe("run-a", Some(200 * MIB), None, None);
    slot.observe("run-a", Some(300 * MIB), None, None);
    slot.observe("run-b", Some(380 * MIB), None, None);
    slot.observe("run-b", Some(380 * MIB), None, None);
    slot.observe("run-c", Some(50 * MIB), Some(60 * MIB), None);
    {
        let mut objects = kube.objects.lock().unwrap();
        let pod = objects
            .get_mut(&("pods".into(), format!("{}-runner", slot.name)))
            .unwrap();
        pod["status"]["phase"] = "Failed".into();
        pod["status"]["containerStatuses"] =
            json!([{"state":{"terminated":{"reason":"OOMKilled","exitCode":137}}}]);
    }
    let victim = manager.sandbox_failure(&slot, "run-b").await.unwrap();
    let culprit = manager.sandbox_failure(&slot, "run-a").await.unwrap();
    assert!(
        matches!(&victim, Error::Stopped(message) if message.contains("run run-a (board board-a)") && message.contains("300 MiB") && message.contains("1792 MiB")),
        "{victim}"
    );
    assert!(
        matches!(&culprit, Error::Stopped(message) if message.starts_with("This run most likely exhausted") && message.contains("2 other runs")),
        "{culprit}"
    );
    assert!(slot.tenancy().dead && slot.tenancy().closed);
    assert!(
        manager
            .metrics()
            .contains("executor_sandbox_memory_exhausted_total 1\n")
    );
}

#[tokio::test]
async fn a_sandbox_ended_for_another_reason_is_reported_as_such() {
    let (manager, kube, _) = controller();
    let slot = manager.create_slot().await.unwrap();
    slot.admit(&payload("run"), Cost::default());
    kube.objects
        .lock()
        .unwrap()
        .get_mut(&("pods".into(), format!("{}-runner", slot.name)))
        .unwrap()["status"] = json!({"phase":"Failed","reason":"DeadlineExceeded"});
    let error = manager.sandbox_failure(&slot, "run").await.unwrap();
    assert!(
        matches!(&error, Error::Stopped(message) if message.contains("(DeadlineExceeded)")),
        "{error}"
    );
}

#[test]
fn supervisor_stops_become_user_facing_reasons() {
    let (manager, _, _) = shared_controller(4);
    let budget = manager.stop_error(
        &json!({"reason":"memory_budget","memory_bytes":600 * MIB,"limit_bytes":512 * MIB}),
    );
    assert!(
        matches!(&budget, Error::Stopped(message) if message.contains("600 MiB") && message.contains("512 MiB")),
        "{budget}"
    );
    let pressure = manager.stop_error(&json!({"reason":"memory_pressure","memory_bytes":300 * MIB,"available_bytes":10 * MIB,"neighbours":1}));
    assert!(
        matches!(&pressure, Error::Stopped(message) if message.contains("protect 1 other run:") && message.contains("300 MiB")),
        "{pressure}"
    );
    assert!(matches!(
        manager.stop_error(&json!({"reason":"cancelled"})),
        Error::Cancelled
    ));
    assert_eq!(manager.state.lock().unwrap().memory_stops, 2);
}

#[tokio::test]
async fn idle_shared_slots_linger_then_close_against_packing() {
    let (manager, _, _) = shared_controller(2);
    let slot = Arc::new(Slot::new());
    manager
        .state
        .lock()
        .unwrap()
        .active
        .insert(slot.name.clone(), slot.clone());
    slot.admit(&payload("run"), Cost::default());
    assert!(manager.idle_shared_slots().is_empty());
    {
        let mut tenancy = slot.tenancy();
        tenancy.runs.clear();
        tenancy.idle_since = now();
    }
    assert!(manager.idle_shared_slots().is_empty());
    assert!(
        manager
            .pack(
                &manager.state.lock().unwrap(),
                &payload("next"),
                Cost::default()
            )
            .is_some()
    );
    slot.tenancy().idle_since = now() - LINGER_SECONDS - 1.0;
    assert_eq!(manager.idle_shared_slots().len(), 1);
    assert!(slot.tenancy().closed);
    assert!(
        manager
            .pack(
                &manager.state.lock().unwrap(),
                &payload("next"),
                Cost::default()
            )
            .is_none()
    );
}

#[tokio::test]
async fn cancelling_a_shared_run_falls_back_to_terminating_its_slot() {
    let (manager, kube, claims) = shared_controller(2);
    let slot = manager.create_slot().await.unwrap();
    assert!(claims.claim("run", &slot.name).await.unwrap());
    for suffix in ["-runner", "-gateway"] {
        kube.objects
            .lock()
            .unwrap()
            .get_mut(&("pods".into(), format!("{}{suffix}", slot.name)))
            .unwrap()["status"]["podIP"] = Value::Null;
    }
    assert_eq!(manager.cancel("run").await.unwrap()["terminated"], true);
    assert!(
        kube.get("configmaps", &manager.config.marker_name("run"))
            .await
            .unwrap()
            .is_some()
    );
    for suffix in ["-runner", "-gateway"] {
        assert!(
            kube.get("pods", &format!("{}{suffix}", slot.name))
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn cancel_through_a_claim_spares_a_pod_bound_to_another_run() {
    let (manager, kube, claims) = controller();
    let slot = manager.create_slot().await.unwrap();
    assert!(claims.claim("run", &slot.name).await.unwrap());
    for suffix in ["-runner", "-gateway"] {
        kube.request(
            Method::PATCH,
            "pods",
            Some(&format!("{}{suffix}", slot.name)),
            Some(manager.config.bind("other", now() + 60.0, now())),
            &[],
        )
        .await
        .unwrap();
    }
    assert_eq!(manager.cancel("run").await.unwrap()["terminated"], true);
    for suffix in ["-runner", "-gateway"] {
        assert!(
            kube.get("pods", &format!("{}{suffix}", slot.name))
                .await
                .unwrap()
                .is_some()
        );
    }
}
