//! The Flow-Like API reports a failure after it has committed a response in band: as an
//! `{"error":{"message","type"}}` body, or as a stream frame of that shape. Providers relayed
//! verbatim do the same with an `error` member on a chunk. Rig's OpenAI-compatible parsers skip a
//! frame they cannot read and never look at a chunk's `error`, so without this a cut stream
//! passes as a finished answer.

use bytes::Bytes;
use futures::StreamExt;
use rig::http_client::{self, sse::BoxedStream};
use serde_json::Value;

/// The error a JSON body or SSE payload reports: a non-null top-level `error`, described by its
/// `message` and its `type` or `code`. `source` names who failed, as in "Model relay".
pub(crate) fn in_band_error(json: &[u8], source: &str) -> Option<http_client::Error> {
    if !json.windows(7).any(|window| window == b"\"error\"") {
        return None;
    }
    let body: Value = serde_json::from_slice(json).ok()?;
    let error = body.get("error").filter(|error| !error.is_null())?;
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| error.as_str())
        .unwrap_or("no message");
    let kind = error
        .get("type")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| {
            error
                .get("code")
                .filter(|code| !code.is_null())
                .map(code_text)
        });
    Some(failure(match kind {
        Some(kind) => format!("{source} failed ({kind}): {message}"),
        None => format!("{source} failed: {message}"),
    }))
}

fn code_text(code: &Value) -> String {
    code.as_str()
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| code.to_string())
}

pub(crate) fn failure(message: String) -> http_client::Error {
    http_client::Error::Instance(Box::new(std::io::Error::other(message)))
}

fn sse_data(line: &[u8]) -> Option<&[u8]> {
    line.strip_prefix(b"data:").map(<[u8]>::trim_ascii)
}

fn closes_stream(line: &[u8]) -> bool {
    sse_data(line).is_some_and(|data| data == b"[DONE]")
}

/// Reads a stream's SSE lines across its chunks for the first in-band error and the closing
/// `data: [DONE]`.
pub(crate) struct SseScan {
    source: &'static str,
    line: Vec<u8>,
    done: bool,
}

pub(crate) enum Scanned {
    /// Forward the whole chunk.
    Pass,
    /// Forward `before`, the lines of the chunk ahead of the error frame, then fail.
    Failed {
        before: Bytes,
        error: http_client::Error,
    },
}

impl SseScan {
    pub(crate) fn new(source: &'static str) -> Self {
        Self {
            source,
            line: Vec::new(),
            done: false,
        }
    }

    pub(crate) fn scan(&mut self, chunk: &Bytes) -> Scanned {
        let mut start = 0;
        let line_ends = chunk
            .iter()
            .enumerate()
            .filter_map(|(index, byte)| (*byte == b'\n').then_some(index));
        for end in line_ends {
            self.line.extend_from_slice(&chunk[start..end]);
            if let Some(error) =
                sse_data(&self.line).and_then(|data| in_band_error(data, self.source))
            {
                return Scanned::Failed {
                    before: chunk.slice(..start),
                    error,
                };
            }
            self.done |= closes_stream(&self.line);
            self.line.clear();
            start = end + 1;
        }
        self.line.extend_from_slice(&chunk[start..]);
        Scanned::Pass
    }

    /// Whether `data: [DONE]` arrived, also as a last line without its newline.
    pub(crate) fn finished(&self) -> bool {
        self.done || closes_stream(&self.line)
    }
}

/// Passes the stream through until a complete in-band error line, which ends it with that error
/// after the lines before it. With `require_done`, a stream that ends without `data: [DONE]`
/// fails too.
pub(crate) fn surface_stream_errors(
    mut body: BoxedStream,
    source: &'static str,
    require_done: bool,
) -> BoxedStream {
    Box::pin(async_stream::stream! {
        let mut scan = SseScan::new(source);
        while let Some(chunk) = body.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    yield Err(error);
                    return;
                }
            };
            match scan.scan(&chunk) {
                Scanned::Pass => yield Ok(chunk),
                Scanned::Failed { before, error } => {
                    if !before.is_empty() {
                        yield Ok(before);
                    }
                    yield Err(error);
                    return;
                }
            }
        }
        if require_done && !scan.finished() {
            yield Err(failure(format!(
                "{source} failed: the stream ended before its closing data: [DONE], so the \
                 answer is incomplete"
            )));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_top_level_error_is_in_band_wherever_it_sits() {
        let relay = in_band_error(
            br#"{"error":{"message":"Upstream stream failed mid-response: reset","type":"upstream_stream_error"}}"#,
            "Hosted model",
        )
        .unwrap();
        assert_eq!(
            relay.to_string(),
            "Http client error: Hosted model failed (upstream_stream_error): Upstream stream failed mid-response: reset"
        );
        let provider = in_band_error(
            br#"{"id":"gen-1","model":"m","error":{"code":502,"message":"Provider disconnected"},"choices":[{"index":0,"delta":{"content":""},"finish_reason":"error"}]}"#,
            "Hosted model",
        )
        .unwrap();
        assert!(
            provider
                .to_string()
                .ends_with("Hosted model failed (502): Provider disconnected")
        );
        assert!(
            in_band_error(br#"{"error":"quota exhausted"}"#, "Model relay")
                .unwrap()
                .to_string()
                .ends_with("Model relay failed: quota exhausted")
        );
    }

    #[test]
    fn chunks_without_a_top_level_error_pass() {
        for chunk in [
            br#"{"id":"1","choices":[{"delta":{"content":"the \"error\" was mine"}}]}"#.as_slice(),
            br#"{"id":"1","choices":[{"delta":{},"finish_reason":"stop"}],"error":null}"#,
            br#"{"id":"1","choices":[{"delta":{"content":"{\"error\":1}"}}]}"#,
            b"[DONE]",
        ] {
            assert!(in_band_error(chunk, "Hosted model").is_none());
        }
    }

    #[test]
    fn an_error_line_split_across_chunks_keeps_the_lines_before_it() {
        let mut scan = SseScan::new("Hosted model");
        assert!(matches!(
            scan.scan(&Bytes::from_static(
                b"data: {\"choices\":[]}\n\ndata: {\"err"
            )),
            Scanned::Pass
        ));
        match scan.scan(&Bytes::from_static(
            b"or\":{\"message\":\"cut\",\"type\":\"upstream_stream_error\"}}\n\n",
        )) {
            Scanned::Failed { before, error } => {
                assert!(before.is_empty());
                assert!(error.to_string().contains("(upstream_stream_error): cut"));
            }
            Scanned::Pass => panic!("the error line must fail the stream"),
        }
        assert!(!scan.finished());
    }

    #[test]
    fn done_counts_with_or_without_its_newline() {
        let mut scan = SseScan::new("Hosted model");
        scan.scan(&Bytes::from_static(
            b"data: {\"choices\":[]}\n\ndata: [DONE]",
        ));
        assert!(scan.finished());
    }
}
