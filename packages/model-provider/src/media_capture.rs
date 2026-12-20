//! Media that chat models put in their answers. Rig keeps text, tool calls and reasoning from a
//! streamed answer, and never audio, so the images and spoken audio of a response are read where
//! its body passes through [`crate::authorization::AuthorizedHttpClient`], the way
//! [`crate::cost_meter`] reads prices:
//!
//! - OpenAI-compatible chat (OpenAI, Azure, OpenRouter, the hosted relay): `audio` on the delta or
//!   message (`data` = base64 PCM16 at [`STREAMED_AUDIO_SAMPLE_RATE`] Hz, `transcript`, `id`)
//!   and streamed `images` (`[{"image_url": {"url": "data:…"}}]`).
//! - Gemini: streamed `inlineData` parts that are not thoughts.
//!
//! Rig returns the images of a non-streamed answer itself, so a plain body yields audio only.
//!
//! A capture made with [`MediaCapture::asking`] also asks for images in the requests it sends,
//! in the request's own dialect: `modalities` for OpenAI-compatible chat, `responseModalities`
//! for Gemini, which Rig's request types cannot carry.

use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::StreamExt;
use rig::http_client::sse::BoxedStream;
use serde_json::{Value, json};

use crate::history::{Content, ContentType, ImageUrl, OutputModality, STREAMED_AUDIO_SAMPLE_RATE};

/// The longest frame read for media. One image frame carries a whole image as base64.
const MAX_MEDIA_LINE: usize = 48 * 1024 * 1024;
/// The longest spoken answer kept: ten minutes of PCM16 mono.
const MAX_AUDIO_BYTES: usize = 10 * 60 * STREAMED_AUDIO_SAMPLE_RATE as usize * 2;
const MAX_IMAGES: usize = 16;
const NEEDLES: [&[u8]; 3] = [b"\"audio\"", b"\"images\"", b"\"inlineData\""];

tokio::task_local! {
    static CURRENT: MediaCapture;
}

/// Collects the media of the responses to requests sent while it captures.
#[derive(Clone, Debug, Default)]
pub struct MediaCapture {
    captured: Arc<Mutex<Captured>>,
    asks_for_images: bool,
}

#[derive(Debug, Default)]
struct Captured {
    images: Vec<Content>,
    images_seen: usize,
    /// Spoken text not yet taken.
    transcript: String,
    /// The whole transcript of the spoken answer, kept with its audio.
    spoken: String,
    pcm: Vec<u8>,
    audio_id: Option<String>,
    audio_truncated: bool,
}

impl MediaCapture {
    /// A capture whose requests also ask for `modalities`. Only images are asked for this way:
    /// a spoken answer needs a voice, which [`crate::history::History::set_output_modalities`]
    /// supplies.
    pub fn asking(modalities: &[OutputModality]) -> Self {
        Self {
            asks_for_images: modalities.contains(&OutputModality::Image),
            ..Self::default()
        }
    }

    /// Asks for images in a request `body` that does not name its output modalities yet;
    /// `true` when it changed the body.
    pub(crate) fn ask_in(&self, body: &mut Value) -> bool {
        if !self.asks_for_images {
            return false;
        }
        let Some(body) = body.as_object_mut() else {
            return false;
        };
        if body.contains_key("contents") {
            let config = body.entry("generationConfig").or_insert_with(|| json!({}));
            let Some(config) = config.as_object_mut() else {
                return false;
            };
            if config.contains_key("responseModalities") {
                return false;
            }
            config.insert("responseModalities".into(), json!(["TEXT", "IMAGE"]));
            return true;
        }
        if body.contains_key("messages") && !body.contains_key("modalities") {
            body.insert("modalities".into(), json!(["text", "image"]));
            return true;
        }
        false
    }

    pub(crate) fn asks(&self) -> bool {
        self.asks_for_images
    }

    /// Runs `future`; the responses to the requests it sends hand their media to this capture,
    /// including the parts of streamed bodies read later. Rig sends a streamed request on the
    /// first poll of its stream, so each `stream.next()` runs under `capture` as well.
    /// Not an `async fn`, which would hold `future` twice in the caller's state.
    pub fn capture<F: Future>(&self, future: F) -> impl Future<Output = F::Output> + use<F> {
        CURRENT.scope(self.clone(), future)
    }

    /// Spoken text received since the last take.
    pub fn take_transcript(&self) -> String {
        std::mem::take(&mut self.captured().transcript)
    }

    /// Images received since the last take, in arrival order.
    pub fn take_images(&self) -> Vec<Content> {
        std::mem::take(&mut self.captured().images)
    }

    /// The spoken answer as one WAV content part, `None` when nothing was spoken. The part's
    /// `additional_params` carry the transcript and the provider's audio id.
    pub fn take_audio(&self) -> Option<Content> {
        let mut captured = self.captured();
        if captured.pcm.is_empty() {
            return None;
        }
        let pcm = std::mem::take(&mut captured.pcm);
        let transcript = std::mem::take(&mut captured.spoken);
        let id = captured.audio_id.take();
        let truncated = std::mem::take(&mut captured.audio_truncated);
        drop(captured);
        let wav = wav_from_pcm16(&pcm, STREAMED_AUDIO_SAMPLE_RATE);
        let mut params = json!({ "transcript": transcript });
        if let Some(id) = id {
            params["id"] = json!(id);
        }
        if truncated {
            params["truncated"] = json!(true);
        }
        Some(Content::Audio {
            content_type: ContentType::AudioUrl,
            audio_url: format!("data:audio/wav;base64,{}", STANDARD.encode(wav)),
            media_type: Some("audio/wav".to_string()),
            additional_params: Some(params),
        })
    }

    /// Every image still held, then the spoken answer.
    pub fn take_media(&self) -> Vec<Content> {
        let mut media = self.take_images();
        media.extend(self.take_audio());
        media
    }

    fn captured(&self) -> MutexGuard<'_, Captured> {
        self.captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn record_event(&self, event: &Value, streamed: bool) {
        if let Some(choices) = event.get("choices").and_then(Value::as_array) {
            for choice in choices {
                let Some(message) = choice.get("delta").or_else(|| choice.get("message")) else {
                    continue;
                };
                if let Some(audio) = message.get("audio").filter(|audio| audio.is_object()) {
                    self.record_audio(audio);
                }
                if streamed && let Some(images) = message.get("images").and_then(Value::as_array) {
                    for image in images {
                        self.record_image_url(image);
                    }
                }
            }
        }
        if streamed {
            for part in gemini_parts(event) {
                self.record_inline_data(part);
            }
        }
    }

    fn record_audio(&self, audio: &Value) {
        let mut captured = self.captured();
        if let Some(id) = audio.get("id").and_then(Value::as_str)
            && !id.is_empty()
        {
            captured.audio_id = Some(id.to_string());
        }
        if let Some(text) = audio.get("transcript").and_then(Value::as_str) {
            captured.transcript.push_str(text);
            captured.spoken.push_str(text);
        }
        let Some(data) = audio
            .get("data")
            .and_then(Value::as_str)
            .filter(|data| !data.is_empty())
        else {
            return;
        };
        let Ok(bytes) = STANDARD.decode(data.trim()) else {
            tracing::warn!("A spoken answer carried audio that is not base64; it was skipped");
            return;
        };
        let room = MAX_AUDIO_BYTES.saturating_sub(captured.pcm.len());
        if bytes.len() > room {
            captured.audio_truncated = true;
        }
        captured
            .pcm
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
    }

    fn record_image_url(&self, image: &Value) {
        let url = image
            .pointer("/image_url/url")
            .or_else(|| image.get("url"))
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty());
        if let Some(url) = url {
            let media_type = data_url_mime(url);
            self.push_image(url.to_string(), media_type);
        }
    }

    fn record_inline_data(&self, part: &Value) {
        if part.get("thought").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let Some(inline) = part.get("inlineData").or_else(|| part.get("inline_data")) else {
            return;
        };
        let mime = inline
            .get("mimeType")
            .or_else(|| inline.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Some(data) = inline.get("data").and_then(Value::as_str) else {
            return;
        };
        if mime.starts_with("image/") {
            self.push_image(format!("data:{mime};base64,{data}"), Some(mime.to_string()));
        }
    }

    fn push_image(&self, url: String, media_type: Option<String>) {
        let mut captured = self.captured();
        captured.images_seen += 1;
        if captured.images_seen > MAX_IMAGES {
            if captured.images_seen == MAX_IMAGES + 1 {
                tracing::warn!(
                    "A model answered with more than {MAX_IMAGES} images; the rest were skipped"
                );
            }
            return;
        }
        captured.images.push(Content::Image {
            content_type: ContentType::ImageUrl,
            image_url: ImageUrl {
                url,
                detail: None,
                media_type,
                additional_params: None,
            },
        });
    }
}

pub(crate) fn current() -> Option<MediaCapture> {
    CURRENT.try_with(MediaCapture::clone).ok()
}

/// Records the spoken answer of a whole response body. Its images Rig returns itself.
pub(crate) fn record_body(capture: &MediaCapture, body: &[u8]) {
    if !mentions(body, NEEDLES[0]) {
        return;
    }
    if let Ok(event) = serde_json::from_slice::<Value>(body) {
        capture.record_event(&event, false);
    }
}

/// Passes a server-sent event stream through unchanged and records the media its events carry.
pub(crate) fn record_stream(capture: MediaCapture, body: BoxedStream) -> BoxedStream {
    Box::pin(tap_stream(capture, body))
}

/// [`record_stream`] for any byte stream, such as a `reqwest` body.
pub(crate) fn tap_stream<B, E, S>(
    capture: MediaCapture,
    mut body: S,
) -> impl futures::Stream<Item = Result<B, E>> + Send + 'static
where
    B: AsRef<[u8]> + Send + 'static,
    E: Send + 'static,
    S: futures::Stream<Item = Result<B, E>> + Send + Unpin + 'static,
{
    async_stream::stream! {
        let mut line = Vec::new();
        let mut overflow = false;
        while let Some(chunk) = body.next().await {
            if let Ok(chunk) = &chunk {
                for piece in chunk.as_ref().split_inclusive(|byte| *byte == b'\n') {
                    if line.len() + piece.len() <= MAX_MEDIA_LINE {
                        line.extend_from_slice(piece);
                    } else {
                        overflow = true;
                    }
                    if piece.ends_with(b"\n") {
                        if overflow {
                            tracing::warn!("A streamed media frame exceeded {MAX_MEDIA_LINE} bytes and was skipped");
                        } else {
                            record_line(&capture, &line);
                        }
                        line.clear();
                        overflow = false;
                    }
                }
            }
            yield chunk;
        }
        if !overflow {
            record_line(&capture, &line);
        }
    }
}

fn record_line(capture: &MediaCapture, line: &[u8]) {
    let Some(data) = line.trim_ascii().strip_prefix(b"data:") else {
        return;
    };
    let data = data.trim_ascii();
    if !NEEDLES.iter().any(|needle| mentions(data, needle)) {
        return;
    }
    if let Ok(event) = serde_json::from_slice::<Value>(data) {
        capture.record_event(&event, true);
    }
}

fn gemini_parts(event: &Value) -> impl Iterator<Item = &Value> {
    let candidates = event
        .get("candidates")
        .or_else(|| event.pointer("/response/candidates"))
        .and_then(Value::as_array);
    candidates
        .into_iter()
        .flatten()
        .filter_map(|candidate| {
            candidate
                .pointer("/content/parts")
                .and_then(Value::as_array)
        })
        .flatten()
}

fn mentions(body: &[u8], needle: &[u8]) -> bool {
    body.windows(needle.len()).any(|window| window == needle)
}

fn data_url_mime(url: &str) -> Option<String> {
    let header = url.strip_prefix("data:")?.split_once(',')?.0;
    let mime = header.split(';').next()?.trim();
    (!mime.is_empty()).then(|| mime.to_string())
}

/// The base64 samples of a `data:audio/wav;base64,…` URL holding PCM16, as streamed speech
/// carries them.
pub fn pcm16_of_wav_data_url(url: &str) -> Option<String> {
    let (header, payload) = url.strip_prefix("data:")?.split_once(',')?;
    if !header.ends_with(";base64") {
        return None;
    }
    let wav = STANDARD.decode(payload.trim()).ok()?;
    pcm16_samples(&wav).map(|samples| STANDARD.encode(samples))
}

/// The `data` chunk of a RIFF/WAVE file whose format is mono PCM16.
fn pcm16_samples(wav: &[u8]) -> Option<&[u8]> {
    if wav.len() < 12 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12;
    let mut pcm16 = false;
    while offset + 8 <= wav.len() {
        let id = &wav[offset..offset + 4];
        let len = u32::from_le_bytes(wav[offset + 4..offset + 8].try_into().ok()?) as usize;
        let body = wav.get(offset + 8..(offset + 8).saturating_add(len).min(wav.len()))?;
        match id {
            b"fmt " if body.len() >= 16 => {
                let format = u16::from_le_bytes([body[0], body[1]]);
                let channels = u16::from_le_bytes([body[2], body[3]]);
                let bits = u16::from_le_bytes([body[14], body[15]]);
                pcm16 = format == 1 && channels == 1 && bits == 16;
            }
            b"data" => return pcm16.then_some(body),
            _ => {}
        }
        offset += 8 + len + (len & 1);
    }
    None
}

/// A RIFF/WAVE file around mono little-endian PCM16 samples.
pub fn wav_from_pcm16(pcm: &[u8], sample_rate: u32) -> Vec<u8> {
    let data_len = u32::try_from(pcm.len() & !1)
        .unwrap_or(u32::MAX)
        .min((u32::MAX - 36) & !1);
    let byte_rate = sample_rate * 2;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm[..data_len as usize]);
    wav
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use futures::stream;

    fn sse(frames: &[Value]) -> BoxedStream {
        let body = frames
            .iter()
            .map(|frame| format!("data: {frame}\n\n"))
            .collect::<String>();
        let (head, tail) = body.split_at(body.len() / 3);
        let chunks = vec![
            Ok(Bytes::from(head.to_string())),
            Ok(Bytes::from(tail.to_string())),
        ];
        Box::pin(stream::iter(chunks))
    }

    async fn drain(capture: &MediaCapture, frames: &[Value]) -> String {
        let mut stream = record_stream(capture.clone(), sse(frames));
        let mut passed = Vec::new();
        while let Some(chunk) = stream.next().await {
            passed.extend_from_slice(&chunk.unwrap());
        }
        String::from_utf8(passed).unwrap()
    }

    fn audio_delta(audio: Value) -> Value {
        json!({"choices": [{"index": 0, "delta": {"audio": audio}}]})
    }

    #[tokio::test]
    async fn streamed_speech_becomes_one_wav_part_with_its_transcript() {
        let capture = MediaCapture::default();
        let first = STANDARD.encode([1u8, 0, 2, 0]);
        let second = STANDARD.encode([3u8, 0]);
        let frames = [
            audio_delta(json!({"id": "audio_1", "transcript": "Hel"})),
            audio_delta(json!({"data": first, "transcript": "lo"})),
            audio_delta(json!({"data": second})),
            json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
        ];

        let passed = drain(&capture, &frames).await;

        assert!(passed.contains("audio_1"), "the stream passes unchanged");
        assert_eq!(capture.take_transcript(), "Hello");
        assert_eq!(capture.take_transcript(), "");
        let Some(Content::Audio {
            audio_url,
            media_type,
            additional_params,
            ..
        }) = capture.take_audio()
        else {
            panic!("expected one audio part");
        };
        assert_eq!(media_type.as_deref(), Some("audio/wav"));
        let params = additional_params.unwrap();
        assert_eq!(params["transcript"], "Hello");
        assert_eq!(params["id"], "audio_1");
        let wav = STANDARD
            .decode(audio_url.strip_prefix("data:audio/wav;base64,").unwrap())
            .unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[44..], &[1, 0, 2, 0, 3, 0]);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 24_000);
        assert!(capture.take_audio().is_none());
    }

    #[tokio::test]
    async fn streamed_images_arrive_from_openrouter_and_gemini_frames() {
        let capture = MediaCapture::default();
        let frames = [
            json!({"choices": [{"index": 0, "delta": {"images": [
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}
            ]}}]}),
            json!({"candidates": [{"content": {"role": "model", "parts": [
                {"inlineData": {"mimeType": "image/jpeg", "data": "BBBB"}, "thought": true},
                {"inlineData": {"mimeType": "image/jpeg", "data": "CCCC"}},
                {"text": "Here it is."}
            ]}}]}),
        ];

        drain(&capture, &frames).await;

        let urls: Vec<_> = capture
            .take_images()
            .into_iter()
            .map(|part| match part {
                Content::Image { image_url, .. } => (image_url.url, image_url.media_type),
                other => panic!("unexpected part {other:?}"),
            })
            .collect();
        assert_eq!(
            urls,
            vec![
                (
                    "data:image/png;base64,AAAA".to_string(),
                    Some("image/png".to_string())
                ),
                (
                    "data:image/jpeg;base64,CCCC".to_string(),
                    Some("image/jpeg".to_string())
                ),
            ]
        );
    }

    #[test]
    fn a_whole_body_yields_its_speech_but_leaves_images_to_rig() {
        let capture = MediaCapture::default();
        let body = json!({"choices": [{"index": 0, "message": {
            "role": "assistant",
            "content": null,
            "images": [{"image_url": {"url": "data:image/png;base64,AAAA"}}],
            "audio": {"id": "a", "data": STANDARD.encode([9u8, 0]), "transcript": "Hi"}
        }}]});

        record_body(&capture, body.to_string().as_bytes());

        assert!(capture.take_images().is_empty());
        assert_eq!(capture.take_transcript(), "Hi");
        assert!(capture.take_audio().is_some());
    }

    #[test]
    fn images_are_asked_for_in_each_request_dialect_unless_the_request_names_its_own() {
        let drawing = MediaCapture::asking(&[OutputModality::Image]);

        let mut gemini = json!({"contents": [], "generationConfig": {"temperature": 0.2}});
        assert!(drawing.ask_in(&mut gemini));
        assert_eq!(
            gemini["generationConfig"],
            json!({"temperature": 0.2, "responseModalities": ["TEXT", "IMAGE"]})
        );
        let mut bare_gemini = json!({"contents": []});
        assert!(drawing.ask_in(&mut bare_gemini));
        assert_eq!(
            bare_gemini["generationConfig"]["responseModalities"],
            json!(["TEXT", "IMAGE"])
        );

        let mut chat = json!({"model": "m", "messages": []});
        assert!(drawing.ask_in(&mut chat));
        assert_eq!(chat["modalities"], json!(["text", "image"]));

        for mut named in [
            json!({"messages": [], "modalities": ["text", "audio"]}),
            json!({"contents": [], "generationConfig": {"responseModalities": ["TEXT"]}}),
            json!({"model": "m", "input": []}),
        ] {
            let before = named.clone();
            assert!(!drawing.ask_in(&mut named));
            assert_eq!(named, before);
        }

        for capture in [
            MediaCapture::default(),
            MediaCapture::asking(&[OutputModality::Audio]),
        ] {
            let mut chat = json!({"messages": []});
            assert!(!capture.ask_in(&mut chat) && !capture.asks());
            assert_eq!(chat, json!({"messages": []}));
        }
    }

    #[test]
    fn frames_without_media_are_not_parsed() {
        let capture = MediaCapture::default();
        record_line(
            &capture,
            b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}",
        );
        record_line(&capture, b"data: not json \"audio\"");
        assert!(capture.take_media().is_empty());
    }
}
