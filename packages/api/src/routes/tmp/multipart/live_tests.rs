//! Multipart round trips against a real S3-compatible store (R2, RustFS, AWS S3).
//! Ignored by default; they write under `tmp/user/multipart-live-test/` and clean up.
//!
//! ```text
//! TMP_MULTIPART_LIVE_ENDPOINT=https://<account>.r2.cloudflarestorage.com \
//! TMP_MULTIPART_LIVE_BUCKET=<bucket> TMP_MULTIPART_LIVE_REGION=auto \
//! TMP_MULTIPART_LIVE_ACCESS_KEY_ID=… TMP_MULTIPART_LIVE_SECRET_ACCESS_KEY=… \
//! cargo test -p flow-like-api --lib multipart::live_tests -- --ignored --nocapture
//! ```

use super::*;
use flow_like_storage::object_store::ObjectStoreExt;
use flow_like_storage::object_store::aws::AmazonS3Builder;
use flow_like_storage::object_store::signer::Signer;
use reqwest::{Method, StatusCode, Url};
use std::sync::Arc;

const TAIL_BYTES: u64 = 1024 * 1024 + 3;
const CONTENT_TYPE: &str = "application/x-flow-like-test";
const FILE_NAME: &str = "Größe test.bin";
const SIGNED_TTL: Duration = Duration::from_secs(600);

type Outcome = Result<(), String>;

fn env(name: &str) -> Option<String> {
    std::env::var(format!("TMP_MULTIPART_LIVE_{name}"))
        .ok()
        .filter(|value| !value.is_empty())
}

fn live_store() -> (
    FlowLikeStore,
    Arc<flow_like_storage::object_store::aws::AmazonS3>,
) {
    let required = |name: &str| {
        env(name).unwrap_or_else(|| panic!("set TMP_MULTIPART_LIVE_{name} to run the live tests"))
    };
    let endpoint = required("ENDPOINT");
    let store = AmazonS3Builder::new()
        .with_allow_http(endpoint.starts_with("http://"))
        .with_endpoint(endpoint)
        .with_virtual_hosted_style_request(false)
        .with_bucket_name(required("BUCKET"))
        .with_region(env("REGION").unwrap_or_else(|| "auto".into()))
        .with_access_key_id(required("ACCESS_KEY_ID"))
        .with_secret_access_key(required("SECRET_ACCESS_KEY"))
        .build()
        .expect("live S3 store configuration is valid");
    let store = Arc::new(store);
    (FlowLikeStore::AWS(store.clone()), store)
}

fn test_path() -> FLPath {
    FLPath::from(format!(
        "tmp/user/multipart-live-test/{}.bin",
        uuid::Uuid::new_v4()
    ))
}

fn file_bytes(size: u64) -> Vec<u8> {
    (0..size).map(|index| (index % 251) as u8).collect()
}

fn part_bytes(data: &[u8], part: PlannedPart) -> Vec<u8> {
    let start = usize::try_from(u64::from(part.number - 1) * MULTIPART_PART_SIZE).unwrap();
    data[start..start + usize::try_from(part.len).unwrap()].to_vec()
}

fn failed(step: &str, error: impl std::fmt::Debug) -> String {
    format!("{step}: {error:?}")
}

async fn put_part(http: &reqwest::Client, url: &Url, body: Vec<u8>) -> Result<StatusCode, String> {
    let response = http
        .put(url.clone())
        .body(body)
        .send()
        .await
        .map_err(|error| failed("part PUT", error))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        eprintln!("part PUT answered {status}: {body}");
    }
    Ok(status)
}

async fn upload_and_verify(
    store: &FlowLikeStore,
    s3: &flow_like_storage::object_store::aws::AmazonS3,
    path: &FLPath,
) -> Outcome {
    let http = reqwest::Client::new();
    let size = 2 * MULTIPART_PART_SIZE + TAIL_BYTES;
    let data = file_bytes(size);
    let plan = PartPlan::new(size).map_err(|error| failed("plan", error))?;
    let disposition = inline_disposition(Some(FILE_NAME));

    let backend = MultipartBackend::require(store, path)
        .await
        .map_err(|error| failed("resolve", error))?;
    let upload_id = backend
        .create(CONTENT_TYPE, &disposition)
        .await
        .map_err(|error| failed("create", error))?;
    eprintln!("upload {upload_id} for {path}");

    let parts: Vec<PlannedPart> = plan.parts().collect();
    let urls = backend
        .sign_parts(&upload_id, &parts, SIGNED_TTL)
        .await
        .map_err(|error| failed("sign", error))?;

    let mut short = part_bytes(&data, parts[0]);
    short.pop();
    let status = put_part(&http, &urls[0], short).await?;
    if status.is_success() {
        backend.abort(&upload_id).await.ok();
        return Err(format!(
            "a part one byte shorter than its signed length was stored ({status})"
        ));
    }
    eprintln!("short part refused with {status}");

    for (part, url) in parts.iter().zip(&urls) {
        let status = put_part(&http, url, part_bytes(&data, *part)).await?;
        if !status.is_success() {
            backend.abort(&upload_id).await.ok();
            return Err(format!("part {} was refused with {status}", part.number));
        }
    }

    backend
        .complete(&upload_id, &plan, CONTENT_TYPE, &disposition)
        .await
        .map_err(|error| failed("complete", error))?;
    backend
        .complete(&upload_id, &plan, CONTENT_TYPE, &disposition)
        .await
        .map_err(|error| failed("repeated complete", error))?;

    let download = s3
        .signed_url(Method::GET, path, SIGNED_TTL)
        .await
        .map_err(|error| failed("download signing", error))?;
    let response = http
        .get(download)
        .send()
        .await
        .map_err(|error| failed("download", error))?;
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let (content_type, stored_disposition) =
        (header("content-type"), header("content-disposition"));
    let body = response
        .bytes()
        .await
        .map_err(|error| failed("download body", error))?;

    if body.len() != data.len() || body.as_ref() != data.as_slice() {
        return Err(format!(
            "stored object differs: {} bytes, expected {}",
            body.len(),
            data.len()
        ));
    }
    if content_type.as_deref() != Some(CONTENT_TYPE) {
        return Err(format!("stored content type is {content_type:?}"));
    }
    if stored_disposition.as_deref() != Some(disposition.as_str()) {
        return Err(format!(
            "stored disposition is {stored_disposition:?}, expected {disposition:?}"
        ));
    }
    Ok(())
}

async fn abort_releases_the_upload(store: &FlowLikeStore, path: &FLPath) -> Outcome {
    let http = reqwest::Client::new();
    let size = MULTIPART_PART_SIZE + TAIL_BYTES;
    let data = file_bytes(size);
    let plan = PartPlan::new(size).map_err(|error| failed("plan", error))?;
    let backend = MultipartBackend::require(store, path)
        .await
        .map_err(|error| failed("resolve", error))?;
    let upload_id = backend
        .create(CONTENT_TYPE, &inline_disposition(Some(FILE_NAME)))
        .await
        .map_err(|error| failed("create", error))?;
    let first = plan.part(1).expect("plan has a first part");
    let urls = backend
        .sign_parts(&upload_id, &[first], SIGNED_TTL)
        .await
        .map_err(|error| failed("sign", error))?;
    let status = put_part(&http, &urls[0], part_bytes(&data, first)).await?;
    if !status.is_success() {
        return Err(format!("part 1 was refused with {status}"));
    }

    backend
        .abort(&upload_id)
        .await
        .map_err(|error| failed("abort", error))?;
    backend
        .abort(&upload_id)
        .await
        .map_err(|error| failed("repeated abort", error))?;
    match backend
        .complete(&upload_id, &plan, CONTENT_TYPE, "inline")
        .await
    {
        Ok(()) => Err("an aborted upload still completed".into()),
        Err(error) => {
            eprintln!("completing the aborted upload failed as expected: {error:?}");
            Ok(())
        }
    }
}

#[tokio::test]
#[ignore = "needs a live S3-compatible store; see the module docs"]
async fn multipart_upload_round_trips_through_a_live_store() {
    let (store, s3) = live_store();
    let path = test_path();
    let outcome = upload_and_verify(&store, &s3, &path).await;
    s3.delete(&path).await.ok();
    outcome.unwrap();
}

#[tokio::test]
#[ignore = "needs a live S3-compatible store; see the module docs"]
async fn aborted_multipart_upload_cannot_complete_on_a_live_store() {
    let (store, s3) = live_store();
    let path = test_path();
    let outcome = abort_releases_the_upload(&store, &path).await;
    s3.delete(&path).await.ok();
    outcome.unwrap();
}
