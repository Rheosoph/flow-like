//! Runs the film engine of `video-utils-rs` on files from any store.

use super::*;
use flow_like_storage::object_store::{ObjectStoreExt, WriteMultipart};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::io::AsyncReadExt;
use video_utils_rs::{Error as VideoError, film};

/// Files up to this size are written in one request.
const SMALL_FILE: u64 = 8 * 1024 * 1024;
const PARTS_IN_FLIGHT: usize = 4;

pub(super) struct Rendered {
    pub(super) stems: Vec<FilmStem>,
    pub(super) report: FilmReport,
}

/// Render into a temporary folder, then bring the files to where the film belongs.
///
/// The film itself comes last, so `target` only ever holds a finished film.
pub(super) async fn render(
    context: &mut ExecutionContext,
    timeline: FilmTimeline,
    settings: FilmSettings,
    target: &FlowPath,
) -> flow_like_types::Result<Rendered> {
    let (target_store, target_path) = flow_path_object(context, target).await?;
    let name = target_path.to_string();
    let Some(base) = strip_mp4(&name) else {
        return Err(flow_like_types::anyhow!(
            "The target {name} must be an .mp4 file"
        ));
    };

    let mut sources = Sources::default();
    let timeline = sources.timeline(timeline);
    let settings = engine_settings(&settings)?;
    let files = sources.open(context).await?;

    let folder = tempfile::tempdir()?;
    let film_file = folder.path().join("film.mp4");
    let stopped = Arc::new(AtomicBool::new(false));
    // Stops the engine when this run is cancelled and drops the future.
    let _stop = StopOnDrop(stopped.clone());
    let host = Host {
        files,
        runtime: tokio::runtime::Handle::current(),
        stopped,
    };
    let output = film_file.clone();
    let report = tokio::task::spawn_blocking(move || {
        film::render_film(&timeline, &settings, &host, &output)
    })
    .await??;

    let beside = |file: &Path| {
        let file = file.file_name().unwrap_or_default().to_string_lossy();
        let suffix = file.strip_prefix("film").unwrap_or(&file);
        FlowPath::new(
            format!("{base}{suffix}"),
            target.store_ref.clone(),
            target.cache_store_ref.clone(),
        )
    };
    let stems = report
        .stems
        .iter()
        .map(|stem| FilmStem {
            name: stem.name.clone(),
            file: beside(&stem.file),
        })
        .collect::<Vec<_>>();
    let subtitles = report
        .subtitles
        .iter()
        .map(|file| beside(file))
        .collect::<Vec<_>>();

    let mut files = report
        .stems
        .iter()
        .map(|stem| stem.file.as_path())
        .chain(report.subtitles.iter().map(|file| file.as_path()))
        .map(|file| (file, beside(file).object_path()))
        .collect::<Vec<_>>();
    files.push((&film_file, target_path));
    store_files(target_store.as_ref(), &files).await?;

    Ok(Rendered {
        stems,
        report: FilmReport {
            duration_ms: report.duration_ms,
            frames: report.frames,
            width: report.width,
            height: report.height,
            fps: report.fps,
            bytes: report.bytes,
            loudness_lufs: report.loudness_lufs,
            peak_db: report.peak_db,
            subtitles,
            clips: report
                .clips
                .into_iter()
                .map(|clip| FilmClipReport {
                    id: clip.id,
                    width: clip.width,
                    height: clip.height,
                    fps: clip.fps,
                    held_ms: clip.held_ms,
                })
                .collect(),
            warnings: report.warnings,
        },
    })
}

fn strip_mp4(name: &str) -> Option<&str> {
    let at = name.len().checked_sub(".mp4".len())?;
    let is_mp4 = name.get(at..)?.eq_ignore_ascii_case(".mp4");
    (is_mp4 && !name[..at].is_empty() && !name[..at].ends_with('/')).then(|| &name[..at])
}

/// Write all files, or none of them.
async fn store_files(
    store: &dyn ObjectStore,
    files: &[(&Path, ObjectPath)],
) -> flow_like_types::Result<()> {
    for (index, (file, path)) in files.iter().enumerate() {
        if let Err(err) = store_file(store, file, path).await {
            for (_, written) in &files[..index] {
                let _ = store.delete(written).await;
            }
            return Err(flow_like_types::anyhow!("{path} cannot be written: {err}"));
        }
    }
    Ok(())
}

async fn store_file(
    store: &dyn ObjectStore,
    file: &Path,
    path: &ObjectPath,
) -> flow_like_types::Result<()> {
    if tokio::fs::metadata(file).await?.len() <= SMALL_FILE {
        let content = tokio::fs::read(file).await?;
        store.put(path, content.into()).await?;
        return Ok(());
    }
    let mut file = tokio::fs::File::open(file).await?;
    let mut writer = WriteMultipart::new(store.put_multipart(path).await?);
    let copied = async {
        loop {
            let mut part = Vec::with_capacity(SMALL_FILE as usize);
            if (&mut file).take(SMALL_FILE).read_to_end(&mut part).await? == 0 {
                return Ok::<_, flow_like_types::Error>(());
            }
            writer.wait_for_capacity(PARTS_IN_FLIGHT).await?;
            writer.put(part.into());
        }
    }
    .await;
    if let Err(err) = copied {
        let _ = writer.abort().await;
        return Err(err);
    }
    writer.finish().await?;
    Ok(())
}

struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

struct SourceFile {
    store: Arc<dyn ObjectStore>,
    path: ObjectPath,
}

/// Hands the engine its sources. They are fetched when their clip comes up, so a long
/// film does not need room for all of them at once.
struct Host {
    files: Vec<SourceFile>,
    runtime: tokio::runtime::Handle,
    stopped: Arc<AtomicBool>,
}

impl film::FilmHost for Host {
    fn read(&self, source: usize) -> video_utils_rs::Result<Bytes> {
        let SourceFile { store, path } = &self.files[source];
        self.runtime
            .block_on(async { store.get(path).await?.bytes().await })
            .map_err(|err| VideoError::Film(format!("{path} cannot be read: {err}")))
    }

    fn cancelled(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

/// Every file once, however often the timeline uses it.
#[derive(Default)]
struct Sources(Vec<FlowPath>);

impl Sources {
    fn number(&mut self, source: FlowPath) -> usize {
        let known = self
            .0
            .iter()
            .position(|known| known.path == source.path && known.store_ref == source.store_ref);
        known.unwrap_or_else(|| {
            self.0.push(source);
            self.0.len() - 1
        })
    }

    /// Find all files before the work starts: a missing one should not show up late.
    async fn open(
        &self,
        context: &mut ExecutionContext,
    ) -> flow_like_types::Result<Vec<SourceFile>> {
        let mut files = Vec::with_capacity(self.0.len());
        let mut checks = tokio::task::JoinSet::new();
        for source in &self.0 {
            let (store, path) = flow_path_object(context, source).await?;
            let check = (store.clone(), path.clone());
            checks.spawn(async move {
                let (store, path) = check;
                store.head(&path).await.map_err(|err| (path, err))
            });
            files.push(SourceFile { store, path });
        }
        while let Some(found) = checks.join_next().await {
            if let Err((path, err)) = found? {
                return Err(flow_like_types::anyhow!("{path} cannot be read: {err}"));
            }
        }
        Ok(files)
    }

    fn timeline(&mut self, timeline: FilmTimeline) -> film::FilmTimeline {
        film::FilmTimeline {
            video: timeline
                .video
                .into_iter()
                .map(|clip| self.clip(clip))
                .collect(),
            audio: timeline
                .audio
                .into_iter()
                .map(|track| film::FilmTrack {
                    name: track.name,
                    gain_db: track.gain_db,
                    duck_under: track.duck_under,
                    duck_db: track.duck_db,
                    clips: track
                        .clips
                        .into_iter()
                        .map(|sound| self.sound(sound))
                        .collect(),
                })
                .collect(),
            subtitles: timeline
                .subtitles
                .into_iter()
                .map(|cue| video_utils_rs::SubtitleEvent {
                    index: None,
                    start_ms: cue.start_ms as i64,
                    end_ms: cue.end_ms as i64,
                    text: cue.text,
                })
                .collect(),
        }
    }

    fn clip(&mut self, clip: FilmClip) -> film::FilmClip {
        let transition = clip.transition.unwrap_or_default();
        film::FilmClip {
            id: clip.id,
            in_ms: clip.in_ms,
            fit: match clip.fit {
                FilmFit::Cover => film::FilmFit::Cover,
                FilmFit::Contain => film::FilmFit::Contain,
            },
            crop: clip
                .crop
                .map(|FilmCrop { x, y, w, h }| film::FilmCrop { x, y, w, h }),
            transition: film::FilmTransition {
                kind: match transition.kind {
                    FilmTransitionKind::Cut => film::FilmTransitionKind::Cut,
                    FilmTransitionKind::Dissolve => film::FilmTransitionKind::Dissolve,
                    FilmTransitionKind::Fade => film::FilmTransitionKind::Fade,
                },
                duration_ms: transition.duration_ms,
            },
            ..film::FilmClip::new(self.number(clip.source), clip.duration_ms)
        }
    }

    fn sound(&mut self, sound: FilmSound) -> film::FilmSound {
        film::FilmSound {
            id: sound.id,
            source: self.number(sound.source),
            at_ms: sound.at_ms,
            in_ms: sound.in_ms,
            duration_ms: sound.duration_ms,
            gain_db: sound.gain_db,
            fade_in_ms: sound.fade_in_ms,
            fade_out_ms: sound.fade_out_ms,
        }
    }
}

fn engine_settings(settings: &FilmSettings) -> flow_like_types::Result<film::FilmSettings> {
    // Values out of bounds saturate here and are refused by the engine.
    let bits = |kbps: f64| (kbps * 1_000.0).round() as u32;
    Ok(film::FilmSettings {
        width: settings.width,
        height: settings.height,
        rate: film::FilmRate::from_fps(settings.fps)?,
        video_bitrate: settings.video_bitrate_kbps.map(bits),
        audio_bitrate: bits(settings.audio_bitrate_kbps),
        loudness_lufs: settings.loudness_lufs,
        peak_db: settings.peak_db,
        range_ms: settings.range.map(|range| (range.from_ms, range.to_ms)),
        stems: settings.stems,
    })
}

#[cfg(test)]
mod tests {
    use super::strip_mp4;

    #[test]
    fn only_mp4_files_are_targets() {
        assert_eq!(strip_mp4("films/one.mp4"), Some("films/one"));
        assert_eq!(strip_mp4("films/ONE.MP4"), Some("films/ONE"));
        for name in ["films/one.mov", "films/.mp4", ".mp4", "mp4", "", "ü.m"] {
            assert_eq!(strip_mp4(name), None, "{name}");
        }
    }
}
