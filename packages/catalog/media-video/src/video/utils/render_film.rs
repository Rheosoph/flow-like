use super::*;

#[cfg(all(
    feature = "execute",
    feature = "film-render",
    not(target_family = "wasm")
))]
mod engine;
mod timeline;

#[cfg(feature = "execute")]
use flow_like::flow::execution::LogLevel;
pub use timeline::{
    FilmClip, FilmClipReport, FilmCrop, FilmCue, FilmFit, FilmRange, FilmReport, FilmSettings,
    FilmSound, FilmStem, FilmTimeline, FilmTrack, FilmTransition, FilmTransitionKind,
};

#[crate::register_node]
#[derive(Default)]
pub struct RenderFilmNode;

impl RenderFilmNode {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl NodeLogic for RenderFilmNode {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "video_render_film",
            "Render Film",
            "Cuts clips, stills and sound tracks into one MP4 film, with subtitles and one WAV file per track beside it",
            "Video/Editing",
        );
        node.set_flowscript_name("video", "renderFilm");
        node.set_long_running(true);
        add_video_icon_and_scores(&mut node);
        add_exec_pins(&mut node);
        node.add_input_pin(
            "timeline",
            "Timeline",
            "Clips, sound tracks and subtitles, with times in whole milliseconds",
            VariableType::Struct,
        )
        .set_schema::<FilmTimeline>();
        add_flow_path_input(
            &mut node,
            "target",
            "Target",
            "Where to write the film, an .mp4 file",
        );
        node.add_input_pin(
            "settings",
            "Settings",
            "Size, frame rate, loudness and range. Empty renders 1920x1080 at 24 frames per second",
            VariableType::Struct,
        )
        .set_schema::<FilmSettings>()
        .set_default_value(Some(json!({})));

        add_flow_path_output(&mut node, "result", "Result", "The finished film");
        node.add_output_pin(
            "stems",
            "Stems",
            "One WAV file per sound track",
            VariableType::Struct,
        )
        .set_value_type(ValueType::Array)
        .set_schema::<FilmStem>();
        node.add_output_pin(
            "report",
            "Report",
            "Length, loudness, subtitle files and warnings",
            VariableType::Struct,
        )
        .set_schema::<FilmReport>();
        node.add_output_pin(
            "error",
            "Error",
            "No film was written",
            VariableType::Execution,
        );
        node.add_output_pin(
            "error_message",
            "Error Message",
            "Why no film was written",
            VariableType::String,
        );
        node
    }

    #[cfg(feature = "execute")]
    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;
        context.deactivate_exec_pin("error").await?;
        context.set_pin_value("error_message", json!("")).await?;

        match render_to_pins(context).await {
            Ok(()) => context.activate_exec_pin("exec_out").await,
            Err(err) => {
                context.log_message(&format!("No film was written: {err:#}"), LogLevel::Error);
                context
                    .set_pin_value("error_message", json!(err.to_string()))
                    .await?;
                context.activate_exec_pin("error").await
            }
        }
    }

    #[cfg(not(feature = "execute"))]
    async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        Err(execute_feature_error())
    }
}

#[cfg(all(
    feature = "execute",
    feature = "film-render",
    not(target_family = "wasm")
))]
async fn render_to_pins(context: &mut ExecutionContext) -> flow_like_types::Result<()> {
    let timeline = timeline::read("timeline", context.evaluate_pin("timeline").await?)?;
    let target: FlowPath = context.evaluate_pin("target").await?;
    let settings = timeline::read("settings", context.evaluate_pin("settings").await?)?;

    let rendered = engine::render(context, timeline, settings, &target).await?;
    for warning in &rendered.report.warnings {
        context.log_message(warning, LogLevel::Warn);
    }
    context.set_pin_value("result", json!(target)).await?;
    context
        .set_pin_value("stems", json!(rendered.stems))
        .await?;
    context
        .set_pin_value("report", json!(rendered.report))
        .await
}

#[cfg(all(
    feature = "execute",
    not(all(feature = "film-render", not(target_family = "wasm")))
))]
async fn render_to_pins(_context: &mut ExecutionContext) -> flow_like_types::Result<()> {
    Err(flow_like_types::anyhow!(
        "This build of Flow-Like cannot render films"
    ))
}
