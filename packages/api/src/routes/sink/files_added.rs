//! Storage event workers report the files written into watched folders of apps' storage, so the
//! Events watching those folders run. Workers send only files of watched folders; the API picks
//! the Events again from its own watcher list.

use super::trigger::{SinkTriggerClaims, authenticate_registered};
use crate::{error::ApiError, push_trigger, state::AppState};
use axum::{Json, extract::State, http::HeaderMap};
use flow_like_file_accounting::folder_watch::{self, AddedObject, MAX_FILES_PER_REPORT};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Files written into apps' storage.
#[derive(Debug, Deserialize, ToSchema)]
pub struct FilesAddedReport {
    /// At most 500 files per report.
    pub files: Vec<AddedFileReport>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AddedFileReport {
    /// Object key of the file, `apps/<app_id>/upload/<path>`.
    pub key: String,
    /// Size in bytes.
    pub size: u64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FilesAddedResponse {
    /// How many Events started or queued a run for the reported files.
    pub signalled: usize,
}

/// The reported files the token may report: files of apps' storage, of the apps it names.
fn admitted(claims: &SinkTriggerClaims, files: Vec<AddedFileReport>) -> Vec<AddedObject> {
    files
        .into_iter()
        .filter(|file| {
            folder_watch::upload(&file.key).is_some_and(|upload| {
                claims
                    .app_ids
                    .as_ref()
                    .is_none_or(|apps| apps.iter().any(|app| app == upload.app_id))
            })
        })
        .map(|file| AddedObject {
            key: file.key,
            size: file.size,
        })
        .collect()
}

/// POST /sink/trigger/files
///
/// Storage services report files added to a folder of an app's storage, so the Events that
/// watch the folder run. Each Event starts at most one run at a time; files reported while it
/// runs start one follow-up run that lists them. Only sink service tokens registered for
/// `files_added` may report.
#[utoipa::path(
    post,
    path = "/sink/trigger/files",
    tag = "sink",
    request_body = FilesAddedReport,
    responses(
        (status = 200, description = "The files were matched against the watched folders. `signalled` counts the Events that started or queued a run.", body = FilesAddedResponse),
        (status = 400, description = "More than 500 files in one report"),
        (status = 401, description = "Missing, invalid, unregistered or revoked token"),
        (status = 403, description = "The token may not report added files")
    ),
    security(
        ("bearer_auth" = [])
    )
)]
#[tracing::instrument(name = "POST /sink/trigger/files", skip_all)]
pub async fn report_files_added(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(report): Json<FilesAddedReport>,
) -> Result<Json<FilesAddedResponse>, ApiError> {
    let claims = authenticate_registered(
        &state,
        &headers,
        push_trigger::FILES_ADDED,
        "Folder triggers are disabled",
    )
    .await?;
    if report.files.len() > MAX_FILES_PER_REPORT {
        return Err(ApiError::bad_request(format!(
            "A report lists at most {MAX_FILES_PER_REPORT} files, this one {}",
            report.files.len()
        )));
    }
    let added = admitted(&claims, report.files);
    let signalled = push_trigger::files_added(&state, &added).await;
    Ok(Json(FilesAddedResponse { signalled }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(app_ids: Option<Vec<&str>>) -> SinkTriggerClaims {
        SinkTriggerClaims {
            sub: "sink-trigger".into(),
            iss: "flow-like".into(),
            jti: Some("jti".into()),
            sink_types: vec![push_trigger::FILES_ADDED.into()],
            app_ids: app_ids.map(|ids| ids.into_iter().map(str::to_owned).collect()),
            iat: 0,
            exp: None,
        }
    }

    fn report(keys: &[&str]) -> Vec<AddedFileReport> {
        keys.iter()
            .map(|key| AddedFileReport {
                key: (*key).into(),
                size: 1,
            })
            .collect()
    }

    #[test]
    fn only_storage_files_of_the_tokens_apps_are_admitted() {
        let keys = [
            "apps/a/upload/in/x.pdf",
            "apps/b/upload/y.pdf",
            "apps/a/storage/z.bin",
            "users/u/apps/a/upload/w.pdf",
        ];
        let all: Vec<String> = admitted(&claims(None), report(&keys))
            .into_iter()
            .map(|object| object.key)
            .collect();
        assert_eq!(all, ["apps/a/upload/in/x.pdf", "apps/b/upload/y.pdf"]);
        let scoped: Vec<String> = admitted(&claims(Some(vec!["b"])), report(&keys))
            .into_iter()
            .map(|object| object.key)
            .collect();
        assert_eq!(scoped, ["apps/b/upload/y.pdf"]);
    }

    #[test]
    fn the_route_checks_a_registered_token_before_it_signals() {
        let source = include_str!("files_added.rs");
        let handler = source
            .split_once("pub async fn report_files_added(")
            .unwrap()
            .1;
        let auth = handler.find("authenticate_registered(").unwrap();
        let signal = handler.find("push_trigger::files_added(").unwrap();
        assert!(auth < signal);
    }
}
