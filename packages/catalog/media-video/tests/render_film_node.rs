#![cfg(all(feature = "execute", feature = "film-render"))]

use std::sync::{Arc, Weak};

use flow_like_catalog_core::FlowPath;
use flow_like_catalog_media_video::video::utils::{
    render_film::{FilmReport, FilmStem, RenderFilmNode},
    transform_video::TransformVideoNode,
};
use flow_like_runtime::{
    flow::{
        board::ExecutionStage,
        execution::{
            LogLevel, Run, context::ExecutionContext, internal_node::InternalNode,
            internal_pin::InternalPin,
        },
        node::NodeLogic,
    },
    profile::Profile,
    state::{FlowLikeConfig, FlowLikeState},
    utils::http::HTTPClient,
};
use flow_like_storage::{
    Path,
    files::store::FlowLikeStore,
    object_store::{ObjectStoreExt, memory::InMemory},
};
use flow_like_types::{
    Bytes, Value,
    json::{from_value, json},
    sync::{Mutex, RwLock},
};
use video_utils_rs::{
    ContainerFormat, MediaType, RustH264Decoder, VideoDecoder, demux_iso_bmff_bytes,
    demux_matroska_bytes,
};

const VIDEO: &[u8] = include_bytes!("fixtures/embedding-offset-audio.mp4");
const TONE: &[u8] = include_bytes!("fixtures/embedding-tone.wav");

fn still() -> Vec<u8> {
    let image = flow_like_types::image::DynamicImage::new_rgb8(70, 50);
    let mut bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, flow_like_types::image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// A node with a store that holds one video, one sound and one picture.
struct Bench {
    logic: Arc<dyn NodeLogic>,
    context: ExecutionContext,
    store: Arc<InMemory>,
}

impl Bench {
    async fn new(logic: Arc<dyn NodeLogic>) -> Self {
        let node = logic.get_node();
        let pins = node
            .pins
            .values()
            .map(|pin| (pin.clone(), Arc::new(InternalPin::new(pin, false))))
            .collect::<Vec<_>>();
        let current = Arc::new(InternalNode::new(
            node,
            pins.iter()
                .map(|(pin, internal)| (pin.id.clone(), internal.clone()))
                .collect(),
            logic.clone(),
            pins.iter()
                .map(|(pin, internal)| (pin.name.clone(), vec![internal.clone()]))
                .collect(),
        ));
        for pin in current.pins.iter() {
            pin.init_node(Arc::downgrade(&current));
            pin.init_connected_to(Vec::new());
            pin.init_depends_on(Vec::new());
        }
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        let run: Weak<Mutex<Run>> = Weak::new();
        let context = ExecutionContext::new(
            Arc::new(
                [(current.node_id().to_string(), current.clone())]
                    .into_iter()
                    .collect(),
            ),
            &run,
            &state,
            &current,
            &Arc::new(Mutex::new(Default::default())),
            &Arc::new(RwLock::new(Default::default())),
            LogLevel::Debug,
            ExecutionStage::Dev,
            Arc::new(Profile::default()),
            None,
            Arc::new(RwLock::new(Vec::new())),
            None,
            None,
            Arc::new(Default::default()),
            None,
        )
        .await;
        let store = Arc::new(InMemory::new());
        for (name, content) in [
            ("clip.mp4", VIDEO.to_vec()),
            ("tone.wav", TONE.to_vec()),
            ("still.png", still()),
        ] {
            store.put(&Path::from(name), content.into()).await.unwrap();
        }
        context
            .set_cache("films", Arc::new(FlowLikeStore::Memory(store.clone())))
            .await;
        Self {
            logic,
            context,
            store,
        }
    }

    async fn run(&mut self, pins: &[(&str, Value)]) {
        for (name, value) in pins {
            self.context
                .set_pin_value(name, value.clone())
                .await
                .unwrap();
        }
        self.logic.run(&mut self.context).await.unwrap();
    }

    async fn output(&self, name: &str) -> Value {
        let pin = self.context.node.get_pin_by_name(name).await.unwrap();
        pin.get_raw_value().await.unwrap_or_default()
    }

    async fn file(&self, path: &str) -> Option<Bytes> {
        let file = self.store.get(&Path::from(path)).await.ok()?;
        Some(file.bytes().await.unwrap())
    }

    /// The node fails without stopping the flow, and the store looks as before.
    async fn assert_no_film(&self, reason: &str) {
        assert_eq!(self.output("exec_out").await, json!(false));
        assert_eq!(self.output("error").await, json!(true));
        let message = self.output("error_message").await;
        assert!(message.as_str().unwrap().contains(reason), "{message}");
        assert!(self.file("films/one.mp4").await.is_none());
        assert!(self.file("films/one.voice.wav").await.is_none());
    }
}

fn file(path: &str) -> Value {
    json!(FlowPath::new(path.into(), "films".into(), None))
}

fn timeline() -> Value {
    json!({
        "video": [
            { "id": "a", "source": file("clip.mp4"), "duration_ms": 500.0 },
            { "source": file("still.png"), "duration_ms": 1_000, "fit": "contain",
              "transition": { "kind": "dissolve", "duration_ms": 250 } },
        ],
        "audio": [
            { "name": "voice", "clips": [
                { "source": file("tone.wav"), "at_ms": 100, "duration_ms": 200 } ] },
            { "name": "music", "gain_db": -6, "duck_under": "voice", "clips": [
                { "source": file("clip.mp4"), "duration_ms": 300, "fade_out_ms": 100 } ] },
        ],
        "subtitles": [{ "start_ms": 0, "end_ms": 900, "text": "Hello" }],
    })
}

fn settings() -> Value {
    json!({ "width": 320, "height": 180, "fps": 25, "loudness_lufs": null })
}

#[flow_like_types::tokio::test]
async fn a_film_lands_at_its_target_with_everything_beside_it() {
    let mut bench = Bench::new(Arc::new(RenderFilmNode::new())).await;
    bench
        .run(&[
            ("timeline", timeline()),
            ("target", file("films/one.mp4")),
            ("settings", settings()),
        ])
        .await;
    assert_eq!(bench.output("error_message").await, json!(""));
    assert_eq!(bench.output("exec_out").await, json!(true));
    assert_eq!(bench.output("error").await, json!(false));
    assert_eq!(bench.output("result").await, file("films/one.mp4"));

    let report: FilmReport = from_value(bench.output("report").await).unwrap();
    assert_eq!((report.duration_ms, report.fps), (1_240, 25.0));
    assert_eq!((report.width, report.height, report.frames), (320, 180, 31));
    assert_eq!(report.clips.len(), 2);
    assert_eq!(report.clips[0].id.as_deref(), Some("a"));
    let subtitles = report.subtitles.iter().map(|file| file.path.as_str());
    let subtitles = subtitles.collect::<Vec<_>>();
    assert_eq!(subtitles, ["films/one.srt", "films/one.vtt"]);

    let stems: Vec<FilmStem> = from_value(bench.output("stems").await).unwrap();
    let names = stems.iter().map(|stem| (&*stem.name, &*stem.file.path));
    assert_eq!(
        names.collect::<Vec<_>>(),
        [
            ("voice", "films/one.voice.wav"),
            ("music", "films/one.music.wav")
        ]
    );
    for path in subtitles
        .iter()
        .copied()
        .chain(stems.iter().map(|stem| &*stem.file.path))
    {
        assert!(bench.file(path).await.is_some(), "{path}");
    }

    let film = bench.file("films/one.mp4").await.unwrap();
    assert_eq!(film.len() as u64, report.bytes);
    let film = demux_iso_bmff_bytes(ContainerFormat::Mp4, &film).unwrap();
    let pictures = film.packets.iter().filter(|packet| packet.track_id == 1);
    assert_eq!(pictures.count(), 31);
    let kinds = film.media.streams.iter().map(|stream| stream.media_type);
    let kinds = kinds.collect::<Vec<_>>();
    assert_eq!(kinds, [MediaType::Video, MediaType::Audio]);
}

#[flow_like_types::tokio::test]
async fn mistakes_come_out_at_the_error_pin() {
    let mut bench = Bench::new(Arc::new(RenderFilmNode::new())).await;
    let target = ("target", file("films/one.mp4"));

    let mut unknown = timeline();
    unknown["video"][1]["speed"] = json!(2);
    bench
        .run(&[
            ("timeline", unknown),
            target.clone(),
            ("settings", json!({})),
        ])
        .await;
    bench.assert_no_film("video[1]").await;

    let mut missing = timeline();
    missing["audio"][0]["clips"][0]["source"] = file("gone.wav");
    bench.run(&[("timeline", missing), target.clone()]).await;
    bench.assert_no_film("gone.wav cannot be read").await;

    let mut damaged = timeline();
    damaged["video"][0]["source"] = file("tone.wav");
    bench
        .run(&[("timeline", damaged), target, ("settings", settings())])
        .await;
    bench.assert_no_film("clip a").await;

    bench
        .run(&[("timeline", timeline()), ("target", file("films/one.mov"))])
        .await;
    bench.assert_no_film("must be an .mp4 file").await;
}

#[flow_like_types::tokio::test]
async fn transform_video_writes_a_header_that_fits_its_own_pictures() {
    let mut bench = Bench::new(Arc::new(TransformVideoNode::new())).await;
    for (target, format) in [
        ("small.mp4", ContainerFormat::Mp4),
        ("small.mkv", ContainerFormat::Matroska),
    ] {
        bench
            .run(&[
                ("source", file("clip.mp4")),
                ("target", file(target)),
                ("preserve_non_video", json!(false)),
                ("resize_width", json!(160)),
                ("resize_height", json!(120)),
            ])
            .await;
        assert_eq!(bench.output("exec_out").await, json!(true));

        let written = bench.file(target).await.unwrap();
        let media = match format {
            ContainerFormat::Mp4 => demux_iso_bmff_bytes(format, &written),
            _ => demux_matroska_bytes(format, &written),
        };
        let media = media.unwrap();
        let header = media.media.streams[0].codec_config.clone().unwrap();
        let mut decoder = RustH264Decoder::with_avcc_config(header).unwrap();
        let mut pictures = Vec::new();
        for packet in &media.packets {
            pictures.extend(decoder.decode_packet_timed(packet).unwrap());
        }
        pictures.extend(decoder.flush_timed().unwrap());
        assert_eq!(pictures.len(), 5, "{target}");
        for (index, (pts, picture)) in pictures.iter().enumerate() {
            let seconds = media.media.streams[0].time_base.ticks_to_seconds(*pts);
            assert!(
                (seconds - index as f64 / 5.0).abs() < 0.01,
                "{target}: {seconds}"
            );
            assert_eq!((picture.width, picture.height), (160, 120), "{target}");
        }
    }
}
