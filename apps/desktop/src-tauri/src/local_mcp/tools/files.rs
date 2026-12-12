use super::{
    AppTarget, Ctx, Effect, Tool, app_object, boolean, err, optional_string, required, string, tool,
};
use crate::{functions::flow::storage, state::TauriFlowLikeState};
use flow_like::flow_like_storage::object_store::ObjectStoreExt;
use flow_like::{
    flow_like_storage::{Path, files::store::FlowLikeStore},
    utils::storage::{construct_storage, construct_user_storage},
};
use flow_like_types::base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::StreamExt;
use reqwest::Method;
use serde_json::{Value, json};
use std::path::PathBuf;

const MAX_READ_BYTES: u64 = 4 * 1024 * 1024;
const MAX_TRANSFER_BYTES: u64 = 512 * 1024 * 1024;
const MAX_DELETE_PREFIXES: usize = 200;

struct Scope {
    target: AppTarget,
    user: bool,
}

impl Scope {
    async fn resolve(ctx: &Ctx, args: &Value) -> Result<Self, String> {
        Ok(Self {
            target: AppTarget::resolve(ctx, args).await?,
            user: boolean(args, "user_scoped", "userScoped", false),
        })
    }

    fn suffix(&self, tail: &str) -> String {
        format!("/data{}{tail}", if self.user { "/user" } else { "" })
    }

    async fn local_path(&self, prefix: &str) -> Result<(FlowLikeStore, Path), String> {
        let app_id = self.target.app_id.as_str();
        if app_id.is_empty()
            || !app_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err(format!("Invalid storage app id '{app_id}'."));
        }
        let state = TauriFlowLikeState::construct(&self.target.session.app_handle)
            .await
            .map_err(err)?;
        let sub = self.target.session.subject.as_deref().unwrap_or("local");
        let construct = |prefix: &str| {
            let state = state.clone();
            let prefix = prefix.to_owned();
            let app_id = app_id.to_owned();
            let sub = sub.to_owned();
            let user = self.user;
            async move {
                if user {
                    construct_user_storage(&state, &sub, &app_id, &prefix).await
                } else {
                    construct_storage(&state, &app_id, &prefix).await
                }
            }
        };
        let (store, base) = construct("").await.map_err(err)?;
        let (_, path) = construct(prefix).await.map_err(err)?;
        if !path.prefix_matches(&base) {
            return Err(format!(
                "Storage path '{prefix}' is outside the current app and user."
            ));
        }
        Ok((store, path))
    }

    async fn download_url(&self, path: &str) -> Result<reqwest::Url, String> {
        let downloads = self
            .target
            .hub(
                Method::POST,
                &self.suffix("/download"),
                Some(&json!({"prefixes": [path]})),
            )
            .await?;
        let file = first_file(&downloads, path)?;
        signed_url(
            file["url"]
                .as_str()
                .ok_or_else(|| format!("Storage returned no download URL for '{path}'."))?,
        )
    }

    async fn fetch(&self, path: &str, max: u64) -> Result<Vec<u8>, String> {
        if self.target.local {
            let (store, object_path) = self.local_path(path).await?;
            let object = store.as_generic().get(&object_path).await.map_err(err)?;
            return flow_like::flow_like_storage::files::bounded::read_object(object, max)
                .await
                .map_err(|error| format!("Could not read '{path}': {error}"));
        }
        let mut response = self.get_signed(path).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| format!("Download of '{path}' was interrupted: {error}"))?
        {
            if (bytes.len() + chunk.len()) as u64 > max {
                return Err(format!("'{path}' exceeds the {max} byte limit."));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn get_signed(&self, path: &str) -> Result<reqwest::Response, String> {
        let url = self.download_url(path).await?;
        let response = self
            .target
            .session
            .client()
            .get(url)
            .send()
            .await
            .map_err(|error| format!("Download of '{path}' failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "Download of '{path}' returned HTTP {}.",
                response.status().as_u16()
            ));
        }
        Ok(response)
    }

    async fn upload(&self, path: &str, bytes: Vec<u8>) -> Result<(), String> {
        if self.target.local {
            let (store, object_path) = self.local_path(path).await?;
            self.target.session.assert_current_profile().await?;
            return store
                .put(&object_path, bytes)
                .await
                .map(|_| ())
                .map_err(|error| format!("Could not write '{path}': {error}"));
        }
        let uploads = self
            .target
            .hub(
                Method::PUT,
                &self.suffix(""),
                Some(&json!({"prefixes": [path], "sizes": [bytes.len()]})),
            )
            .await?;
        let file = first_file(&uploads, path)?;
        let url = signed_url(
            file["url"]
                .as_str()
                .ok_or_else(|| format!("Storage returned no upload URL for '{path}'."))?,
        )?;
        self.target.session.assert_current_profile().await?;
        let client = self.target.session.client();
        let request = if let Some(fields) = file["fields"].as_object() {
            let mut form = reqwest::multipart::Form::new();
            for (key, value) in fields {
                let value = value
                    .as_str()
                    .ok_or("Storage returned an invalid upload policy.")?;
                form = form.text(key.clone(), value.to_owned());
            }
            let name = path.rsplit('/').next().unwrap_or("file").to_owned();
            form = form.part(
                "file",
                reqwest::multipart::Part::bytes(bytes).file_name(name),
            );
            client.post(url).multipart(form)
        } else {
            let azure = url.host_str().is_some_and(|host| {
                host.ends_with(".blob.core.windows.net")
                    || host.ends_with(".blob.core.usgovcloudapi.net")
                    || host.ends_with(".blob.core.chinacloudapi.cn")
            });
            let mut request = client
                .put(url)
                .header("Content-Type", "application/octet-stream");
            if azure {
                request = request.header("x-ms-blob-type", "BlockBlob");
            }
            request.body(bytes)
        };
        let response = request
            .send()
            .await
            .map_err(|error| format!("Upload of '{path}' failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "Upload of '{path}' returned HTTP {}.",
                response.status().as_u16()
            ));
        }
        Ok(())
    }
}

fn first_file<'a>(value: &'a Value, path: &str) -> Result<&'a Value, String> {
    let file = value
        .as_array()
        .and_then(|files| {
            files
                .iter()
                .find(|file| file["prefix"] == path)
                .or_else(|| files.first())
        })
        .ok_or_else(|| format!("Storage returned no result for '{path}'."))?;
    if file["error"].is_string() {
        return Err(format!("The storage provider could not resolve '{path}'."));
    }
    Ok(file)
}

fn signed_url(raw: &str) -> Result<reqwest::Url, String> {
    let url =
        reqwest::Url::parse(raw).map_err(|_| "Storage returned an invalid URL.".to_string())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Storage returned an unsupported URL.".into());
    }
    Ok(url)
}

fn file_path(args: &Value) -> Result<String, String> {
    let path = required(args, "path", "path")?;
    if path.ends_with('/') || path.rsplit('/').next().unwrap_or("").is_empty() {
        return Err(format!("path '{path}' must include a file name."));
    }
    Ok(path)
}

fn absolute(args: &Value, key: &str) -> Result<PathBuf, String> {
    let raw = required(args, key, key)?;
    let path = PathBuf::from(&raw);
    if !path.is_absolute() {
        return Err(format!("{key} '{raw}' must be an absolute path."));
    }
    Ok(path)
}

async fn list_files(ctx: Ctx, args: Value) -> Result<Value, String> {
    let scope = Scope::resolve(&ctx, &args).await?;
    let prefix = string(&args, "prefix", "prefix").unwrap_or("").to_owned();
    let items = if scope.target.local {
        scope.local_path(&prefix).await?;
        let handle = scope.target.app();
        let app_id = scope.target.app_id.clone();
        let items = if scope.user {
            storage::storage_user_list(handle, app_id, prefix.clone()).await
        } else {
            storage::storage_list(handle, app_id, prefix.clone()).await
        };
        super::to_json(items.map_err(err)?)?
    } else {
        scope
            .target
            .hub(
                Method::POST,
                &scope.suffix("/list"),
                Some(&json!({"prefix": prefix})),
            )
            .await?
    };
    if !items.is_array() {
        return Err(format!(
            "Storage returned an invalid file list for '{prefix}'."
        ));
    }
    Ok(
        json!({"app_id": scope.target.app_id, "prefix": prefix, "user_scoped": scope.user, "items": items}),
    )
}

async fn read_file(ctx: Ctx, args: Value) -> Result<Value, String> {
    let scope = Scope::resolve(&ctx, &args).await?;
    let path = file_path(&args)?;
    let bytes = scope.fetch(&path, MAX_READ_BYTES).await.map_err(|error| {
        format!("{error} read_file returns at most {MAX_READ_BYTES} bytes; use download_file for larger files.")
    })?;
    let size = bytes.len();
    Ok(match String::from_utf8(bytes) {
        Ok(text) => json!({"path": path, "encoding": "utf8", "size": size, "content": text}),
        Err(error) => json!({
            "path": path,
            "encoding": "base64",
            "size": size,
            "content": STANDARD.encode(error.into_bytes()),
        }),
    })
}

async fn load_source(path: &PathBuf) -> Result<Vec<u8>, String> {
    let metadata = tokio::fs::metadata(path)
        .await
        .map_err(|error| format!("Cannot read source_path '{}': {error}", path.display()))?;
    if !metadata.is_file() {
        return Err(format!("source_path '{}' is not a file.", path.display()));
    }
    if metadata.len() > MAX_TRANSFER_BYTES {
        return Err(format!(
            "source_path '{}' is {} bytes; the limit is {MAX_TRANSFER_BYTES}.",
            path.display(),
            metadata.len()
        ));
    }
    tokio::fs::read(path)
        .await
        .map_err(|error| format!("Cannot read source_path '{}': {error}", path.display()))
}

async fn write_file(ctx: Ctx, args: Value) -> Result<Value, String> {
    let scope = Scope::resolve(&ctx, &args).await?;
    let path = file_path(&args)?;
    let text = args.get("text").filter(|value| !value.is_null());
    let base64 = optional_string(&args, "base64");
    let source = optional_string(&args, "source_path");
    if usize::from(text.is_some()) + usize::from(base64.is_some()) + usize::from(source.is_some())
        != 1
    {
        return Err("Pass exactly one of text, base64 or source_path.".into());
    }
    let bytes = if let Some(text) = text {
        text.as_str()
            .ok_or("text must be a string.")?
            .as_bytes()
            .to_vec()
    } else if let Some(encoded) = base64 {
        STANDARD
            .decode(encoded.trim())
            .map_err(|error| format!("base64 is invalid: {error}"))?
    } else {
        load_source(&absolute(&args, "source_path")?).await?
    };
    if bytes.len() as u64 > MAX_TRANSFER_BYTES {
        return Err(format!(
            "'{path}' is {} bytes; the limit is {MAX_TRANSFER_BYTES}.",
            bytes.len()
        ));
    }
    let size = bytes.len();
    scope.upload(&path, bytes).await?;
    Ok(
        json!({"status": "ok", "app_id": scope.target.app_id, "path": path, "bytes": size, "user_scoped": scope.user}),
    )
}

async fn write_stream(
    scope: &Scope,
    path: &str,
    destination: &PathBuf,
    partial: &PathBuf,
) -> Result<u64, String> {
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(partial)
        .await
        .map_err(|error| format!("Cannot create '{}': {error}", partial.display()))?;
    let mut written = 0u64;
    let mut sink = |chunk: &[u8]| {
        written += chunk.len() as u64;
        if written > MAX_TRANSFER_BYTES {
            Err(format!(
                "'{path}' exceeds the {MAX_TRANSFER_BYTES} byte download limit."
            ))
        } else {
            Ok(())
        }
    };
    if scope.target.local {
        let (store, object_path) = scope.local_path(path).await?;
        let object = store.as_generic().get(&object_path).await.map_err(err)?;
        let mut stream = object.into_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| format!("Could not read '{path}': {error}"))?;
            sink(&chunk)?;
            file.write_all(&chunk).await.map_err(err)?;
        }
    } else {
        let mut response = scope.get_signed(path).await?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| format!("Download of '{path}' was interrupted: {error}"))?
        {
            sink(&chunk)?;
            file.write_all(&chunk).await.map_err(err)?;
        }
    }
    file.flush().await.map_err(err)?;
    drop(file);
    tokio::fs::rename(partial, destination)
        .await
        .map_err(|error| {
            format!(
                "Cannot move download to '{}': {error}",
                destination.display()
            )
        })?;
    Ok(written)
}

async fn download_file(ctx: Ctx, args: Value) -> Result<Value, String> {
    let scope = Scope::resolve(&ctx, &args).await?;
    let path = file_path(&args)?;
    let destination = absolute(&args, "destination_path")?;
    let overwrite = boolean(&args, "overwrite", "overwrite", false);
    match tokio::fs::metadata(&destination).await {
        Ok(metadata) if metadata.is_dir() => {
            return Err(format!(
                "destination_path '{}' is a directory.",
                destination.display()
            ));
        }
        Ok(_) if !overwrite => {
            return Err(format!(
                "destination_path '{}' already exists. Pass overwrite=true to replace it.",
                destination.display()
            ));
        }
        _ => {}
    }
    let name = destination
        .file_name()
        .ok_or_else(|| {
            format!(
                "destination_path '{}' has no file name.",
                destination.display()
            )
        })?
        .to_string_lossy()
        .into_owned();
    if let Some(parent) = destination.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| format!("Cannot create '{}': {error}", parent.display()))?;
    }
    let partial =
        destination.with_file_name(format!(".{name}.{}.part", flow_like_types::create_id()));
    let result = write_stream(&scope, &path, &destination, &partial).await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&partial).await;
    }
    let bytes = result?;
    Ok(
        json!({"status": "ok", "path": path, "destination_path": destination.display().to_string(), "bytes": bytes}),
    )
}

async fn delete_files(ctx: Ctx, args: Value) -> Result<Value, String> {
    let scope = Scope::resolve(&ctx, &args).await?;
    let prefixes = args
        .get("prefixes")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if prefixes.is_empty() || prefixes.len() > MAX_DELETE_PREFIXES {
        return Err(format!(
            "prefixes must hold 1 to {MAX_DELETE_PREFIXES} paths."
        ));
    }
    if prefixes
        .iter()
        .any(|prefix| prefix.trim_matches('/').is_empty())
    {
        return Err(
            "An empty prefix would delete the whole storage area; pass explicit paths.".into(),
        );
    }
    for prefix in &prefixes {
        scope.local_path(prefix).await?;
    }
    scope.target.session.assert_current_profile().await?;
    if !scope.target.local {
        scope
            .target
            .hub(
                Method::DELETE,
                &scope.suffix(""),
                Some(&json!({"prefixes": prefixes})),
            )
            .await?;
    }
    let handle = scope.target.app();
    let app_id = scope.target.app_id.clone();
    let local = if scope.user {
        storage::storage_user_remove(handle, app_id, prefixes.clone()).await
    } else {
        storage::storage_remove(handle, app_id, prefixes.clone()).await
    };
    if scope.target.local {
        local.map_err(err)?;
    }
    Ok(
        json!({"status": "ok", "app_id": scope.target.app_id, "deleted": prefixes, "user_scoped": scope.user}),
    )
}

async fn rename_file(ctx: Ctx, args: Value) -> Result<Value, String> {
    let scope = Scope::resolve(&ctx, &args).await?;
    let path = required(&args, "path", "path")?;
    let new_name = required(&args, "new_name", "newName")?;
    let is_dir = boolean(&args, "is_dir", "isDir", false);
    scope.local_path(&path).await?;
    scope.target.session.assert_current_profile().await?;
    if scope.target.local {
        let handle = scope.target.app();
        let app_id = scope.target.app_id.clone();
        if scope.user {
            storage::storage_user_rename(handle, app_id, path.clone(), new_name.clone(), is_dir)
                .await
        } else {
            storage::storage_rename(handle, app_id, path.clone(), new_name.clone(), is_dir).await
        }
        .map_err(err)?;
    } else {
        scope
            .target
            .hub(
                Method::POST,
                &scope.suffix("/rename"),
                Some(&json!({"prefix": path, "new_name": new_name, "is_dir": is_dir})),
            )
            .await?;
    }
    Ok(json!({"status": "ok", "app_id": scope.target.app_id, "path": path, "new_name": new_name}))
}

fn user_scoped() -> Value {
    json!({"type": "boolean", "description": "Use the per-user storage area instead of the app area. Default false."})
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "list_files",
            Effect::Read,
            "List files and folders under a prefix in an app's storage.",
            app_object(
                json!({
                    "prefix": {"type": "string", "description": "Folder prefix, empty for the root."},
                    "user_scoped": user_scoped(),
                }),
                &[],
            ),
            list_files,
        ),
        tool(
            "read_file",
            Effect::Read,
            "Read a file from an app's storage as UTF-8 text, or base64 when it is binary (see the encoding field). Limited to 4 MiB; use download_file for larger files.",
            app_object(
                json!({"path": {"type": "string"}, "user_scoped": user_scoped()}),
                &["path"],
            ),
            read_file,
        )
        .large(),
        tool(
            "write_file",
            Effect::Write,
            "Create or overwrite a file in an app's storage. Pass exactly one of text, base64, or source_path (absolute path of a file on this machine, best for large or binary uploads, up to 512 MiB).",
            app_object(
                json!({
                    "path": {"type": "string", "description": "Destination path in storage, including the file name."},
                    "text": {"type": "string"},
                    "base64": {"type": "string"},
                    "source_path": {"type": "string", "description": "Absolute path of a local file to upload."},
                    "user_scoped": user_scoped(),
                }),
                &["path"],
            ),
            write_file,
        ),
        tool(
            "download_file",
            Effect::Write,
            "Copy a file from an app's storage to an absolute path on this machine. Refuses to replace an existing file unless overwrite is true; missing parent folders are created.",
            app_object(
                json!({
                    "path": {"type": "string"},
                    "destination_path": {"type": "string", "description": "Absolute local file path."},
                    "overwrite": {"type": "boolean", "description": "Replace an existing file. Default false."},
                    "user_scoped": user_scoped(),
                }),
                &["path", "destination_path"],
            ),
            download_file,
        ),
        tool(
            "delete_files",
            Effect::Destructive,
            "Permanently delete files or whole folders from an app's storage. Each prefix removes everything beneath it; this cannot be undone.",
            app_object(
                json!({
                    "prefixes": {"type": "array", "items": {"type": "string"}, "description": "Files or folder prefixes, at most 200."},
                    "user_scoped": user_scoped(),
                }),
                &["prefixes"],
            ),
            delete_files,
        ),
        tool(
            "rename_file",
            Effect::Write,
            "Rename a file or folder in an app's storage within its current folder. new_name is the new last segment only, not a path.",
            app_object(
                json!({
                    "path": {"type": "string"},
                    "new_name": {"type": "string"},
                    "is_dir": {"type": "boolean", "description": "True when path is a folder. Default false."},
                    "user_scoped": user_scoped(),
                }),
                &["path", "new_name"],
            ),
            rename_file,
        ),
    ]
}
