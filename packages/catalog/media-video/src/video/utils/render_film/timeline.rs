//! What a film is made of, as boards write it down.

use super::*;
use serde::Deserializer;

/// What plays when. All times are whole milliseconds.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FilmTimeline {
    /// Clips, one after the other.
    pub video: Vec<FilmClip>,
    /// Sound tracks, all at the same time.
    pub audio: Vec<FilmTrack>,
    /// Cues, written as .srt and .vtt beside the film.
    pub subtitles: Vec<FilmCue>,
}

/// A video file or a still picture (PNG, JPEG, WebP). The sound of a video is not used.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmClip {
    /// Name used in the report and in warnings.
    #[serde(default)]
    pub id: Option<String>,
    pub source: FlowPath,
    /// Where to start inside the source.
    #[serde(default, deserialize_with = "whole")]
    pub in_ms: u64,
    #[serde(deserialize_with = "whole")]
    pub duration_ms: u64,
    #[serde(default)]
    pub fit: FilmFit,
    /// Part of the picture to use. Without it the whole picture is used.
    #[serde(default)]
    pub crop: Option<FilmCrop>,
    /// How this clip follows the one before it. Without it there is a cut.
    #[serde(default)]
    pub transition: Option<FilmTransition>,
}

/// How a picture of another shape fills the frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FilmFit {
    /// Fill the frame and cut off what stands over.
    #[default]
    Cover,
    /// Show the whole picture with black bars.
    Contain,
}

/// Part of a picture, in parts of its width and height from 0 to 1.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmCrop {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// How a clip follows the one before it.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FilmTransition {
    pub kind: FilmTransitionKind,
    #[serde(deserialize_with = "whole")]
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FilmTransitionKind {
    #[default]
    Cut,
    /// Both clips overlap, so the film gets shorter by the length of the dissolve.
    Dissolve,
    /// Through black. The length of the film stays.
    Fade,
}

/// One sound track, also written as its own WAV file.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmTrack {
    /// Every name may occur once.
    pub name: String,
    #[serde(default)]
    pub gain_db: f64,
    /// Name of the track that pushes this one down while it is heard.
    #[serde(default)]
    pub duck_under: Option<String>,
    /// How far this track goes down.
    #[serde(default = "duck_db")]
    pub duck_db: f64,
    #[serde(default)]
    pub clips: Vec<FilmSound>,
}

/// A sound on a track. A video file may serve as the source.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmSound {
    /// Name used in warnings.
    #[serde(default)]
    pub id: Option<String>,
    pub source: FlowPath,
    /// Where the sound starts in the film.
    #[serde(default, deserialize_with = "whole")]
    pub at_ms: u64,
    /// Where to start inside the source.
    #[serde(default, deserialize_with = "whole")]
    pub in_ms: u64,
    #[serde(deserialize_with = "whole")]
    pub duration_ms: u64,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default, deserialize_with = "whole")]
    pub fade_in_ms: u64,
    #[serde(default, deserialize_with = "whole")]
    pub fade_out_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmCue {
    #[serde(deserialize_with = "whole")]
    pub start_ms: u64,
    #[serde(deserialize_with = "whole")]
    pub end_ms: u64,
    pub text: String,
}

/// How the film is written.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FilmSettings {
    #[serde(deserialize_with = "whole")]
    pub width: u32,
    #[serde(deserialize_with = "whole")]
    pub height: u32,
    /// 23.976, 24, 25, 29.97, 30, 50 or 60.
    pub fps: f64,
    /// Without it the bitrate follows from size and frame rate.
    pub video_bitrate_kbps: Option<f64>,
    pub audio_bitrate_kbps: f64,
    /// Loudness to reach. `null` leaves the mix as it is.
    pub loudness_lufs: Option<f64>,
    /// Highest peak of the mix.
    pub peak_db: f64,
    /// Part of the film to render. Without it the whole film is rendered.
    pub range: Option<FilmRange>,
    /// Write one WAV file per sound track beside the film.
    pub stems: bool,
}

impl Default for FilmSettings {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 24.0,
            video_bitrate_kbps: None,
            audio_bitrate_kbps: 192.0,
            loudness_lufs: Some(-14.0),
            peak_db: -1.0,
            range: None,
            stems: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilmRange {
    #[serde(deserialize_with = "whole")]
    pub from_ms: u64,
    #[serde(deserialize_with = "whole")]
    pub to_ms: u64,
}

/// A sound track written as its own WAV file.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FilmStem {
    pub name: String,
    pub file: FlowPath,
}

/// What was written, and what was noticed on the way.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FilmReport {
    pub duration_ms: u64,
    pub frames: u64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub bytes: u64,
    /// Loudness of the film. Empty without sound.
    pub loudness_lufs: Option<f64>,
    /// Highest peak of the mix. Empty without sound.
    pub peak_db: Option<f64>,
    pub subtitles: Vec<FlowPath>,
    pub clips: Vec<FilmClipReport>,
    pub warnings: Vec<String>,
}

/// What the source of a clip turned out to be.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FilmClipReport {
    pub id: Option<String>,
    pub width: u32,
    pub height: u32,
    /// Frame rate of the source, 0 for a still picture.
    pub fps: f64,
    /// How long the last picture was held because the source was too short.
    pub held_ms: u64,
}

fn duck_db() -> f64 {
    -9.0
}

/// Reads a whole number. Boards often hand over `4000.0` where `4000` is meant.
fn whole<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: TryFrom<u64>,
{
    let value = f64::deserialize(deserializer)?;
    let is_sensible = (0.0..=f64::from(u32::MAX)).contains(&value);
    is_sensible
        .then(|| T::try_from(value.round() as u64).ok())
        .flatten()
        .ok_or_else(|| serde::de::Error::custom(format!("{value} is not a whole number from 0")))
}

/// Read a pin's value, and say where in it a mistake is.
#[cfg(any(
    test,
    all(
        feature = "execute",
        feature = "film-render",
        not(target_family = "wasm")
    )
))]
pub(super) fn read<T: serde::de::DeserializeOwned>(
    pin: &str,
    value: flow_like_types::Value,
) -> flow_like_types::Result<T> {
    serde_path_to_error::deserialize(value)
        .map_err(|err| flow_like_types::anyhow!("{pin}: {}: {}", err.path(), err.inner()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::Value;

    fn file(path: &str) -> Value {
        json!({ "path": path, "store_ref": "store", "cache_store_ref": null })
    }

    #[test]
    fn missing_keys_take_the_defaults() {
        let timeline: FilmTimeline = read(
            "timeline",
            json!({
                "video": [{ "source": file("a.mp4"), "duration_ms": 4_000.0, "crop": null }],
                "audio": [{ "name": "music", "duck_under": null, "clips": [
                    { "source": file("a.mp3"), "duration_ms": 500 }
                ]}],
            }),
        )
        .unwrap();
        let clip = &timeline.video[0];
        assert_eq!((clip.in_ms, clip.duration_ms), (0, 4_000));
        assert_eq!(clip.fit, FilmFit::Cover);
        assert!(clip.transition.is_none() && clip.id.is_none());
        assert_eq!(timeline.audio[0].duck_db, -9.0);
        assert_eq!(timeline.audio[0].clips[0].at_ms, 0);

        let settings: FilmSettings = read("settings", json!({})).unwrap();
        assert_eq!((settings.width, settings.height), (1_920, 1_080));
        assert_eq!(settings.loudness_lufs, Some(-14.0));
        assert!(settings.stems);
        let quiet: FilmSettings = read("settings", json!({ "loudness_lufs": null })).unwrap();
        assert_eq!(quiet.loudness_lufs, None);
    }

    #[test]
    fn mistakes_are_named_with_their_place() {
        let error = |value| {
            read::<FilmTimeline>("timeline", value)
                .unwrap_err()
                .to_string()
        };
        let unknown = error(json!({ "video": [
            { "source": file("a.mp4"), "duration_ms": 10 },
            { "source": file("b.mp4"), "duration_ms": 10, "speed": 2 },
        ]}));
        assert!(unknown.starts_with("timeline: video[1]"), "{unknown}");
        assert!(unknown.contains("unknown field `speed`"), "{unknown}");

        let wrong = error(json!({ "video": [
            { "source": file("a.mp4"), "duration_ms": 10, "transition": { "kind": "wipe" } },
        ]}));
        assert!(wrong.contains("video[0].transition.kind"), "{wrong}");

        let negative = error(json!({ "subtitles": [
            { "start_ms": -5, "end_ms": 10, "text": "" },
        ]}));
        assert!(negative.contains("subtitles[0].start_ms"), "{negative}");
        assert!(read::<FilmSettings>("settings", json!({ "codec": "h265" })).is_err());
    }
}
