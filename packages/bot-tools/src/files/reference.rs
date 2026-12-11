use std::borrow::Cow;

use flow_like_types::bot_message::{CONVERSATION_FILE_APP_PREFIX, WorkspaceHandle};
use flow_like_types::data_classification::DataClassification;
use flow_like_types::{Bytes, mime_guess};
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::env::{FileData, ToolEnv};
use crate::error::{ToolError, ToolResult, code};
use crate::layout::{file_name, inbox_path, normalize_path};

/// One reference for every source of a file.
#[derive(Debug, Clone, PartialEq)]
pub enum FileRef {
    Workspace(String),
    App { app_id: String, path: String },
    Attachment { seq: u64, part: String },
    Handle(WorkspaceHandle),
}

impl FileRef {
    pub fn parse(text: &str) -> ToolResult<Self> {
        let text = text.trim();
        if text.starts_with('{')
            && let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(text)
        {
            return Self::from_value(&value);
        }
        if let Some(rest) = text.strip_prefix('#') {
            return Self::attachment(rest);
        }
        if let Some(rest) = text.strip_prefix("app:") {
            let (app_id, path) = rest.split_once('/').ok_or_else(|| {
                ToolError::invalid(format!(
                    "'{text}' is not 'app:<app_id>/<path>'; a workspace path needs no prefix"
                ))
            })?;
            return Ok(Self::App {
                app_id: app_id.to_string(),
                path: normalize_path(path)?,
            });
        }
        Ok(Self::Workspace(normalize_path(text)?))
    }

    fn attachment(rest: &str) -> ToolResult<Self> {
        let invalid = || {
            ToolError::invalid(format!(
                "'#{rest}' is not a message attachment; expected '#<seq>.a<N>', e.g. '#12.a1'"
            ))
        };
        let (seq, part) = rest.split_once('.').ok_or_else(invalid)?;
        let numbered = part
            .strip_prefix('a')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        match (seq.parse::<u64>(), numbered) {
            (Ok(seq), true) => Ok(Self::Attachment {
                seq,
                part: part.to_string(),
            }),
            _ => Err(invalid()),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Workspace(path) => path.clone(),
            Self::App { app_id, path } => format!("app:{app_id}/{path}"),
            Self::Attachment { seq, part } => format!("#{seq}.{part}"),
            Self::Handle(handle) => format!("{}/{}", handle.app_id, handle.path),
        }
    }

    /// The conversation file this names, as `(conversation id, path)`.
    pub fn conversation_file(&self) -> Option<(&str, &str)> {
        let (app_id, path) = match self {
            Self::App { app_id, path } => (app_id, path),
            Self::Handle(handle) => (&handle.app_id, &handle.path),
            Self::Workspace(_) | Self::Attachment { .. } => return None,
        };
        Some((app_id.strip_prefix(CONVERSATION_FILE_APP_PREFIX)?, path))
    }

    pub fn from_value(value: &Value) -> ToolResult<Self> {
        match value {
            Value::String(text) => Self::parse(text),
            Value::Object(fields) if fields.contains_key("sha256") => {
                WorkspaceHandle::deserialize(value)
                    .map(Self::Handle)
                    .map_err(|error| {
                        ToolError::invalid(format!(
                            "A handle needs app_id, path, bytes, sha256 and mime: {error}"
                        ))
                    })
            }
            Value::Object(fields) => {
                let text = |key: &str| fields.get(key).and_then(Value::as_str);
                match (text("app_id"), text("path")) {
                    (Some(app_id), Some(path)) => Ok(Self::App {
                        app_id: app_id.to_string(),
                        path: normalize_path(path)?,
                    }),
                    _ => Err(ToolError::invalid(
                        "A file object needs app_id and path (or a whole handle)",
                    )),
                }
            }
            other => Err(ToolError::invalid(format!(
                "A file reference is a string or an object, not {other}"
            ))),
        }
    }
}

impl serde::Serialize for FileRef {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Handle(handle) => handle.serialize(serializer),
            other => serializer.serialize_str(&other.label()),
        }
    }
}

impl<'de> Deserialize<'de> for FileRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Self::from_value(&value).map_err(|error| serde::de::Error::custom(error.message))
    }
}

/// Every conversation file `args` names in a form the file tools read, as
/// `(conversation id, path)`: a handle, `{app_id, path}`, `app:<app_id>/<path>` or a handle sent
/// as JSON text.
pub fn conversation_files(args: &Value) -> Vec<(String, String)> {
    fn collect(value: &Value, found: &mut Vec<(String, String)>) {
        if matches!(value, Value::String(_) | Value::Object(_))
            && let Ok(reference) = FileRef::from_value(value)
            && let Some((conversation_id, path)) = reference.conversation_file()
        {
            let file = (conversation_id.to_string(), path.to_string());
            if !found.contains(&file) {
                found.push(file);
            }
        }
        match value {
            Value::Object(fields) => fields.values().for_each(|value| collect(value, found)),
            Value::Array(items) => items.iter().for_each(|item| collect(item, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    collect(args, &mut found);
    found
}

impl JsonSchema for FileRef {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("FileRef")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A file: a workspace path ('bot/notes/a.md'), another app's storage path ('app:<app_id>/<path>' or {app_id, path}) or a handle {app_id, path, bytes, sha256, mime}. A message attachment is read by the handle shown with it as `file = {…}`.",
            "oneOf": [
                { "type": "string" },
                {
                    "type": "object",
                    "properties": {
                        "app_id": { "type": "string" },
                        "path": { "type": "string" },
                        "bytes": { "type": "integer" },
                        "sha256": { "type": "string" },
                        "mime": { "type": "string" }
                    },
                    "required": ["app_id", "path"]
                }
            ]
        })
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The registered `model/*` types where `mime_guess` has a wrong (`.stl` is a certificate trust
/// list there, `.obj` a TGIF drawing) or no entry; they match the UI's 3D viewers.
const MODEL_MIME_TYPES: &[(&str, &str)] = &[
    ("stl", "model/stl"),
    ("obj", "model/obj"),
    ("3mf", "model/3mf"),
];

pub fn guess_mime(path: &str) -> String {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    MODEL_MIME_TYPES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(extension))
        .map(|(_, mime)| *mime)
        .or_else(|| mime_guess::from_path(path).first_raw())
        .unwrap_or("application/octet-stream")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::guess_mime;

    #[test]
    fn three_d_models_get_their_registered_model_types() {
        assert_eq!(guess_mime("out/tetra.stl"), "model/stl");
        assert_eq!(guess_mime("PART.STL"), "model/stl");
        assert_eq!(guess_mime("mesh.obj"), "model/obj");
        assert_eq!(guess_mime("print.3mf"), "model/3mf");
        assert_eq!(guess_mime("scene.glb"), "model/gltf-binary");
        assert_eq!(guess_mime("chart.png"), "image/png");
        assert_eq!(guess_mime("README"), "application/octet-stream");
    }
}

pub fn handle_for(app_id: &str, path: &str, bytes: &[u8], mime: &str) -> WorkspaceHandle {
    WorkspaceHandle {
        app_id: app_id.to_string(),
        path: path.to_string(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(bytes),
        mime: mime.to_string(),
    }
}

/// A durable Markdown destination. The chat resolves it through the app's file permissions.
pub fn markdown_url(handle: &WorkspaceHandle) -> Option<String> {
    if handle.is_conversation_file() {
        return None;
    }
    fn encode_segment(segment: &str) -> String {
        let mut encoded = String::new();
        for byte in segment.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                encoded.push(char::from(byte));
            } else {
                use std::fmt::Write;
                write!(&mut encoded, "%{byte:02X}").expect("write to string");
            }
        }
        encoded
    }
    let path = handle
        .path
        .split('/')
        .map(|segment| encode_segment(&flow_like_storage::decode_path_segment(segment)))
        .collect::<Vec<_>>()
        .join("/");
    Some(format!(
        "storage://apps/{}/app/{path}",
        encode_segment(&handle.app_id)
    ))
}

#[derive(Debug, Clone)]
pub struct ResolvedFile {
    pub app_id: String,
    pub path: String,
    pub name: String,
    pub bytes: Bytes,
    pub mime: String,
    pub classification: Option<DataClassification>,
}

impl ResolvedFile {
    pub fn handle(&self) -> WorkspaceHandle {
        handle_for(&self.app_id, &self.path, &self.bytes, &self.mime)
    }

    pub fn source_key(&self) -> String {
        format!("{}/{}", self.app_id, self.path)
    }
}

pub fn workspace_of(env: &dyn ToolEnv, action: &str) -> ToolResult<String> {
    env.scope()
        .workspace
        .clone()
        .ok_or_else(|| ToolError::no_workspace(action))
}

pub fn require_storage_read(env: &dyn ToolEnv, app_id: &str) -> ToolResult<()> {
    let scope = env.scope();
    if scope.can_read_storage(app_id) {
        return Ok(());
    }
    let reason = if !scope.storage {
        "the bot does not have the storage capability"
    } else {
        "the app is not one of the bot's apps"
    };
    Err(ToolError::refused(format!(
        "Cannot read app '{app_id}': {reason}. Files in the workspace, in messages sent to the bot and handles given to it are always readable"
    )))
}

/// A file the host grants needs no app scope, such as a conversation file, whose membership the
/// host checks when it reads it.
fn require_handle_read(env: &dyn ToolEnv, handle: &WorkspaceHandle) -> ToolResult<()> {
    if env.handle_granted(handle) {
        return Ok(());
    }
    require_storage_read(env, &handle.app_id)
}

/// A file named by app and path is granted the way its handle would be.
fn require_app_read(env: &dyn ToolEnv, app_id: &str, path: &str) -> ToolResult<()> {
    require_handle_read(
        env,
        &WorkspaceHandle {
            app_id: app_id.to_string(),
            path: path.to_string(),
            bytes: 0,
            sha256: String::new(),
            mime: String::new(),
        },
    )
}

async fn read_whole(
    env: &dyn ToolEnv,
    app_id: &str,
    path: &str,
    max_bytes: u64,
) -> ToolResult<FileData> {
    let data = env
        .read_file(app_id, path, max_bytes)
        .await?
        .ok_or_else(|| ToolError::not_found(format!("No file '{path}' in app '{app_id}'")))?;
    if data.size > max_bytes || data.bytes.len() as u64 > max_bytes {
        return Err(ToolError::new(
            code::TOO_LARGE,
            format!(
                "'{path}' is {} bytes; this tool reads at most {max_bytes}",
                data.size
            ),
        ));
    }
    Ok(data)
}

fn resolved(app_id: &str, path: &str, data: FileData) -> ResolvedFile {
    let mime = data.mime.unwrap_or_else(|| guess_mime(path));
    ResolvedFile {
        app_id: app_id.to_string(),
        path: path.to_string(),
        name: file_name(path).to_string(),
        bytes: data.bytes,
        mime,
        classification: data.classification,
    }
}

pub async fn resolve(
    env: &dyn ToolEnv,
    reference: &FileRef,
    max_bytes: u64,
) -> ToolResult<ResolvedFile> {
    match reference {
        FileRef::Workspace(path) => {
            let workspace = workspace_of(env, "read workspace files")?;
            let data = read_whole(env, &workspace, path, max_bytes).await?;
            Ok(resolved(&workspace, path, data))
        }
        FileRef::App { app_id, path } => {
            require_app_read(env, app_id, path)?;
            let data = read_whole(env, app_id, path, max_bytes).await?;
            Ok(resolved(app_id, path, data))
        }
        FileRef::Handle(handle) => resolve_handle(env, handle, max_bytes).await,
        FileRef::Attachment { seq, part } => resolve_attachment(env, *seq, part, max_bytes).await,
    }
}

/// Where a reference points, after the access checks a read makes; nothing is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub app_id: String,
    pub path: String,
    pub name: String,
}

impl Located {
    fn new(app_id: &str, path: &str, name: &str) -> Self {
        Self {
            app_id: app_id.to_string(),
            path: path.to_string(),
            name: name.to_string(),
        }
    }
}

pub async fn locate(env: &dyn ToolEnv, reference: &FileRef) -> ToolResult<Located> {
    match reference {
        FileRef::Workspace(path) => {
            let workspace = workspace_of(env, "read workspace files")?;
            Ok(Located::new(&workspace, path, file_name(path)))
        }
        FileRef::App { app_id, path } => {
            require_app_read(env, app_id, path)?;
            Ok(Located::new(app_id, path, file_name(path)))
        }
        FileRef::Handle(handle) => {
            require_handle_read(env, handle)?;
            Ok(Located::new(
                &handle.app_id,
                &handle.path,
                file_name(&handle.path),
            ))
        }
        FileRef::Attachment { seq, part } => {
            let attachment = message_attachment(env, *seq, part).await?;
            Ok(Located::new(
                &attachment.handle.app_id,
                &attachment.handle.path,
                &attachment.name,
            ))
        }
    }
}

async fn message_attachment(
    env: &dyn ToolEnv,
    seq: u64,
    part: &str,
) -> ToolResult<crate::env::Attachment> {
    env.message_attachment(seq, part).await?.ok_or_else(|| {
        ToolError::not_found(format!(
            "'#{seq}.{part}' cannot be read here. Pass the attachment's handle instead: the `file = {{…}}` value shown with it"
        ))
    })
}

async fn resolve_handle(
    env: &dyn ToolEnv,
    handle: &WorkspaceHandle,
    max_bytes: u64,
) -> ToolResult<ResolvedFile> {
    require_handle_read(env, handle)?;
    let data = read_whole(env, &handle.app_id, &handle.path, max_bytes).await?;
    if !handle.sha256.is_empty() && sha256_hex(&data.bytes) != handle.sha256.to_lowercase() {
        return Err(ToolError::new(
            code::HANDLE_MISMATCH,
            format!(
                "'{}' changed since the handle was made (sha256 differs); ask for a fresh handle",
                handle.path
            ),
        ));
    }
    Ok(resolved(&handle.app_id, &handle.path, data))
}

async fn resolve_attachment(
    env: &dyn ToolEnv,
    seq: u64,
    part: &str,
    max_bytes: u64,
) -> ToolResult<ResolvedFile> {
    let attachment = message_attachment(env, seq, part).await?;
    let source = &attachment.handle;
    let workspace = env.scope().workspace.clone();
    let Some(workspace) = workspace else {
        let data = read_whole(env, &source.app_id, &source.path, max_bytes).await?;
        return Ok(resolved(&source.app_id, &source.path, data));
    };
    if source.app_id == workspace {
        let data = read_whole(env, &workspace, &source.path, max_bytes).await?;
        return Ok(resolved(&workspace, &source.path, data));
    }
    let copy = inbox_path(seq, part, &attachment.name);
    if env.stat_file(&workspace, &copy).await?.is_some() {
        let data = read_whole(env, &workspace, &copy, max_bytes).await?;
        return Ok(resolved(&workspace, &copy, data));
    }
    let data = read_whole(env, &source.app_id, &source.path, max_bytes).await?;
    let mime = data.mime.clone().unwrap_or_else(|| source.mime.clone());
    env.write_workspace(&copy, data.bytes.clone(), &mime)
        .await?;
    Ok(resolved(
        &workspace,
        &copy,
        FileData {
            mime: Some(mime),
            ..data
        },
    ))
}
