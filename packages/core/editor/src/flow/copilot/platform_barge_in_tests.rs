use super::*;
use crate::{state::FlowLikeConfig, utils::http::HTTPClient};
use flow_like_model_provider::llm::{CompletionModelDyn, CompletionModelHandle};
use rig::{
    agent::AgentBuilder,
    completion::{CompletionError, CompletionModel, CompletionRequest, CompletionResponse},
    streaming::{RawStreamingChoice, StreamingCompletionResponse},
};
use std::{
    pin::Pin,
    sync::Mutex,
    task::{Context, Poll},
    time::Instant,
};

#[derive(Default)]
struct Times {
    cancelled: Mutex<Option<Instant>>,
    dropped: Mutex<Option<Instant>>,
}

struct DropsStream(Arc<Times>);

impl Drop for DropsStream {
    fn drop(&mut self) {
        self.0
            .dropped
            .lock()
            .unwrap()
            .get_or_insert_with(Instant::now);
    }
}

/// Speaks one word and then never ends, like a provider still generating.
struct Hanging {
    first: Option<RawStreamingChoice<()>>,
    _drops: DropsStream,
}

impl futures::Stream for Hanging {
    type Item = std::result::Result<RawStreamingChoice<()>, CompletionError>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.first.take() {
            Some(choice) => Poll::Ready(Some(Ok(choice))),
            None => Poll::Pending,
        }
    }
}

#[derive(Clone)]
struct HangingModel(Arc<Times>);

impl CompletionModel for HangingModel {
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
        _: CompletionRequest,
    ) -> std::result::Result<StreamingCompletionResponse<()>, CompletionError> {
        Ok(StreamingCompletionResponse::stream(Box::pin(Hanging {
            first: Some(RawStreamingChoice::Message("One moment".into())),
            _drops: DropsStream(self.0.clone()),
        })))
    }
}

struct Client(HangingModel);

impl CompletionClientDyn for Client {
    fn completion_model<'a>(&self, _: &str) -> Box<dyn CompletionModelDyn + 'a> {
        Box::new(self.0.clone())
    }

    fn agent<'a>(&self, _: &str) -> AgentBuilder<CompletionModelHandle<'a>> {
        unreachable!()
    }
}

/// The person talks over the bot 150 ms into its reply.
struct BargeIn {
    times: Arc<Times>,
    started: Instant,
}

#[async_trait]
impl PlatformToolBridge for BargeIn {
    async fn call(&self, _: &str, _: Value) -> String {
        unreachable!("the reply calls no tool")
    }

    async fn is_cancelled(&self) -> bool {
        if self.started.elapsed() < Duration::from_millis(150) {
            return false;
        }
        self.times
            .cancelled
            .lock()
            .unwrap()
            .get_or_insert_with(Instant::now);
        true
    }
}

#[tokio::test]
async fn a_cancelled_call_turn_drops_the_model_stream_within_the_poll_interval() {
    let times = Arc::new(Times::default());
    let state = Arc::new(FlowLikeState::new(
        FlowLikeConfig::new(),
        HTTPClient::new_without_refetch(),
    ));
    let spoken = Arc::new(Mutex::new(String::new()));
    let heard = spoken.clone();
    let result = PlatformCopilot::new(state, None)
        .chat_with_client(
            PlatformSurface::Orchestrator,
            "Answer as Joerg.".into(),
            "Hello?".into(),
            None,
            Vec::new(),
            "scripted".into(),
            &Client(HangingModel(times.clone())),
            None,
            Arc::new(BargeIn {
                times: times.clone(),
                started: Instant::now(),
            }),
            None,
            Some(move |chunk: String| heard.lock().unwrap().push_str(&chunk)),
        )
        .await;

    let error = result
        .expect_err("a cancelled turn ends in an error")
        .to_string();
    assert!(error.contains("Run cancelled"), "{error}");
    assert!(spoken.lock().unwrap().contains("One moment"));
    let cancelled = times
        .cancelled
        .lock()
        .unwrap()
        .expect("the run was cancelled");
    let dropped = times
        .dropped
        .lock()
        .unwrap()
        .expect("the model stream was dropped");
    assert!(
        dropped.saturating_duration_since(cancelled) < Duration::from_millis(250),
        "the stream outlived the cancel by {:?}",
        dropped.saturating_duration_since(cancelled)
    );
}
