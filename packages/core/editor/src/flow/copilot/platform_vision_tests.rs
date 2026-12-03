use super::*;
use crate::flow::copilot::vision_reader::{ImageReader, MAX_IMAGES_PER_TURN, Reading};
use crate::{state::FlowLikeConfig, utils::http::HTTPClient};
use flow_like_model_provider::llm::{CompletionModelDyn, CompletionModelHandle};
use rig::{
    agent::AgentBuilder,
    completion::{CompletionError, CompletionModel, CompletionRequest, CompletionResponse},
    streaming::{RawStreamingChoice, RawStreamingToolCall, StreamingCompletionResponse},
};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Clone)]
struct TextModel {
    rounds: Arc<Mutex<VecDeque<Vec<RawStreamingChoice<()>>>>>,
    requests: Arc<Mutex<Vec<CompletionRequest>>>,
}

impl CompletionModel for TextModel {
    type Response = ();
    type StreamingResponse = ();
    type Client = ();

    fn make(_: &(), _: impl Into<String>) -> Self {
        unreachable!()
    }

    async fn completion(
        &self,
        _: CompletionRequest,
    ) -> std::result::Result<CompletionResponse<()>, CompletionError> {
        unreachable!("the platform loop streams")
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> std::result::Result<StreamingCompletionResponse<()>, CompletionError> {
        self.requests.lock().unwrap().push(request);
        let mut chunks = self
            .rounds
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected model round");
        chunks.push(RawStreamingChoice::FinalResponse(()));
        Ok(StreamingCompletionResponse::stream(Box::pin(
            futures::stream::iter(chunks.into_iter().map(Ok)),
        )))
    }
}

struct Client(TextModel);

impl CompletionClientDyn for Client {
    fn completion_model<'a>(&self, _: &str) -> Box<dyn CompletionModelDyn + 'a> {
        Box::new(self.0.clone())
    }

    fn agent<'a>(&self, _: &str) -> AgentBuilder<CompletionModelHandle<'a>> {
        unreachable!()
    }
}

struct Reader {
    available: bool,
    reads: AtomicUsize,
}

impl Reader {
    fn new(available: bool) -> Arc<Self> {
        Arc::new(Self {
            available,
            reads: AtomicUsize::new(0),
        })
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ImageReader for Reader {
    async fn available(&self) -> bool {
        self.available
    }

    async fn read(&self, image: Image) -> Result<Reading> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let DocumentSourceKind::Url(url) = image.data else {
            panic!("the test images are links");
        };
        let mut usage = LLMUsageStats::default();
        usage.record_call(
            &Usage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                ..Default::default()
            },
            "vision-model",
            "vision",
            5,
        );
        Ok(Reading {
            text: format!(
                "A tabby cat on a sofa, seen at {}.",
                url.rsplit('/').next().unwrap()
            ),
            usage,
        })
    }
}

struct ShotBridge;

#[async_trait]
impl PlatformToolBridge for ShotBridge {
    async fn call(&self, _: &str, _: Value) -> String {
        json!({
            "status": "ok",
            "apps": [],
            PLATFORM_TOOL_IMAGE_URLS_FIELD: [{"url": "https://example.com/shot.png", "media_type": "image/png"}]
        })
        .to_string()
    }
}

fn text(value: &str) -> Vec<RawStreamingChoice<()>> {
    vec![RawStreamingChoice::Message(value.into())]
}

fn list_apps_call() -> Vec<RawStreamingChoice<()>> {
    vec![RawStreamingChoice::ToolCall(RawStreamingToolCall {
        id: "call-1".into(),
        internal_call_id: "call-1".into(),
        name: "list_apps".into(),
        arguments: json!({}),
        ..RawStreamingToolCall::empty()
    })]
}

fn link(name: &str) -> ChatImage {
    ChatImage::link(format!("https://example.com/{name}"), "image/png".into())
}

struct Turn {
    answer: String,
    streamed: String,
    requests: Vec<String>,
}

async fn turn(
    vision: Option<Arc<Reader>>,
    sees_images: bool,
    images: Vec<ChatImage>,
    history: Vec<ChatMessage>,
    rounds: Vec<Vec<RawStreamingChoice<()>>>,
) -> Turn {
    let model = TextModel {
        rounds: Arc::new(Mutex::new(rounds.into())),
        requests: Arc::default(),
    };
    let tool_rounds = model.rounds.lock().unwrap().len() - 1;
    let output = Arc::new(Mutex::new(String::new()));
    let streamed = output.clone();
    let state = Arc::new(FlowLikeState::new(
        FlowLikeConfig::new(),
        HTTPClient::new_without_refetch(),
    ));
    let answer = PlatformCopilot::new(state, None)
        .with_tool_rounds(tool_rounds)
        .with_tool_specs(vec![find_global_tool_spec("list_apps").unwrap()])
        .with_vision(vision.map(|reader| Arc::new(ImageDetour::new(reader))))
        .chat_with_model(
            PlatformSurface::Orchestrator,
            "You are a bot.".into(),
            "What is in the picture?".into(),
            Some(images),
            history,
            "scripted".into(),
            &Client(model.clone()),
            None,
            ModelContext {
                sees_images,
                ..Default::default()
            },
            Arc::new(ShotBridge),
            None,
            Some(move |chunk: String| streamed.lock().unwrap().push_str(&chunk)),
        )
        .await
        .unwrap();
    let streamed = output.lock().unwrap().clone();
    let requests = model
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| serde_json::to_string(request).unwrap())
        .collect();
    Turn {
        answer,
        streamed,
        requests,
    }
}

#[tokio::test]
async fn a_text_only_model_gets_the_vision_models_description_and_the_usage_counts_the_read() {
    let reader = Reader::new(true);
    let turn = turn(
        Some(reader.clone()),
        false,
        vec![link("cat.png")],
        Vec::new(),
        vec![text("A cat.")],
    )
    .await;
    assert_eq!(turn.answer, "A cat.");
    assert_eq!(reader.reads(), 1);
    let request = &turn.requests[0];
    assert!(request.contains("A tabby cat on a sofa, seen at cat.png."));
    assert!(request.contains("as the bot's vision model describes it"));
    assert!(!request.contains("https://example.com/cat.png"));
    let usage = turn
        .streamed
        .split("<usage_stat>")
        .nth(1)
        .and_then(|rest| rest.split("</usage_stat>").next())
        .expect("the turn publishes its usage");
    let usage: Value = serde_json::from_str(usage).unwrap();
    assert_eq!(usage["step_name"], "Assistant");
    assert_eq!(usage["stats"]["usage"]["total_tokens"], 120);
    assert_eq!(usage["stats"]["calls"][0]["purpose"], "vision");
    assert_eq!(usage["stats"]["calls"][0]["model"], "vision-model");
}

#[tokio::test]
async fn a_model_that_sees_images_gets_them_and_the_vision_model_is_never_asked() {
    let reader = Reader::new(true);
    let turn = turn(
        Some(reader.clone()),
        true,
        vec![link("cat.png")],
        Vec::new(),
        vec![list_apps_call(), text("A cat.")],
    )
    .await;
    assert_eq!(reader.reads(), 0);
    assert!(turn.requests[0].contains("https://example.com/cat.png"));
    assert!(turn.requests[1].contains("https://example.com/shot.png"));
    assert!(!turn.streamed.contains("\"purpose\":\"vision\""));
}

#[tokio::test]
async fn without_a_vision_model_the_images_reach_the_model_as_before() {
    let turn = turn(
        None,
        false,
        vec![link("cat.png")],
        vec![ChatMessage {
            role: ChatRole::User,
            content: "Earlier photo".into(),
            images: Some(vec![link("dog.png")]),
        }],
        vec![list_apps_call(), text("A cat.")],
    )
    .await;
    assert!(turn.requests[0].contains("https://example.com/cat.png"));
    assert!(turn.requests[0].contains("https://example.com/dog.png"));
    assert!(turn.requests[1].contains("https://example.com/shot.png"));
    assert!(!turn.requests[0].contains("vision model"));
}

#[tokio::test]
async fn a_vision_model_this_host_cannot_run_leaves_the_images_as_they_are() {
    let reader = Reader::new(false);
    let turn = turn(
        Some(reader.clone()),
        false,
        vec![link("cat.png")],
        Vec::new(),
        vec![text("A cat.")],
    )
    .await;
    assert_eq!(reader.reads(), 0);
    assert!(turn.requests[0].contains("https://example.com/cat.png"));
}

#[tokio::test]
async fn history_and_tool_result_images_are_described_in_place_for_a_text_only_model() {
    let reader = Reader::new(true);
    let turn = turn(
        Some(reader.clone()),
        false,
        vec![link("cat.png")],
        vec![ChatMessage {
            role: ChatRole::User,
            content: "Earlier photo".into(),
            images: Some(vec![link("dog.png")]),
        }],
        vec![list_apps_call(), text("A cat and a dog.")],
    )
    .await;
    assert_eq!(reader.reads(), 3);
    assert!(turn.requests[0].contains("seen at cat.png"));
    assert!(turn.requests[0].contains("seen at dog.png"));
    assert!(!turn.requests[0].contains("https://example.com/"));
    let second = &turn.requests[1];
    assert!(second.contains("seen at shot.png"));
    assert!(!second.contains("https://example.com/shot.png"));
    let usage = turn.streamed.rsplit("<usage_stat>").next().unwrap();
    assert!(usage.contains("\"total_tokens\":360"));
}

/// A 64×64 PNG filled with red.
const RED_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x40, 0x08, 0x02, 0x00, 0x00, 0x00, 0x25, 0x0b, 0xe6,
    0x89, 0x00, 0x00, 0x00, 0x79, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0xed, 0xcf, 0x41, 0x09, 0x00,
    0x30, 0x0c, 0xc0, 0xc0, 0x8a, 0xa8, 0x7f, 0x65, 0x13, 0x33, 0x11, 0x7b, 0x1c, 0x83, 0x40, 0x04,
    0x5c, 0xe6, 0xec, 0x7e, 0xdd, 0x70, 0x41, 0x03, 0x5a, 0xd0, 0x80, 0x16, 0x34, 0xa0, 0x05, 0x0d,
    0x68, 0x41, 0x03, 0x5a, 0xd0, 0x80, 0x16, 0x34, 0xa0, 0x05, 0x0d, 0x68, 0x41, 0x03, 0x5a, 0xd0,
    0x80, 0x16, 0x34, 0xa0, 0x05, 0x0d, 0x68, 0x41, 0x03, 0x5a, 0xd0, 0x80, 0x16, 0x34, 0xa0, 0x05,
    0x0d, 0x68, 0x41, 0x03, 0x5a, 0xd0, 0x80, 0x16, 0x34, 0xa0, 0x05, 0x0d, 0x68, 0x41, 0x03, 0x5a,
    0xd0, 0x80, 0x16, 0x34, 0xa0, 0x05, 0x0d, 0x68, 0x41, 0x03, 0x5a, 0xd0, 0x80, 0x16, 0x34, 0xa0,
    0x05, 0x0d, 0x68, 0x41, 0x03, 0x5a, 0xd0, 0x80, 0x16, 0x34, 0xa0, 0x05, 0x8f, 0x5d, 0xaa, 0xc5,
    0x40, 0xf1, 0x78, 0x5a, 0xab, 0x14, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42,
    0x60, 0x82,
];

/// A signed storage link's stand-in: serves a PNG to every GET and counts them.
async fn counted_image_link() -> (String, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let url = format!(
        "http://{}/tmp/user/photo.png?X-Amz-Signature=e2e",
        listener.local_addr().unwrap()
    );
    let downloads = Arc::new(AtomicUsize::new(0));
    let counter = downloads.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut request = [0_u8; 4096];
                let _ = socket.read(&mut request).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    RED_PNG.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(RED_PNG).await;
            });
        }
    });
    (url, downloads)
}

fn claude_code_bit() -> Bit {
    Bit {
        id: "claude-code-e2e".into(),
        bit_type: BitTypes::Llm,
        parameters: serde_json::to_value(LLMParameters {
            context_length: 128_000,
            provider: ModelProvider {
                provider_name: "custom:claude-code".into(),
                model_id: Some("haiku".into()),
                version: None,
                api_surface: None,
                params: Some(std::collections::HashMap::from([(
                    "model_id".into(),
                    json!("haiku"),
                )])),
            },
            model_classification: Default::default(),
            data_classification: None,
        })
        .unwrap(),
        ..Default::default()
    }
}

/// A desktop bot turn on a Claude Code Bit with an image at a private link and no vision model,
/// through the real model factory and the installed CLI: the desktop downloads the image once
/// and the model sees it. Skips when the CLI is missing or signed out.
#[tokio::test]
async fn a_claude_code_turn_sees_an_image_the_desktop_downloads() {
    let bit = claude_code_bit();
    let provider = bit.try_to_provider().unwrap();
    if let Err(error) =
        flow_like_model_provider::llm::external::check_available(&provider, true).await
    {
        eprintln!("skipped: {error}");
        return;
    }
    let mut state = FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
    state.execution_environment = crate::flow::execution::ExecutionEnvironment::Desktop;
    let state = Arc::new(state);
    let model = state
        .model_factory
        .build(&bit, state.clone(), None, None)
        .await
        .unwrap();
    let client = model.provider().await.unwrap().into_client();
    let (url, downloads) = counted_image_link().await;
    let answer = PlatformCopilot::new(state, None)
        .with_tool_rounds(0)
        .with_tool_specs(Vec::new())
        .chat_with_model(
            PlatformSurface::Orchestrator,
            "You are a bot.".into(),
            "Which colour fills the picture? Answer with one word.".into(),
            Some(vec![ChatImage::link(url, "image/png".into())]),
            Vec::new(),
            model.default_model().await.unwrap(),
            client.as_ref(),
            None,
            ModelContext {
                window_tokens: bit.try_to_context_length(),
                sees_images: bit.is_multimodal(),
                ..Default::default()
            },
            Arc::new(ShotBridge),
            None,
            None::<fn(String)>,
        )
        .await
        .unwrap();
    assert_eq!(downloads.load(Ordering::SeqCst), 1);
    assert!(answer.to_lowercase().contains("red"), "{answer}");
}

#[tokio::test]
async fn the_vision_model_reads_at_most_its_bound_of_images_a_turn() {
    let reader = Reader::new(true);
    let images: Vec<ChatImage> = (0..MAX_IMAGES_PER_TURN + 2)
        .map(|index| link(&format!("photo-{index}.png")))
        .collect();
    let turn = turn(
        Some(reader.clone()),
        false,
        images,
        Vec::new(),
        vec![list_apps_call(), text("Many photos.")],
    )
    .await;
    assert_eq!(reader.reads(), MAX_IMAGES_PER_TURN);
    let first = &turn.requests[0];
    assert!(first.contains(&format!("seen at photo-{}.png", MAX_IMAGES_PER_TURN - 1)));
    assert!(!first.contains(&format!("seen at photo-{MAX_IMAGES_PER_TURN}.png")));
    assert!(!first.contains("https://example.com/"));
    assert_eq!(
        first
            .matches(&format!(
                "not read. The bot's vision model reads at most {MAX_IMAGES_PER_TURN} images a turn"
            ))
            .count(),
        2
    );
    assert!(turn.requests[1].contains("not read."));
    assert!(!turn.requests[1].contains("https://example.com/shot.png"));
}
