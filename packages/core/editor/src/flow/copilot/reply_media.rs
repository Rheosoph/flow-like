//! Images and speech a bot's model answered with, kept in the bot's workspace and attached to
//! the reply as if the bot had attached them itself.

use std::sync::Arc;

use flow_like_bot_tools as tools;
use flow_like_model_provider::history::Content;
use flow_like_model_provider::media_capture::MediaCapture;
use serde_json::{Value, json};

use super::bot_reply_files::FILE_ATTACH_TOOL;
use super::platform::PlatformToolBridge;

const MEDIA_DIR: &str = "bot/files";

/// Attaches the media `capture` holds; a part that cannot be kept is logged and left out.
pub(super) async fn attach_model_media(
    bridge: &Arc<dyn PlatformToolBridge>,
    capture: &MediaCapture,
) {
    let media = capture.take_media();
    if !media.is_empty() && !bridge.supports_tool(FILE_ATTACH_TOOL) {
        tracing::warn!(
            parts = media.len(),
            "media the model answered with was dropped: this host attaches no files to replies"
        );
        return;
    }
    for part in media {
        let Some(arguments) = attach_arguments(bridge, &part).await else {
            continue;
        };
        let output = bridge.call(FILE_ATTACH_TOOL, arguments).await;
        if !is_ok(&output) {
            tracing::warn!(result = %output, "media the model answered with was not attached");
        }
    }
}

async fn attach_arguments(bridge: &Arc<dyn PlatformToolBridge>, part: &Content) -> Option<Value> {
    let (url, mime) = match part {
        Content::Image { image_url, .. } => (&image_url.url, image_url.media_type.as_deref()),
        Content::Audio {
            audio_url,
            media_type,
            ..
        } => (audio_url, media_type.as_deref()),
        _ => return None,
    };
    let Some((data_mime, payload)) = base64_data_url(url) else {
        return Some(json!({ "url": url, "mime": mime }));
    };
    let mime = mime.unwrap_or(data_mime);
    let path = format!(
        "{MEDIA_DIR}/{}.{}",
        flow_like_types::create_id(),
        extension(mime)
    );
    let output = bridge
        .call(
            tools::files::FILE_WRITE,
            json!({ "path": path, "content": payload, "encoding": "base64", "mime": mime }),
        )
        .await;
    let handle = serde_json::from_str::<Value>(&output)
        .ok()
        .filter(|result| result.get("status").and_then(Value::as_str) == Some("ok"))
        .and_then(|result| result.get("handle").cloned());
    if handle.is_none() {
        tracing::warn!(path, result = %output, "media the model answered with could not be kept");
    }
    Some(json!({ "file": handle? }))
}

fn base64_data_url(url: &str) -> Option<(&str, &str)> {
    let (header, payload) = url.strip_prefix("data:")?.split_once(',')?;
    Some((header.strip_suffix(";base64")?, payload))
}

fn extension(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/ogg" => "ogg",
        _ => "bin",
    }
}

fn is_ok(output: &str) -> bool {
    serde_json::from_str::<Value>(output)
        .is_ok_and(|result| result.get("status").and_then(Value::as_str) == Some("ok"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use flow_like_model_provider::history::{ContentType, ImageUrl};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<(String, Value)>>);

    #[async_trait]
    impl PlatformToolBridge for Recorder {
        async fn call(&self, tool_name: &str, arguments: Value) -> String {
            self.0
                .lock()
                .unwrap()
                .push((tool_name.to_string(), arguments.clone()));
            match tool_name {
                tools::files::FILE_WRITE => json!({
                    "status": "ok",
                    "handle": {"app_id": "ws", "path": arguments["path"]},
                })
                .to_string(),
                _ => json!({"status": "ok"}).to_string(),
            }
        }
    }

    fn image(url: &str, mime: Option<&str>) -> Content {
        Content::Image {
            content_type: ContentType::ImageUrl,
            image_url: ImageUrl {
                url: url.to_string(),
                detail: None,
                media_type: mime.map(str::to_string),
                additional_params: None,
            },
        }
    }

    #[tokio::test]
    async fn inline_media_is_kept_in_the_workspace_and_links_attach_as_links() {
        let recorder = Arc::new(Recorder::default());
        let bridge: Arc<dyn PlatformToolBridge> = recorder.clone();

        let drawn = attach_arguments(&bridge, &image("data:image/png;base64,iVBORw0KGgo=", None))
            .await
            .unwrap();
        let linked = attach_arguments(
            &bridge,
            &image("https://cdn.example.com/cat.webp", Some("image/webp")),
        )
        .await
        .unwrap();

        let calls = recorder.0.lock().unwrap();
        assert_eq!(calls.len(), 1, "only inline media is written: {calls:?}");
        let (tool, written) = &calls[0];
        assert_eq!(tool, tools::files::FILE_WRITE);
        assert_eq!(written["encoding"], "base64");
        assert_eq!(written["content"], "iVBORw0KGgo=");
        assert_eq!(written["mime"], "image/png");
        let path = written["path"].as_str().unwrap();
        assert!(
            path.starts_with("bot/files/") && path.ends_with(".png"),
            "{path}"
        );
        assert_eq!(drawn, json!({"file": {"app_id": "ws", "path": path}}));
        assert_eq!(
            linked,
            json!({"url": "https://cdn.example.com/cat.webp", "mime": "image/webp"})
        );
    }

    #[tokio::test]
    async fn a_spoken_answer_is_kept_as_a_wav_file() {
        let recorder = Arc::new(Recorder::default());
        let bridge: Arc<dyn PlatformToolBridge> = recorder.clone();
        let speech = Content::Audio {
            content_type: ContentType::AudioUrl,
            audio_url: "data:audio/wav;base64,UklGRiQAAABXQVZF".to_string(),
            media_type: Some("audio/wav".to_string()),
            additional_params: None,
        };

        attach_arguments(&bridge, &speech).await.unwrap();

        let calls = recorder.0.lock().unwrap();
        assert!(calls[0].1["path"].as_str().unwrap().ends_with(".wav"));
        assert_eq!(calls[0].1["mime"], "audio/wav");
    }
}
