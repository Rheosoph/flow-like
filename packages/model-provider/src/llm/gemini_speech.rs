//! Spoken answers from Gemini chat models. `generateContent` speaks only through Gemini's TTS
//! models, which take text and answer with audio alone, so a call that asks for audio gets its
//! finished text answer read aloud by a TTS model on the same account.

use std::future::Future;

use anyhow::{Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::LLMCallback;
use crate::history::{Content, ContentType};
use crate::media_capture::wav_from_pcm16;
use crate::response::Response;
use crate::response_chunk::ResponseChunk;

/// The Gemini API's speech model.
pub(crate) const GEMINI_SPEECH_MODEL: &str = "gemini-3.8-flash-tts";
/// The speech model Vertex AI serves.
pub(crate) const VERTEX_SPEECH_MODEL: &str = "gemini-3.1-flash-tts-preview";
const DEFAULT_VOICE: &str = "Kore";
/// The rate of headerless PCM16 when its MIME type names none.
const SAMPLE_RATE: u32 = 24_000;

const VOICES: [&str; 30] = [
    "Zephyr",
    "Puck",
    "Charon",
    "Kore",
    "Fenrir",
    "Leda",
    "Orus",
    "Aoede",
    "Callirrhoe",
    "Autonoe",
    "Enceladus",
    "Iapetus",
    "Umbriel",
    "Algieba",
    "Despina",
    "Erinome",
    "Algenib",
    "Rasalgethi",
    "Laomedeia",
    "Achernar",
    "Alnilam",
    "Schedar",
    "Gacrux",
    "Pulcherrima",
    "Achird",
    "Zubenelgenubi",
    "Vindemiatrix",
    "Sadachbia",
    "Sadaltager",
    "Sulafat",
];

/// Gemini's name for `voice`. Other providers' voices, such as OpenAI's `alloy`, become Kore.
pub(crate) fn gemini_voice(voice: &str) -> &'static str {
    VOICES
        .iter()
        .find(|name| name.eq_ignore_ascii_case(voice.trim()))
        .copied()
        .unwrap_or(DEFAULT_VOICE)
}

/// The `generateContent` body that reads `text` aloud in `voice`.
pub(crate) fn speech_request(text: &str, voice: &str) -> Value {
    json!({
        "contents": [{"role": "user", "parts": [{"text": text}]}],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {
                "voiceConfig": {"prebuiltVoiceConfig": {"voiceName": gemini_voice(voice)}},
            },
        },
    })
}

/// The audio of a TTS response as one WAV part. Gemini answers with WAV, or with headerless
/// PCM16 (`audio/L16;codec=pcm;rate=24000`) from older models.
pub(crate) fn spoken_part(response: &Value, transcript: &str, voice: &str) -> Option<Content> {
    let blob = response
        .pointer("/candidates/0/content/parts")?
        .as_array()?
        .iter()
        .filter_map(|part| part.get("inlineData"))
        .find(|blob| {
            blob.get("mimeType")
                .and_then(Value::as_str)
                .is_some_and(|mime| mime.to_ascii_lowercase().starts_with("audio/"))
        })?;
    let mime = blob.get("mimeType")?.as_str()?.to_ascii_lowercase();
    let audio = STANDARD.decode(blob.get("data")?.as_str()?).ok()?;
    let wav = if audio.starts_with(b"RIFF") {
        audio
    } else {
        wav_from_pcm16(&audio, sample_rate(&mime))
    };
    Some(Content::Audio {
        content_type: ContentType::AudioUrl,
        audio_url: format!("data:audio/wav;base64,{}", STANDARD.encode(wav)),
        media_type: Some("audio/wav".to_string()),
        additional_params: Some(json!({ "transcript": transcript, "voice": gemini_voice(voice) })),
    })
}

fn sample_rate(mime: &str) -> u32 {
    mime.split(';')
        .find_map(|param| param.trim().strip_prefix("rate=")?.parse().ok())
        .unwrap_or(SAMPLE_RATE)
}

/// Reads `response`'s text aloud and adds the audio to the response and to `callback`.
/// `generate` posts a `generateContent` body to the speech model and returns its JSON. When the
/// reading fails, the answer stays text and the failure is logged.
pub(crate) async fn speak_answer<F, Fut>(
    response: &mut Response,
    voice: &str,
    callback: Option<&LLMCallback>,
    model_name: &str,
    generate: F,
) -> Result<()>
where
    F: FnOnce(Value) -> Fut,
    Fut: Future<Output = Result<Value>>,
{
    let Some(text) = response.content().filter(|text| !text.trim().is_empty()) else {
        return Ok(());
    };
    let spoken = generate(speech_request(&text, voice))
        .await
        .and_then(|reply| {
            spoken_part(&reply, &text, voice)
                .ok_or_else(|| anyhow!("The speech model answered without audio: {reply}"))
        });
    let part = match spoken {
        Ok(part) => part,
        Err(error) => {
            tracing::warn!(%error, "The answer could not be read aloud; it stays text");
            return Ok(());
        }
    };
    let chunk = ResponseChunk::from_content_part(part, model_name);
    response.push_chunk(chunk.clone());
    if let Some(callback) = callback {
        callback(chunk).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_voices_become_a_gemini_voice_and_gemini_voices_keep_their_name() {
        assert_eq!(gemini_voice("alloy"), "Kore");
        assert_eq!(gemini_voice(" puck "), "Puck");
        let body = speech_request("Hello.", "charon");
        assert_eq!(
            body["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Charon"
        );
        assert_eq!(
            body["generationConfig"]["responseModalities"],
            json!(["AUDIO"])
        );
        assert_eq!(body["contents"][0]["parts"][0]["text"], "Hello.");
    }

    #[test]
    fn wav_and_headerless_pcm_both_become_one_wav_part() {
        let pcm = [1u8, 0, 2, 0];
        let reply = |mime: &str, data: &[u8]| {
            json!({"candidates": [{"content": {"parts": [
                {"text": "ignored"},
                {"inlineData": {"mimeType": mime, "data": STANDARD.encode(data)}},
            ]}}]})
        };
        let wav = wav_from_pcm16(&pcm, 16_000);
        for (mime, data, rate) in [
            ("audio/L16;codec=pcm;rate=16000", pcm.to_vec(), 16_000u32),
            ("audio/wav", wav.clone(), 16_000),
            ("audio/l16", pcm.to_vec(), SAMPLE_RATE),
        ] {
            let Some(Content::Audio {
                audio_url,
                media_type,
                additional_params,
                ..
            }) = spoken_part(&reply(mime, &data), "Hi.", "alloy")
            else {
                panic!("no audio part for {mime}");
            };
            let bytes = STANDARD
                .decode(audio_url.strip_prefix("data:audio/wav;base64,").unwrap())
                .unwrap();
            assert_eq!(bytes, wav_from_pcm16(&pcm, rate), "{mime}");
            assert_eq!(media_type.as_deref(), Some("audio/wav"));
            assert_eq!(additional_params.unwrap()["transcript"], "Hi.");
        }
        assert!(spoken_part(&json!({"candidates": []}), "Hi.", "alloy").is_none());
    }
}
