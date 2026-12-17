//! S3-compatible multipart uploads (AWS S3, R2, RustFS) with SigV4 query presigning.
//!
//! object_store signs only plain object URLs, never `uploadId`/`partNumber`
//! queries, so the presigning happens here. The object URL and the region are
//! taken from object_store's own signed URL, which keeps endpoint, bucket
//! addressing and path encoding exactly as the store uses them.

use super::store_http::{
    client, content_length, parse_xml, storage_error, success_body, transport_error, xml_root,
};
use super::{CONTROL_REQUEST_TTL, PartPlan, PlannedPart, StagedPart};
use crate::error::ApiError;
use aws_credential_types::Credentials;
use aws_sigv4::http_request::{
    PercentEncodingMode, SignableBody, SignableRequest, SignatureLocation, SigningParams,
    SigningSettings, UriPathNormalizationMode, sign,
};
use aws_sigv4::sign::v4;
use aws_smithy_runtime_api::client::identity::Identity;
use flow_like_storage::Path as FLPath;
use flow_like_storage::object_store::aws::{AmazonS3, AwsCredential};
use flow_like_storage::object_store::signer::Signer;
use reqwest::{Method, StatusCode, Url};
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

const SIGNING_SERVICE: &str = "s3";
const CREDENTIALS_PROVIDER_NAME: &str = "flow-like-temporary-multipart";
const CREDENTIAL_PARAM: &str = "X-Amz-Credential";
const MAX_LISTED_PARTS: usize = 10_000;

pub(super) struct S3Object {
    url: Url,
    region: String,
    credential: Arc<AwsCredential>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct InitiateMultipartUploadResult {
    upload_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListPartsResult {
    #[serde(default)]
    is_truncated: bool,
    #[serde(default)]
    next_part_number_marker: Option<String>,
    #[serde(default, rename = "Part")]
    parts: Vec<ListedPart>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedPart {
    part_number: u32,
    #[serde(rename = "ETag")]
    e_tag: String,
    size: u64,
}

impl S3Object {
    pub(super) async fn resolve(store: &AmazonS3, path: &FLPath) -> Result<Self, ApiError> {
        let signed = store
            .signed_url(Method::GET, path, CONTROL_REQUEST_TTL)
            .await?;
        let region = signed
            .query_pairs()
            .find(|(name, _)| name == CREDENTIAL_PARAM)
            .and_then(|(_, scope)| credential_scope_region(&scope))
            .ok_or_else(|| {
                ApiError::internal(format!(
                    "Signed URL for '{path}' carries no {CREDENTIAL_PARAM} region"
                ))
            })?;
        let mut url = signed;
        url.set_query(None);
        url.set_fragment(None);
        let credential = store.credentials().get_credential().await?;
        Ok(Self {
            url,
            region,
            credential,
        })
    }

    pub(super) async fn create(
        &self,
        content_type: &str,
        disposition: &str,
    ) -> Result<String, ApiError> {
        const OPERATION: &str = "CreateMultipartUpload";
        let headers = [
            ("content-disposition", disposition),
            ("content-type", content_type),
        ];
        let url = self.presign("POST", &[("uploads", "")], &headers, CONTROL_REQUEST_TTL)?;
        let mut request = client().post(url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|error| transport_error(OPERATION, error))?;
        let body = success_body(OPERATION, response).await?;
        let result: InitiateMultipartUploadResult = parse_xml(OPERATION, &body)?;
        Ok(result.upload_id)
    }

    /// Each URL is bound to its part's exact length, so no part can carry more
    /// than the plan allows.
    pub(super) fn sign_parts(
        &self,
        upload_id: &str,
        parts: &[PlannedPart],
        ttl: Duration,
    ) -> Result<Vec<Url>, ApiError> {
        parts
            .iter()
            .map(|part| {
                let number = part.number.to_string();
                let len = part.len.to_string();
                self.presign(
                    "PUT",
                    &[("partNumber", number.as_str()), ("uploadId", upload_id)],
                    &[("content-length", len.as_str())],
                    ttl,
                )
            })
            .collect()
    }

    pub(super) async fn complete(&self, upload_id: &str, plan: &PartPlan) -> Result<(), ApiError> {
        const OPERATION: &str = "CompleteMultipartUpload";
        let Some(staged) = self.list_parts(upload_id).await? else {
            // A retried completion whose first attempt landed finds no upload,
            // only the finished object.
            if self.head_size().await? == Some(plan.size) {
                return Ok(());
            }
            return Err(ApiError::bad_request(
                "This upload no longer exists; start it again",
            ));
        };
        let etags = plan.verify(staged)?;

        let url = self.presign("POST", &[("uploadId", upload_id)], &[], CONTROL_REQUEST_TTL)?;
        let response = client()
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/xml")
            .body(completion_body(&etags))
            .send()
            .await
            .map_err(|error| transport_error(OPERATION, error))?;
        let status = response.status();
        let body = success_body(OPERATION, response).await?;
        // S3 answers 200 before it finishes and reports a late failure in the body.
        if xml_root(&body) == Some("Error") {
            return Err(storage_error(OPERATION, status, &body));
        }
        Ok(())
    }

    pub(super) async fn abort(&self, upload_id: &str) -> Result<(), ApiError> {
        const OPERATION: &str = "AbortMultipartUpload";
        let url = self.presign(
            "DELETE",
            &[("uploadId", upload_id)],
            &[],
            CONTROL_REQUEST_TTL,
        )?;
        let response = client()
            .delete(url)
            .send()
            .await
            .map_err(|error| transport_error(OPERATION, error))?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        success_body(OPERATION, response).await.map(drop)
    }

    /// `None` when the store no longer knows the upload.
    async fn list_parts(&self, upload_id: &str) -> Result<Option<Vec<StagedPart>>, ApiError> {
        const OPERATION: &str = "ListParts";
        let mut staged = Vec::new();
        let mut marker: Option<String> = None;
        loop {
            let mut query = vec![("max-parts", "1000"), ("uploadId", upload_id)];
            if let Some(marker) = marker.as_deref() {
                query.push(("part-number-marker", marker));
            }
            let url = self.presign("GET", &query, &[], CONTROL_REQUEST_TTL)?;
            let response = client()
                .get(url)
                .send()
                .await
                .map_err(|error| transport_error(OPERATION, error))?;
            if response.status() == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            let body = success_body(OPERATION, response).await?;
            let page: ListPartsResult = parse_xml(OPERATION, &body)?;
            staged.extend(page.parts.into_iter().map(|part| StagedPart {
                number: part.part_number,
                size: part.size,
                tag: part.e_tag,
            }));
            if staged.len() > MAX_LISTED_PARTS {
                return Err(ApiError::bad_request(format!(
                    "The upload has more than {MAX_LISTED_PARTS} parts"
                )));
            }
            let next = page.next_part_number_marker.filter(|next| !next.is_empty());
            if !page.is_truncated || next.is_none() || next == marker {
                return Ok(Some(staged));
            }
            marker = next;
        }
    }

    async fn head_size(&self) -> Result<Option<u64>, ApiError> {
        const OPERATION: &str = "HeadObject";
        let url = self.presign("HEAD", &[], &[], CONTROL_REQUEST_TTL)?;
        let response = client()
            .head(url)
            .send()
            .await
            .map_err(|error| transport_error(OPERATION, error))?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(None),
            status if status.is_success() => Ok(content_length(&response)),
            status => Err(storage_error(OPERATION, status, "")),
        }
    }

    fn presign(
        &self,
        method: &str,
        query: &[(&str, &str)],
        signed_headers: &[(&str, &str)],
        expires_in: Duration,
    ) -> Result<Url, ApiError> {
        presign_url(
            &self.url,
            &self.region,
            &self.credential,
            Presign {
                method,
                query,
                signed_headers,
                expires_in,
                now: SystemTime::now(),
            },
        )
    }
}

struct Presign<'a> {
    method: &'a str,
    query: &'a [(&'a str, &'a str)],
    signed_headers: &'a [(&'a str, &'a str)],
    expires_in: Duration,
    now: SystemTime,
}

fn presign_url(
    object: &Url,
    region: &str,
    credential: &AwsCredential,
    request: Presign<'_>,
) -> Result<Url, ApiError> {
    let query = encode_query(request.query.iter().copied());
    let uri = if query.is_empty() {
        object.to_string()
    } else {
        format!("{object}?{query}")
    };
    let identity: Identity = Credentials::new(
        credential.key_id.clone(),
        credential.secret_key.clone(),
        credential.token.clone(),
        None,
        CREDENTIALS_PROVIDER_NAME,
    )
    .into();

    let mut settings = SigningSettings::default();
    settings.signature_location = SignatureLocation::QueryParams;
    settings.expires_in = Some(request.expires_in);
    settings.percent_encoding_mode = PercentEncodingMode::Single;
    settings.uri_path_normalization_mode = UriPathNormalizationMode::Disabled;

    let params: SigningParams = v4::SigningParams::builder()
        .identity(&identity)
        .region(region)
        .name(SIGNING_SERVICE)
        .time(request.now)
        .settings(settings)
        .build()
        .map_err(|error| ApiError::internal(format!("S3 presign parameters are invalid: {error}")))?
        .into();
    let signable = SignableRequest::new(
        request.method,
        uri.as_str(),
        request.signed_headers.iter().copied(),
        SignableBody::UnsignedPayload,
    )
    .map_err(|error| {
        ApiError::internal(format!(
            "S3 {} presign request is invalid: {error}",
            request.method
        ))
    })?;
    let (instructions, _signature) = sign(signable, &params)
        .map_err(|error| {
            ApiError::internal(format!("S3 {} presign failed: {error}", request.method))
        })?
        .into_parts();
    let (_headers, signing_params) = instructions.into_parts();
    let signing_query = encode_query(
        signing_params
            .iter()
            .map(|(name, value)| (*name, value.as_ref())),
    );
    let separator = if query.is_empty() { '?' } else { '&' };
    Url::parse(&format!("{uri}{separator}{signing_query}"))
        .map_err(|error| ApiError::internal(format!("S3 presigned URL is invalid: {error}")))
}

fn encode_query<'a>(pairs: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    pairs
        .map(|(name, value)| {
            format!(
                "{}={}",
                urlencoding::encode(name),
                urlencoding::encode(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// `AKID/20261216/eu-central-1/s3/aws4_request` → `eu-central-1`.
fn credential_scope_region(scope: &str) -> Option<String> {
    let parts: Vec<&str> = scope.split('/').collect();
    let region = parts
        .len()
        .checked_sub(3)
        .and_then(|index| parts.get(index))?;
    (!region.is_empty()).then(|| (*region).to_string())
}

fn completion_body(etags: &[String]) -> String {
    let parts: String = etags
        .iter()
        .enumerate()
        .map(|(index, etag)| {
            format!(
                "<Part><PartNumber>{}</PartNumber><ETag>{}</ETag></Part>",
                index + 1,
                quick_xml::escape::escape(etag.as_str())
            )
        })
        .collect();
    format!(
        "<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{parts}</CompleteMultipartUpload>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credential() -> AwsCredential {
        AwsCredential {
            key_id: "AKIDEXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            token: Some("session/token+value=".into()),
        }
    }

    fn part_url(len: &str) -> Url {
        presign_url(
            &Url::parse("https://bucket.s3.eu-central-1.amazonaws.com/tmp/user/u/id.bin").unwrap(),
            "eu-central-1",
            &credential(),
            Presign {
                method: "PUT",
                query: &[("partNumber", "2"), ("uploadId", "a+b/c=")],
                signed_headers: &[("content-length", len)],
                expires_in: Duration::from_secs(900),
                now: SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_843_200),
            },
        )
        .unwrap()
    }

    fn param(url: &Url, name: &str) -> Option<String> {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }

    #[test]
    fn part_urls_keep_the_upload_query_and_bind_the_length() {
        let url = part_url("16777216");
        assert_eq!(param(&url, "partNumber").as_deref(), Some("2"));
        assert_eq!(param(&url, "uploadId").as_deref(), Some("a+b/c="));
        assert_eq!(
            param(&url, "X-Amz-SignedHeaders").as_deref(),
            Some("content-length;host")
        );
        assert_eq!(param(&url, "X-Amz-Expires").as_deref(), Some("900"));
        assert_eq!(
            param(&url, "X-Amz-Security-Token").as_deref(),
            Some("session/token+value=")
        );
        assert!(url.query().unwrap().contains("uploadId=a%2Bb%2Fc%3D"));
        assert_eq!(url.path(), "/tmp/user/u/id.bin");
    }

    #[test]
    fn a_different_length_changes_the_signature() {
        assert_ne!(
            param(&part_url("16777216"), "X-Amz-Signature"),
            param(&part_url("16777217"), "X-Amz-Signature")
        );
    }

    #[test]
    fn region_comes_from_the_credential_scope() {
        assert_eq!(
            credential_scope_region("AKID/20261216/eu-central-1/s3/aws4_request").as_deref(),
            Some("eu-central-1")
        );
        assert_eq!(
            credential_scope_region("AKID/20261216/auto/s3/aws4_request").as_deref(),
            Some("auto")
        );
        assert_eq!(credential_scope_region("broken"), None);
    }

    #[test]
    fn list_parts_reads_go_and_rust_entity_styles() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListPartsResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <Bucket>b</Bucket><Key>k</Key><UploadId>u</UploadId>
  <NextPartNumberMarker>2</NextPartNumberMarker><MaxParts>1000</MaxParts>
  <IsTruncated>true</IsTruncated>
  <Part><PartNumber>1</PartNumber><LastModified>2026-12-16T00:00:00.000Z</LastModified><ETag>&quot;aa&quot;</ETag><Size>5</Size></Part>
  <Part><PartNumber>2</PartNumber><ETag>&#34;bb&#34;</ETag><Size>7</Size></Part>
</ListPartsResult>"#;
        let page: ListPartsResult = parse_xml("ListParts", body).unwrap();
        assert!(page.is_truncated);
        assert_eq!(page.next_part_number_marker.as_deref(), Some("2"));
        let parts: Vec<(u32, &str, u64)> = page
            .parts
            .iter()
            .map(|part| (part.part_number, part.e_tag.as_str(), part.size))
            .collect();
        assert_eq!(parts, vec![(1, "\"aa\"", 5), (2, "\"bb\"", 7)]);
    }

    #[test]
    fn an_empty_listing_has_no_parts() {
        let body = r#"<ListPartsResult><IsTruncated>false</IsTruncated></ListPartsResult>"#;
        let page: ListPartsResult = parse_xml("ListParts", body).unwrap();
        assert!(page.parts.is_empty());
        assert!(!page.is_truncated);
    }

    #[test]
    fn completion_body_escapes_quoted_etags() {
        assert_eq!(
            completion_body(&["\"aa\"".into(), "\"bb\"".into()]),
            "<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
<Part><PartNumber>1</PartNumber><ETag>&quot;aa&quot;</ETag></Part>\
<Part><PartNumber>2</PartNumber><ETag>&quot;bb&quot;</ETag></Part>\
</CompleteMultipartUpload>"
        );
    }

    #[test]
    fn initiate_result_yields_the_upload_id() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<InitiateMultipartUploadResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Bucket>b</Bucket><Key>k</Key><UploadId>VXBsb2FkIElE</UploadId></InitiateMultipartUploadResult>"#;
        let result: InitiateMultipartUploadResult = parse_xml("Create", body).unwrap();
        assert_eq!(result.upload_id, "VXBsb2FkIElE");
    }
}
