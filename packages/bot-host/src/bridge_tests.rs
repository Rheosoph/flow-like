use super::*;
use async_trait::async_trait;
use flow_like::flow::copilot::tool_grants::{GrantKey, GrantStore};
use flow_like::flow_like_model_provider::llm::ModelLogic;
use flow_like_bot_tools::{
    AppTables, Attachment, BrowserStep, Environment, FileData, FileEntry, FileMeta,
    KnowledgeEmbedder, LanguageSupport, Limits, MemorySessions, ModelRole, PageState, RunRequest,
    RunResponse, RunStatus, SandboxBackend, Scope, SecretInfo, SessionCache,
    browser::{
        BrowserBackend, Download, OpenOptions, SnapshotRequest, SnapshotView, SurfaceEvent,
        SurfaceKind, surface::queue_of,
    },
};
use flow_like_types::{Bytes, Result, anyhow, data_classification::DataClassification};
use std::sync::{Mutex, atomic::AtomicUsize};

#[derive(Default)]
struct Grants(Mutex<Vec<GrantKey>>);

#[async_trait]
impl GrantStore for Grants {
    async fn list(&self) -> Result<Vec<GrantKey>> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn put(&self, tool: &str, scope: &str) -> Result<()> {
        self.0.lock().unwrap().push(GrantKey::new(tool, scope));
        Ok(())
    }
    async fn delete(&self, _: &str, _: &str) -> Result<bool> {
        Ok(false)
    }
}

/// Records what it was asked to decide ahead of the gate; never authorizes.
#[derive(Default)]
struct Prefetches(Mutex<Vec<String>>);

#[async_trait]
impl AuthorizationInference for Prefetches {
    async fn infer(&self, _: &str, _: &Value, _: Option<&str>, _: &str) -> bool {
        false
    }

    async fn prefetch(&self, calls: &[GatedCall]) {
        self.0
            .lock()
            .unwrap()
            .extend(calls.iter().map(|call| call.tool.clone()));
    }
}

#[derive(Default)]
struct SurfaceBrowser {
    pending: Mutex<Vec<SurfaceEvent>>,
}

#[async_trait]
impl BrowserBackend for SurfaceBrowser {
    async fn open(&self, _: &str, _: &OpenOptions) -> Result<PageState> {
        Err(anyhow!("a surface drain never opens a page"))
    }
    async fn snapshot(&self, _: SnapshotRequest) -> Result<SnapshotView> {
        Err(anyhow!("a surface drain never reads the page"))
    }
    async fn act(&self, _: &BrowserStep) -> Result<PageState> {
        Err(anyhow!("a surface drain never acts"))
    }
    async fn screenshot(&self) -> Result<Vec<u8>> {
        Err(anyhow!("a surface drain never takes a screenshot"))
    }
    async fn current(&self) -> Result<Option<PageState>> {
        Ok(None)
    }
    async fn leave(&self) -> Result<()> {
        Ok(())
    }
    async fn take_downloads(&self) -> Result<Vec<Download>> {
        Ok(Vec::new())
    }
    async fn surface_events(&self) -> Result<Vec<SurfaceEvent>> {
        Ok(std::mem::take(&mut *self.pending.lock().unwrap()))
    }
    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct WarmSandbox {
    runs: AtomicUsize,
    prewarms: Mutex<Vec<(String, bool)>>,
}

#[async_trait]
impl SandboxBackend for WarmSandbox {
    fn languages(&self) -> Vec<LanguageSupport> {
        Vec::new()
    }
    async fn run(&self, _: RunRequest) -> RunResponse {
        self.runs.fetch_add(1, Ordering::SeqCst);
        RunResponse {
            status: RunStatus::Ok,
            outputs: Value::Null,
            stdout: String::new(),
            stderr: String::new(),
            error: None,
            files: Vec::new(),
            truncated: false,
            duration_ms: 0,
        }
    }
    async fn prewarm(&self, language: &str, packages: bool) -> std::result::Result<(), String> {
        self.prewarms
            .lock()
            .unwrap()
            .push((language.to_string(), packages));
        Ok(())
    }
}

struct TurnEnv {
    scope: Scope,
    limits: Limits,
    sessions: Arc<MemorySessions>,
    browser: Arc<SurfaceBrowser>,
    sandbox: Arc<WarmSandbox>,
}

#[async_trait]
impl ToolEnv for TurnEnv {
    fn environment(&self) -> Environment {
        Environment::Local
    }
    fn scope(&self) -> &Scope {
        &self.scope
    }
    fn limits(&self) -> &Limits {
        &self.limits
    }
    fn sessions(&self) -> Option<Arc<dyn SessionCache>> {
        Some(self.sessions.clone())
    }
    fn browser(&self) -> Option<Arc<dyn BrowserBackend>> {
        Some(self.browser.clone())
    }
    fn sandbox(&self) -> Option<Arc<dyn SandboxBackend>> {
        Some(self.sandbox.clone())
    }
    async fn read_file(&self, _: &str, _: &str, _: u64) -> Result<Option<FileData>> {
        Ok(None)
    }
    async fn stat_file(&self, _: &str, _: &str) -> Result<Option<FileMeta>> {
        Ok(None)
    }
    async fn list_files(&self, _: &str, _: &str, _: usize) -> Result<Vec<FileEntry>> {
        Ok(Vec::new())
    }
    async fn write_workspace(&self, _: &str, _: Bytes, _: &str) -> Result<()> {
        Err(anyhow!("no workspace in this test"))
    }
    async fn message_attachment(&self, _: u64, _: &str) -> Result<Option<Attachment>> {
        Ok(None)
    }
    async fn app_tables(&self, _: &str) -> Result<AppTables> {
        Err(anyhow!("no tables in this test"))
    }
    async fn model(&self, _: ModelRole) -> Result<Arc<dyn ModelLogic>> {
        Err(anyhow!("no model in this test"))
    }
    async fn embedder(&self) -> Result<Option<Arc<dyn KnowledgeEmbedder>>> {
        Ok(None)
    }
    async fn secret(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn secrets(&self) -> Result<Vec<SecretInfo>> {
        Ok(Vec::new())
    }
}

struct Turn {
    browser: Arc<SurfaceBrowser>,
    sandbox: Arc<WarmSandbox>,
    envs: Arc<AtomicUsize>,
    gate: Arc<ApprovalGate>,
    bridge: ToolEnvBridge,
}

fn turn(tools: &[&str]) -> Turn {
    turn_with(tools, Arc::new(Grants::default()), "turn_1")
}

fn turn_with(tools: &[&str], grants: Arc<Grants>, turn_id: &str) -> Turn {
    let browser = Arc::new(SurfaceBrowser::default());
    let sandbox = Arc::new(WarmSandbox::default());
    let sessions = Arc::new(MemorySessions::default());
    let envs = Arc::new(AtomicUsize::new(0));
    let factory: EnvFactory = {
        let (browser, sandbox, envs) = (browser.clone(), sandbox.clone(), envs.clone());
        Arc::new(move |_: bool| {
            envs.fetch_add(1, Ordering::SeqCst);
            Arc::new(TurnEnv {
                scope: Scope {
                    workspace: Some("ws".into()),
                    apps: Vec::new(),
                    storage: false,
                    data_connections: false,
                    classification: DataClassification::Internal,
                },
                limits: Limits::default(),
                sessions: sessions.clone(),
                browser: browser.clone(),
                sandbox: sandbox.clone(),
            }) as Arc<dyn ToolEnv>
        })
    };
    let gate = ApprovalGate::new(grants, turn_id);
    let bridge = ToolEnvBridge::new(
        factory,
        HostTools::only(tools),
        gate.clone(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    Turn {
        browser,
        sandbox,
        envs,
        gate,
        bridge,
    }
}

async fn prefetched(inference: &Prefetches) -> Vec<String> {
    tokio::time::sleep(Duration::from_millis(100)).await;
    inference.0.lock().unwrap().clone()
}

async fn warmed(sandbox: &WarmSandbox) -> Vec<(String, bool)> {
    for _ in 0..100 {
        if !sandbox.prewarms.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    sandbox.prewarms.lock().unwrap().clone()
}

#[tokio::test]
async fn the_drain_returns_the_browsers_changes_and_what_the_turns_calls_queued() {
    let turn = turn(&["browser_open", "browser_act"]);
    turn.browser.pending.lock().unwrap().push(SurfaceEvent::new(
        SurfaceKind::Navigated,
        "https://shop.example/cart",
    ));
    let call_env = (turn.bridge.env)(false);
    queue_of(call_env.as_ref()).push(SurfaceEvent::new(
        SurfaceKind::DownloadFinished,
        "invoice.pdf",
    ));
    assert_eq!(
        turn.bridge.drain_surface_events().await,
        [
            "browser: a download finished (invoice.pdf)",
            "browser: the page navigated to https://shop.example/cart",
        ]
    );
    assert!(turn.bridge.drain_surface_events().await.is_empty());
}

#[tokio::test]
async fn a_host_that_drives_no_surface_drains_nothing_and_builds_no_env() {
    let turn = turn(&["code_run"]);
    turn.browser.pending.lock().unwrap().push(SurfaceEvent::new(
        SurfaceKind::TabOpened,
        "https://x.example/",
    ));
    assert!(turn.bridge.drain_surface_events().await.is_empty());
    assert_eq!(turn.envs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn code_run_is_warmed_by_name_and_by_call_and_never_run() {
    let turn = turn(&["code_run"]);
    turn.bridge.prewarm("code_run").await;
    assert_eq!(warmed(&turn.sandbox).await, [("python".to_string(), false)]);
    turn.sandbox.prewarms.lock().unwrap().clear();
    turn.bridge
        .prewarm_call(
            "code_run",
            &json!({ "language": "javascript", "code": "1", "packages": [] }),
        )
        .await;
    assert_eq!(
        warmed(&turn.sandbox).await,
        [("javascript".to_string(), false)]
    );
    assert_eq!(turn.sandbox.runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unknown_tools_and_tools_this_host_does_not_run_are_left_cold() {
    let turn = turn(&["browser_open"]);
    turn.bridge.prewarm("no_such_tool").await;
    turn.bridge.prewarm("code_run").await;
    turn.bridge
        .prewarm_call("call_app_event", &json!({ "app_id": "a", "event_id": "e" }))
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(turn.envs.load(Ordering::SeqCst), 0);
    assert!(turn.sandbox.prewarms.lock().unwrap().is_empty());
    assert_eq!(turn.sandbox.runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_complete_call_that_asks_the_owner_has_its_authorization_prefetched_once() {
    let turn = turn_with(
        &["code_run", "file_list"],
        Arc::new(Grants::default()),
        "turn_prefetch",
    );
    let inference = Arc::new(Prefetches::default());
    turn.gate.set_inference(Some(inference.clone()));
    let asking = json!({ "language": "ruby", "code": "1", "network_hosts": ["example.com"] });
    turn.bridge.prewarm_call("code_run", &asking).await;
    turn.bridge.prewarm_call("code_run", &asking).await;
    turn.bridge.prewarm_call("file_list", &json!({})).await;
    turn.bridge.prewarm("code_run").await;
    assert_eq!(prefetched(&inference).await, ["code_run"]);
    assert!(turn.gate.parked().is_none());
    assert_eq!(turn.sandbox.runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_call_a_grant_of_the_bot_may_answer_is_not_prefetched() {
    let grants = Arc::new(Grants::default());
    grants.put("code_run", "host:example.com").await.unwrap();
    let turn = turn_with(&["code_run"], grants, "turn_granted");
    let inference = Arc::new(Prefetches::default());
    turn.gate.set_inference(Some(inference.clone()));
    turn.bridge
        .prewarm_call(
            "code_run",
            &json!({ "language": "ruby", "code": "1", "network_hosts": ["example.com"] }),
        )
        .await;
    assert!(prefetched(&inference).await.is_empty());
}
