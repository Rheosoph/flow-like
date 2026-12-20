//! Multipart temporary uploads: large files go to storage in signed parts, straight
//! from the browser. The API mints the upload, signs parts on demand (signed URLs
//! die with the credential that signed them, so a 5 GiB upload outlives any batch
//! signed up front) and completes it from the store's own record of the parts.

use super::{
    DEFAULT_DOWNLOAD_TTL_SECS, MAX_DOWNLOAD_TTL_SECS, MAX_TEMPORARY_UPLOAD_BYTES,
    TemporaryFileResponse, UPLOAD_TTL_SECS, filename_extension, resolve_content_type,
    sanitize_path_segment, sign_temporary_upload, temporary_upload_key,
};
use crate::error::ApiError;
use crate::state::AppState;
use crate::utils::content_disposition::content_disposition;
use crate::{auth::AppUser, ensure_permission, permission::role_permission::RolePermissions};
use axum::{Extension, Json, extract::State};
use chrono::{Duration as ChronoDuration, Utc};
use flow_like_storage::{Path as FLPath, files::store::FlowLikeStore};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use utoipa::ToSchema;

#[cfg(feature = "azure")]
mod azure;
#[cfg(all(test, feature = "aws"))]
mod live_tests;
#[cfg(feature = "aws")]
mod s3;

/// Every part but the last has exactly this size; R2 rejects uneven parts.
pub const MULTIPART_PART_SIZE: u64 = 16 * 1024 * 1024;
const MAX_PARTS_PER_SIGN_REQUEST: usize = 100;
const MAX_UPLOAD_ID_LEN: usize = 1024;
const MAX_KEY_LEN: usize = 1024;
const MAX_FILENAME_CHARS: usize = 255;
#[cfg(any(feature = "aws", feature = "azure"))]
const CONTROL_REQUEST_TTL: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartRequest {
    /// Optional app id. When set, the upload is created under the app-scoped temporary invoke prefix.
    pub app_id: Option<String>,
    /// Optional file extension (e.g. "png"). Will be sanitized (alnum only).
    pub extension: Option<String>,
    /// Optional explicit content-type; falls back to extension mapping or octet-stream.
    pub content_type: Option<String>,
    /// Original file name. Kept as the download name of the stored file.
    pub filename: Option<String>,
    /// Exact size of the file in bytes.
    pub size: u64,
    /// Optional custom download TTL in seconds (capped at 31 days).
    pub download_ttl_secs: Option<u64>,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartSession {
    pub upload_id: String,
    /// Size of every part except the last, in bytes.
    pub part_size: u64,
    pub part_count: u32,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartResponse {
    #[serde(flatten)]
    pub file: TemporaryFileResponse,
    /// Present when the file goes up in parts. Without it, upload the whole file to `uploadUrl`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multipart: Option<TemporaryMultipartSession>,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartPartsRequest {
    pub key: String,
    pub upload_id: String,
    /// The size the upload was started with.
    pub size: u64,
    /// Part numbers to sign, 1-based, at most 100 per request.
    pub part_numbers: Vec<u32>,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartPart {
    pub part_number: u32,
    /// Send the part's bytes to this URL with PUT and no extra headers.
    pub url: String,
    pub expires_at: String,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartPartsResponse {
    pub parts: Vec<TemporaryMultipartPart>,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartCompleteRequest {
    pub key: String,
    pub upload_id: String,
    pub size: u64,
    /// Content type for stores that set it when the upload completes.
    pub content_type: Option<String>,
    /// Original file name for stores that set it when the upload completes.
    pub filename: Option<String>,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartCompleteResponse {
    pub key: String,
    pub size: u64,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartAbortRequest {
    pub key: String,
    pub upload_id: String,
}

#[derive(Clone, Deserialize, Serialize, Debug, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TemporaryMultipartAbortResponse {
    /// False when this storage has nothing to abort.
    pub aborted: bool,
}

#[utoipa::path(
    post,
    path = "/tmp/multipart",
    tag = "tmp",
    request_body = TemporaryMultipartRequest,
    responses(
        (status = 200, description = "Large temporary upload started; upload it in parts, or as one file when no parts are returned", body = TemporaryMultipartResponse),
        (status = 400, description = "The file is larger than temporary uploads allow"),
        (status = 401, description = "Unauthorized"),
        (status = 500, description = "Internal server error")
    ),
    security(
        ("bearer_auth" = [])
    )
)]
#[tracing::instrument(
    name = "POST /tmp/multipart",
    skip(state, user, request),
    fields(user_sub = tracing::field::Empty, key = tracing::field::Empty, size = request.size)
)]
pub async fn create_multipart_upload(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(request): Json<TemporaryMultipartRequest>,
) -> Result<Json<TemporaryMultipartResponse>, ApiError> {
    let sub = user.sub()?;
    if let Some(app_id) = request.app_id.as_deref() {
        ensure_permission!(user, app_id, &state, RolePermissions::ExecuteEvents);
    }
    let plan = (request.size > 0)
        .then(|| PartPlan::new(request.size))
        .transpose()?;

    let now_utc = Utc::now();
    let extension = request
        .extension
        .as_deref()
        .map(str::trim)
        .filter(|extension| !extension.is_empty())
        .or_else(|| filename_extension(request.filename.as_deref()));
    let key = temporary_upload_key(&sub, request.app_id.as_deref(), extension, now_utc);
    let content_type = resolve_content_type(&key, request.content_type.as_deref());
    let download_ttl = request
        .download_ttl_secs
        .unwrap_or(DEFAULT_DOWNLOAD_TTL_SECS)
        .min(MAX_DOWNLOAD_TTL_SECS);

    tracing::Span::current().record("user_sub", sub.as_str());
    tracing::Span::current().record("key", key.as_str());

    let master = state.master_credentials().await?;
    let store = master.to_store(false).await?;
    let path = FLPath::from(key.clone());
    let file = sign_temporary_upload(
        &store,
        key,
        content_type.clone(),
        request.app_id.is_some(),
        download_ttl,
        now_utc,
        false,
    )
    .await?;

    let multipart = match (plan, MultipartBackend::for_store(&store, &path).await?) {
        (Some(plan), Some(backend)) => {
            let disposition = inline_disposition(request.filename.as_deref());
            let upload_id = backend.create(content_type.as_ref(), &disposition).await?;
            Some(TemporaryMultipartSession {
                upload_id,
                part_size: MULTIPART_PART_SIZE,
                part_count: plan.part_count,
            })
        }
        _ => None,
    };

    Ok(Json(TemporaryMultipartResponse { file, multipart }))
}

#[utoipa::path(
    post,
    path = "/tmp/multipart/parts",
    tag = "tmp",
    request_body = TemporaryMultipartPartsRequest,
    responses(
        (status = 200, description = "Upload addresses for the requested parts", body = TemporaryMultipartPartsResponse),
        (status = 400, description = "Invalid upload, size or part numbers"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "The upload belongs to someone else"),
        (status = 500, description = "Internal server error")
    ),
    security(
        ("bearer_auth" = [])
    )
)]
#[tracing::instrument(
    name = "POST /tmp/multipart/parts",
    skip(state, user, request),
    fields(key = %request.key, parts = request.part_numbers.len())
)]
pub async fn sign_multipart_parts(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(request): Json<TemporaryMultipartPartsRequest>,
) -> Result<Json<TemporaryMultipartPartsResponse>, ApiError> {
    let path = owned_temporary_path(&user.sub()?, &request.key)?;
    let upload_id = checked_upload_id(&request.upload_id)?;
    let plan = PartPlan::new(request.size)?;
    let parts = plan.requested_parts(&request.part_numbers)?;

    let master = state.master_credentials().await?;
    let ttl = master.signing_ttl(Duration::from_secs(UPLOAD_TTL_SECS));
    let store = master.to_store(false).await?;
    let backend = MultipartBackend::require(&store, &path).await?;
    let urls = backend.sign_parts(upload_id, &parts, ttl).await?;

    let expires_at = (Utc::now()
        + ChronoDuration::from_std(ttl).unwrap_or_else(|_| ChronoDuration::seconds(60)))
    .to_rfc3339();
    let parts = parts
        .iter()
        .zip(urls)
        .map(|(part, url)| TemporaryMultipartPart {
            part_number: part.number,
            url: url.to_string(),
            expires_at: expires_at.clone(),
        })
        .collect();

    Ok(Json(TemporaryMultipartPartsResponse { parts }))
}

#[utoipa::path(
    post,
    path = "/tmp/multipart/complete",
    tag = "tmp",
    request_body = TemporaryMultipartCompleteRequest,
    responses(
        (status = 200, description = "The uploaded parts were joined into the file", body = TemporaryMultipartCompleteResponse),
        (status = 400, description = "Parts are missing, have the wrong size, or the upload no longer exists"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "The upload belongs to someone else"),
        (status = 502, description = "The storage service refused the upload"),
        (status = 500, description = "Internal server error")
    ),
    security(
        ("bearer_auth" = [])
    )
)]
#[tracing::instrument(
    name = "POST /tmp/multipart/complete",
    skip(state, user, request),
    fields(key = %request.key, size = request.size)
)]
pub async fn complete_multipart_upload(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(request): Json<TemporaryMultipartCompleteRequest>,
) -> Result<Json<TemporaryMultipartCompleteResponse>, ApiError> {
    let path = owned_temporary_path(&user.sub()?, &request.key)?;
    let upload_id = checked_upload_id(&request.upload_id)?;
    let plan = PartPlan::new(request.size)?;
    let content_type = resolve_content_type(&request.key, request.content_type.as_deref());
    let disposition = inline_disposition(request.filename.as_deref());

    let master = state.master_credentials().await?;
    let store = master.to_store(false).await?;
    let backend = MultipartBackend::require(&store, &path).await?;
    backend
        .complete(upload_id, &plan, content_type.as_ref(), &disposition)
        .await?;

    Ok(Json(TemporaryMultipartCompleteResponse {
        key: request.key,
        size: request.size,
    }))
}

#[utoipa::path(
    post,
    path = "/tmp/multipart/abort",
    tag = "tmp",
    request_body = TemporaryMultipartAbortRequest,
    responses(
        (status = 200, description = "The upload was cancelled and its parts released", body = TemporaryMultipartAbortResponse),
        (status = 400, description = "Invalid upload"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "The upload belongs to someone else"),
        (status = 500, description = "Internal server error")
    ),
    security(
        ("bearer_auth" = [])
    )
)]
#[tracing::instrument(
    name = "POST /tmp/multipart/abort",
    skip(state, user, request),
    fields(key = %request.key)
)]
pub async fn abort_multipart_upload(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(request): Json<TemporaryMultipartAbortRequest>,
) -> Result<Json<TemporaryMultipartAbortResponse>, ApiError> {
    let path = owned_temporary_path(&user.sub()?, &request.key)?;
    let upload_id = checked_upload_id(&request.upload_id)?;

    let master = state.master_credentials().await?;
    let store = master.to_store(false).await?;
    let Some(backend) = MultipartBackend::for_store(&store, &path).await? else {
        return Ok(Json(TemporaryMultipartAbortResponse { aborted: false }));
    };
    backend.abort(upload_id).await?;

    Ok(Json(TemporaryMultipartAbortResponse { aborted: true }))
}

/// How a file of `size` bytes splits into parts of [`MULTIPART_PART_SIZE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PartPlan {
    size: u64,
    part_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlannedPart {
    pub number: u32,
    pub len: u64,
}

/// A part as the store recorded it; `tag` is what completion names it by.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(feature = "aws", feature = "azure")), allow(dead_code))]
pub(crate) struct StagedPart {
    pub number: u32,
    pub size: u64,
    pub tag: String,
}

impl PartPlan {
    fn new(size: u64) -> Result<Self, ApiError> {
        if size == 0 {
            return Err(ApiError::bad_request(
                "A multipart upload needs at least one byte",
            ));
        }
        if size > MAX_TEMPORARY_UPLOAD_BYTES {
            return Err(ApiError::bad_request(format!(
                "The file is {size} bytes; temporary uploads are limited to {MAX_TEMPORARY_UPLOAD_BYTES} bytes"
            )));
        }
        let part_count = u32::try_from(size.div_ceil(MULTIPART_PART_SIZE))
            .map_err(|_| ApiError::bad_request(format!("{size} bytes need too many parts")))?;
        Ok(Self { size, part_count })
    }

    fn part(&self, number: u32) -> Option<PlannedPart> {
        if number == 0 || number > self.part_count {
            return None;
        }
        let start = u64::from(number - 1) * MULTIPART_PART_SIZE;
        Some(PlannedPart {
            number,
            len: (self.size - start).min(MULTIPART_PART_SIZE),
        })
    }

    #[cfg_attr(not(any(feature = "aws", feature = "azure")), allow(dead_code))]
    fn parts(&self) -> impl Iterator<Item = PlannedPart> + '_ {
        (1..=self.part_count).filter_map(|number| self.part(number))
    }

    fn requested_parts(&self, numbers: &[u32]) -> Result<Vec<PlannedPart>, ApiError> {
        if numbers.is_empty() || numbers.len() > MAX_PARTS_PER_SIGN_REQUEST {
            return Err(ApiError::bad_request(format!(
                "Request between 1 and {MAX_PARTS_PER_SIGN_REQUEST} parts at a time, got {}",
                numbers.len()
            )));
        }
        numbers
            .iter()
            .map(|&number| {
                self.part(number).ok_or_else(|| {
                    ApiError::bad_request(format!(
                        "Part {number} is outside 1..={} for a {} byte upload",
                        self.part_count, self.size
                    ))
                })
            })
            .collect()
    }

    /// Checks the store's record against the plan and returns the part tags in
    /// order. A missing, extra or wrongly sized part fails the whole upload, so
    /// a completed file always has exactly the size it was started with.
    #[cfg_attr(not(any(feature = "aws", feature = "azure")), allow(dead_code))]
    fn verify(&self, mut staged: Vec<StagedPart>) -> Result<Vec<String>, ApiError> {
        staged.sort_by_key(|part| part.number);
        if let Some(extra) = staged.iter().find(|part| part.number > self.part_count) {
            return Err(ApiError::bad_request(format!(
                "Part {} was uploaded, but a {} byte upload has only {} parts",
                extra.number, self.size, self.part_count
            )));
        }
        let mut staged = staged.into_iter().peekable();
        let mut tags = Vec::with_capacity(self.part_count as usize);
        for planned in self.parts() {
            let Some(part) = staged.next_if(|part| part.number == planned.number) else {
                return Err(ApiError::bad_request(format!(
                    "Part {} of {} is missing; upload it before completing",
                    planned.number, self.part_count
                )));
            };
            if part.size != planned.len {
                return Err(ApiError::bad_request(format!(
                    "Part {} is {} bytes, expected {}",
                    part.number, part.size, planned.len
                )));
            }
            tags.push(part.tag);
        }
        Ok(tags)
    }
}

/// The store behind a temporary upload, when it takes signed multipart uploads.
enum MultipartBackend {
    #[cfg(feature = "aws")]
    S3(s3::S3Object),
    #[cfg(feature = "azure")]
    Azure(azure::AzureBlob),
}

impl MultipartBackend {
    #[cfg_attr(
        not(any(feature = "aws", feature = "azure")),
        allow(unused_variables, clippy::unused_async)
    )]
    async fn for_store(store: &FlowLikeStore, path: &FLPath) -> Result<Option<Self>, ApiError> {
        match store {
            #[cfg(feature = "aws")]
            FlowLikeStore::AWS(s3) => Ok(Some(Self::S3(s3::S3Object::resolve(s3, path).await?))),
            #[cfg(feature = "azure")]
            FlowLikeStore::Azure(azure) => Ok(Some(Self::Azure(azure::AzureBlob::new(
                azure.clone(),
                path.clone(),
            )))),
            _ => Ok(None),
        }
    }

    async fn require(store: &FlowLikeStore, path: &FLPath) -> Result<Self, ApiError> {
        Self::for_store(store, path)
            .await?
            .ok_or_else(|| ApiError::bad_request("This storage does not take multipart uploads"))
    }

    #[cfg_attr(
        not(any(feature = "aws", feature = "azure")),
        allow(unused_variables, clippy::unused_async)
    )]
    async fn create(&self, content_type: &str, disposition: &str) -> Result<String, ApiError> {
        match *self {
            #[cfg(feature = "aws")]
            Self::S3(ref object) => object.create(content_type, disposition).await,
            #[cfg(feature = "azure")]
            Self::Azure(_) => Ok(azure::AzureBlob::create()),
        }
    }

    #[cfg_attr(
        not(any(feature = "aws", feature = "azure")),
        allow(unused_variables, clippy::unused_async)
    )]
    async fn sign_parts(
        &self,
        upload_id: &str,
        parts: &[PlannedPart],
        ttl: Duration,
    ) -> Result<Vec<reqwest::Url>, ApiError> {
        match *self {
            #[cfg(feature = "aws")]
            Self::S3(ref object) => object.sign_parts(upload_id, parts, ttl),
            #[cfg(feature = "azure")]
            Self::Azure(ref blob) => blob.sign_parts(upload_id, parts, ttl).await,
        }
    }

    /// Only Azure sets the blob headers at completion; S3 took them at creation.
    #[cfg_attr(not(feature = "azure"), allow(unused_variables))]
    #[cfg_attr(
        not(any(feature = "aws", feature = "azure")),
        allow(clippy::unused_async)
    )]
    async fn complete(
        &self,
        upload_id: &str,
        plan: &PartPlan,
        content_type: &str,
        disposition: &str,
    ) -> Result<(), ApiError> {
        match *self {
            #[cfg(feature = "aws")]
            Self::S3(ref object) => object.complete(upload_id, plan).await,
            #[cfg(feature = "azure")]
            Self::Azure(ref blob) => {
                blob.complete(upload_id, plan, content_type, disposition)
                    .await
            }
        }
    }

    #[cfg_attr(
        not(any(feature = "aws", feature = "azure")),
        allow(unused_variables, clippy::unused_async)
    )]
    async fn abort(&self, upload_id: &str) -> Result<(), ApiError> {
        match *self {
            #[cfg(feature = "aws")]
            Self::S3(ref object) => object.abort(upload_id).await,
            #[cfg(feature = "azure")]
            Self::Azure(_) => Ok(()),
        }
    }
}

/// The key must be one this caller minted: under their own temporary prefix,
/// in the shape `temporary_upload_key` produces.
fn owned_temporary_path(sub: &str, key: &str) -> Result<FLPath, ApiError> {
    let prefix = format!("tmp/user/{}/", sanitize_path_segment(sub, "user"));
    let well_formed = key.len() <= MAX_KEY_LEN
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'-' | b'_'));
    if !well_formed || !key.starts_with(&prefix) || key.len() == prefix.len() {
        return Err(ApiError::forbidden(
            "This upload does not belong to the signed-in user",
        ));
    }
    FLPath::parse(key)
        .map_err(|error| ApiError::bad_request(format!("Upload key '{key}' is invalid: {error}")))
}

fn checked_upload_id(upload_id: &str) -> Result<&str, ApiError> {
    if upload_id.is_empty()
        || upload_id.len() > MAX_UPLOAD_ID_LEN
        || !upload_id.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(ApiError::bad_request("Upload id is invalid"));
    }
    Ok(upload_id)
}

fn inline_disposition(filename: Option<&str>) -> String {
    let name = filename
        .map(str::trim)
        .and_then(|name| name.rsplit(['/', '\\']).next())
        .filter(|name| !name.is_empty())
        .unwrap_or("file");
    let name: String = name.chars().take(MAX_FILENAME_CHARS).collect();
    content_disposition("inline", &name)
}

#[cfg(any(feature = "aws", feature = "azure"))]
mod store_http {
    use crate::error::ApiError;
    use serde::Deserialize;
    use std::sync::LazyLock;

    pub(super) fn client() -> &'static reqwest::Client {
        static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
            reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        });
        &CLIENT
    }

    #[derive(Deserialize, Default)]
    #[serde(rename_all = "PascalCase")]
    struct ErrorBody {
        #[serde(default)]
        code: String,
        #[serde(default)]
        message: String,
    }

    /// Name of the document element, skipping the declaration and comments.
    pub(super) fn xml_root(body: &str) -> Option<&str> {
        let mut rest = body;
        loop {
            let start = rest.find('<')?;
            rest = &rest[start + 1..];
            if rest.starts_with('?') || rest.starts_with('!') {
                continue;
            }
            let end = rest
                .find(|ch: char| ch.is_whitespace() || ch == '>' || ch == '/')
                .unwrap_or(rest.len());
            return Some(&rest[..end]);
        }
    }

    pub(super) fn storage_error(
        operation: &str,
        status: reqwest::StatusCode,
        body: &str,
    ) -> ApiError {
        let detail = quick_xml::de::from_str::<ErrorBody>(body).unwrap_or_default();
        let detail = match (detail.code.is_empty(), detail.message.is_empty()) {
            (true, true) => body.chars().take(200).collect::<String>(),
            (false, true) => detail.code,
            (true, false) => detail.message,
            (false, false) => format!("{}: {}", detail.code, detail.message),
        };
        ApiError::bad_gateway(format!("{operation} failed with {status}: {detail}"))
    }

    pub(super) fn transport_error(operation: &str, error: reqwest::Error) -> ApiError {
        ApiError::bad_gateway(format!(
            "{operation} could not reach storage: {}",
            error.without_url()
        ))
    }

    /// Body of a successful response; any other status becomes the store's own error.
    pub(super) async fn success_body(
        operation: &str,
        response: reqwest::Response,
    ) -> Result<String, ApiError> {
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| transport_error(operation, error))?;
        if status.is_success() {
            Ok(body)
        } else {
            Err(storage_error(operation, status, &body))
        }
    }

    pub(super) fn parse_xml<T: serde::de::DeserializeOwned>(
        operation: &str,
        body: &str,
    ) -> Result<T, ApiError> {
        quick_xml::de::from_str(body).map_err(|error| {
            ApiError::bad_gateway(format!("{operation} returned unreadable XML: {error}"))
        })
    }

    pub(super) fn content_length(response: &reqwest::Response) -> Option<u64> {
        response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)?
            .to_str()
            .ok()?
            .parse()
            .ok()
    }

    #[cfg(test)]
    mod tests {
        use super::xml_root;

        #[test]
        fn xml_root_skips_declaration_and_whitespace() {
            assert_eq!(
                xml_root("<?xml version=\"1.0\"?>\n\n  <Error><Code>X</Code></Error>"),
                Some("Error")
            );
            assert_eq!(
                xml_root(
                    "<CompleteMultipartUploadResult xmlns=\"x\"><Key>k</Key></CompleteMultipartUploadResult>"
                ),
                Some("CompleteMultipartUploadResult")
            );
            assert_eq!(xml_root("   "), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staged(plan: &PartPlan) -> Vec<StagedPart> {
        plan.parts()
            .map(|part| StagedPart {
                number: part.number,
                size: part.len,
                tag: format!("tag-{}", part.number),
            })
            .collect()
    }

    #[test]
    fn plan_splits_into_equal_parts_and_a_short_last_one() {
        let plan = PartPlan::new(2 * MULTIPART_PART_SIZE + 5).unwrap();
        assert_eq!(plan.part_count, 3);
        let lens: Vec<u64> = plan.parts().map(|part| part.len).collect();
        assert_eq!(lens, vec![MULTIPART_PART_SIZE, MULTIPART_PART_SIZE, 5]);
        assert_eq!(PartPlan::new(MULTIPART_PART_SIZE).unwrap().part_count, 1);
    }

    #[test]
    fn plan_rejects_empty_and_oversized_uploads() {
        assert!(PartPlan::new(0).is_err());
        assert!(PartPlan::new(MAX_TEMPORARY_UPLOAD_BYTES + 1).is_err());
        let largest = PartPlan::new(MAX_TEMPORARY_UPLOAD_BYTES).unwrap();
        assert_eq!(largest.part_count, 320);
    }

    #[test]
    fn requested_parts_stay_inside_the_plan() {
        let plan = PartPlan::new(3 * MULTIPART_PART_SIZE).unwrap();
        assert_eq!(plan.requested_parts(&[1, 3]).unwrap().len(), 2);
        assert!(plan.requested_parts(&[0]).is_err());
        assert!(plan.requested_parts(&[4]).is_err());
        assert!(plan.requested_parts(&[]).is_err());
        assert!(plan.requested_parts(&[1; 101]).is_err());
    }

    #[test]
    fn verify_returns_tags_in_part_order() {
        let plan = PartPlan::new(2 * MULTIPART_PART_SIZE + 1).unwrap();
        let mut parts = staged(&plan);
        parts.reverse();
        assert_eq!(
            plan.verify(parts).unwrap(),
            vec!["tag-1".to_string(), "tag-2".into(), "tag-3".into()]
        );
    }

    #[test]
    fn verify_refuses_missing_resized_and_extra_parts() {
        let plan = PartPlan::new(2 * MULTIPART_PART_SIZE + 1).unwrap();

        let mut missing = staged(&plan);
        missing.remove(1);
        assert!(plan.verify(missing).is_err());

        let mut resized = staged(&plan);
        resized[2].size = 2;
        assert!(plan.verify(resized).is_err());

        let mut extra = staged(&plan);
        extra.push(StagedPart {
            number: 4,
            size: 1,
            tag: "tag-4".into(),
        });
        assert!(plan.verify(extra).is_err());
    }

    #[test]
    fn keys_must_lie_under_the_callers_prefix() {
        let own = "tmp/user/abc/apps/app1/2026/12/16/id.bin";
        assert!(owned_temporary_path("abc", own).is_ok());
        assert!(owned_temporary_path("abd", own).is_err());
        assert!(owned_temporary_path("abc", "tmp/user/abc/").is_err());
        assert!(owned_temporary_path("abc", "tmp/user/abc/../xyz/id.bin").is_err());
        assert!(owned_temporary_path("abc", "tmp/user/abc//id.bin").is_err());
        assert!(owned_temporary_path("abc", "tmp/user/abc/id bin").is_err());
        assert!(owned_temporary_path("ab", "tmp/user/abc/id.bin").is_err());
    }

    #[test]
    fn upload_ids_are_visible_ascii() {
        assert!(checked_upload_id("abc-DEF_1.2~+/=").is_ok());
        assert!(checked_upload_id("").is_err());
        assert!(checked_upload_id("a b").is_err());
        assert!(checked_upload_id(&"a".repeat(MAX_UPLOAD_ID_LEN + 1)).is_err());
    }

    #[test]
    fn inline_disposition_keeps_only_the_file_name() {
        assert_eq!(
            inline_disposition(Some("C:\\dir\\clip.mp4")),
            "inline; filename=\"clip.mp4\"; filename*=UTF-8''clip.mp4"
        );
        assert!(inline_disposition(None).starts_with("inline; filename=\"file\""));
    }
}
