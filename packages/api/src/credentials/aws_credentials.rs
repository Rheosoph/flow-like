use super::RuntimeCredentialsTrait;
#[cfg(feature = "aws")]
use crate::credentials::{CredentialsAccess, scoped_content_path_prefixes};
use crate::state::{AppState, State};
#[cfg(feature = "aws")]
use aws_sdk_sts::operation::RequestId;
#[cfg(feature = "aws")]
use flow_like::credentials::{
    BucketConfig, SharedCredentials,
    aws_credentials::{AwsSharedCredentials, sse_kms_storage_options},
};
use flow_like::{
    flow_like_storage::{
        databases::vector::lancedb::connect_lance, lancedb::connection::ConnectBuilder,
    },
    state::{FlowLikeConfig, FlowLikeState},
    utils::http::HTTPClient,
};
use flow_like_storage::object_store;
use flow_like_types::{Result, anyhow, async_trait};
use serde::{Deserialize, Serialize};
use serde_json::{json, to_string};
use std::sync::Arc;
#[cfg(feature = "aws")]
use tracing::Instrument;

#[cfg(feature = "aws")]
#[derive(Clone, Serialize, Deserialize)]
pub struct AwsRuntimeCredentials {
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    pub session_token: Option<String>,
    pub meta_bucket: String,
    pub content_bucket: String,
    pub logs_bucket: String,
    pub region: String,
    pub expiration: Option<chrono::DateTime<chrono::Utc>>,
    pub content_path_prefix: Option<String>,
    pub user_content_path_prefix: Option<String>,
}

#[cfg(feature = "aws")]
impl std::fmt::Debug for AwsRuntimeCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsRuntimeCredentials")
            .field(
                "access_key_id",
                &self.access_key_id.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "secret_access_key",
                &self.secret_access_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("meta_bucket", &self.meta_bucket)
            .field("content_bucket", &self.content_bucket)
            .field("logs_bucket", &self.logs_bucket)
            .field("region", &self.region)
            .field("expiration", &self.expiration)
            .finish()
    }
}

#[cfg(feature = "aws")]
impl From<aws_sdk_sts::types::Credentials> for AwsRuntimeCredentials {
    fn from(credentials: aws_sdk_sts::types::Credentials) -> Self {
        AwsRuntimeCredentials {
            access_key_id: Some(credentials.access_key_id),
            secret_access_key: Some(credentials.secret_access_key),
            session_token: Some(credentials.session_token),
            meta_bucket: non_empty_env("AWS_META_BUCKET")
                .or_else(|| non_empty_env("META_BUCKET"))
                .or_else(|| non_empty_env("META_BUCKET_NAME"))
                .unwrap_or_default(),
            content_bucket: non_empty_env("AWS_CONTENT_BUCKET")
                .or_else(|| non_empty_env("CONTENT_BUCKET"))
                .or_else(|| non_empty_env("CONTENT_BUCKET_NAME"))
                .unwrap_or_default(),
            logs_bucket: non_empty_env("AWS_LOG_BUCKET")
                .or_else(|| non_empty_env("LOG_BUCKET"))
                .unwrap_or_default(),
            region: non_empty_env("AWS_REGION").unwrap_or_else(|| "us-east-1".to_string()),
            expiration: chrono::DateTime::from_timestamp(
                credentials.expiration.secs(),
                credentials.expiration.subsec_nanos(),
            ),
            content_path_prefix: None,
            user_content_path_prefix: None,
        }
    }
}

#[cfg(feature = "aws")]
impl AwsRuntimeCredentials {
    pub(super) fn device_storage_options(&self) -> std::collections::BTreeMap<String, String> {
        let mut options =
            std::collections::BTreeMap::from([("aws_region".into(), self.region.clone())]);
        options.extend(sse_kms_storage_options(bucket_configs().content.as_ref()));
        if options.contains_key("aws_sse_kms_key_id") {
            // Running devices compare lease options exactly during credential refresh.
            options
                .entry("aws_sse_bucket_key_enabled".into())
                .or_insert_with(|| "false".into());
        }
        options
    }

    pub fn new(meta_bucket: &str, content_bucket: &str, logs_bucket: &str, region: &str) -> Self {
        AwsRuntimeCredentials {
            access_key_id: None,
            secret_access_key: None,
            session_token: None,
            meta_bucket: meta_bucket.to_string(),
            content_bucket: content_bucket.to_string(),
            logs_bucket: logs_bucket.to_string(),
            region: region.to_string(),
            expiration: None,
            content_path_prefix: None,
            user_content_path_prefix: None,
        }
    }

    pub fn from_env() -> Self {
        let logs_bucket = non_empty_env("AWS_LOG_BUCKET")
            .or_else(|| non_empty_env("LOG_BUCKET"))
            .unwrap_or_default();
        if logs_bucket.is_empty() {
            tracing::warn!(
                "LOG_BUCKET environment variable is not set - logs will not be persisted"
            );
        }
        AwsRuntimeCredentials {
            access_key_id: std::env::var("AWS_ACCESS_KEY_ID")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            secret_access_key: std::env::var("AWS_SECRET_ACCESS_KEY")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            session_token: std::env::var("AWS_SESSION_TOKEN")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            meta_bucket: non_empty_env("AWS_META_BUCKET")
                .or_else(|| non_empty_env("META_BUCKET"))
                .or_else(|| non_empty_env("META_BUCKET_NAME"))
                .unwrap_or_default(),
            content_bucket: non_empty_env("AWS_CONTENT_BUCKET")
                .or_else(|| non_empty_env("CONTENT_BUCKET"))
                .or_else(|| non_empty_env("CONTENT_BUCKET_NAME"))
                .unwrap_or_default(),
            logs_bucket,
            region: non_empty_env("AWS_REGION").unwrap_or_else(|| "us-east-1".to_string()),
            expiration: None,
            content_path_prefix: None,
            user_content_path_prefix: None,
        }
    }

    pub async fn master_credentials(&self) -> Self {
        AwsRuntimeCredentials {
            access_key_id: std::env::var("AWS_ACCESS_KEY_ID")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            secret_access_key: std::env::var("AWS_SECRET_ACCESS_KEY")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            session_token: std::env::var("AWS_SESSION_TOKEN")
                .ok()
                .filter(|value| !value.trim().is_empty()),
            meta_bucket: self.meta_bucket.clone(),
            content_bucket: self.content_bucket.clone(),
            logs_bucket: self.logs_bucket.clone(),
            region: self.region.clone(),
            expiration: None,
            content_path_prefix: None,
            user_content_path_prefix: None,
        }
    }

    #[tracing::instrument(
        target = "flow_like::observability",
        name = "credentials.scoped",
        skip_all
    )]
    pub async fn scoped_credentials(
        &self,
        sub: &str,
        app_id: &str,
        state: &State,
        mode: CredentialsAccess,
    ) -> Result<Self> {
        if sub.is_empty() || app_id.is_empty() {
            return Err(flow_like_types::anyhow!("Sub or App ID cannot be empty"));
        }

        // Validate sub and app_id to prevent path traversal and policy injection
        crate::credentials::validate_path_component(sub, "sub")?;
        crate::credentials::validate_path_component(app_id, "app_id")?;

        let sts = StsSettings::from_env()?;
        // Reuse the SDK HTTP pool across distinct tenant grants. Settings and
        // issuer secrets are fixed for the lifetime of this API process.
        let client = state
            .scoped_sts_client
            .get_or_init(|| sts.client(&state.aws_client));

        let apps_prefix = format!("apps/{}", app_id);
        let user_prefix = format!("users/{}/apps/{}", sub, app_id);
        let (content_path_prefix, user_content_path_prefix) =
            scoped_content_path_prefixes(&apps_prefix, &user_prefix, &mode);

        // Sanitize role_session_name: AWS requires [\w+=,.@-]{2,64}
        let raw_session = format!("{}-{}", sub, app_id);
        let session_name: String = raw_session
            .chars()
            .filter(|c| {
                c.is_alphanumeric()
                    || *c == '-'
                    || *c == '_'
                    || *c == '.'
                    || *c == '@'
                    || *c == '+'
                    || *c == '='
                    || *c == ','
            })
            .take(64)
            .collect();
        let session_name = if session_name.len() < 2 {
            format!("session-{}", &flow_like_types::create_id()[..8])
        } else {
            session_name
        };

        if let CredentialsAccess::DeviceExecute { expires_at, .. } = &mode {
            super::device_execute_expiry(*expires_at)?;
            let config = bucket_configs().content.as_ref();
            if sts.provider != S3StsProvider::Aws
                || sts.endpoint.is_some()
                || config.is_some_and(|c| c.express || c.endpoint.is_some() || c.allow_http)
            {
                return Err(anyhow!(
                    "DeviceExecute requires standard AWS S3 with provider-enforced session policies"
                ));
            }
        }
        let meta_express = sts.provider == S3StsProvider::Aws && meta_bucket_express_zone();
        let kms_actions = kms_session_actions(&mode, meta_express);
        let policy = self.session_policy(sub, app_id, &mode, sts.provider, meta_express)?;

        // A bucket encrypted with a customer-managed key answers every S3 call
        // with AccessDenied unless the session may also use the key.
        let policy = if sts.provider == S3StsProvider::Aws {
            with_kms_session_permissions(policy, &mode, kms_actions, &self.region)
        } else {
            policy
        };

        let policy = to_string(&policy)
            .map_err(|e| flow_like_types::anyhow!("Failed to serialize policy: {}", e))?;

        if policy.len() > STS_POLICY_MAX_CHARS {
            return Err(anyhow!(
                "STS session policy exceeds 2048 bytes; use shorter bucket/project/user identifiers or reduce duplicated KMS key configuration"
            ));
        }
        let policy_sha256 = {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(policy.as_bytes()))
        };
        let response = client
            .assume_role()
            .role_arn(&sts.role_arn)
            .role_session_name(&session_name)
            .policy(policy)
            .duration_seconds(match &mode {
                CredentialsAccess::DeviceExecute { expires_at, .. } => {
                    (expires_at - chrono::Utc::now().timestamp()).clamp(900, 3600) as i32
                }
                _ => sts.duration_seconds,
            })
            .send()
            .instrument(tracing::info_span!(
                target: "flow_like::observability",
                "aws.sts.assume_role",
                cloud.service = "sts",
                rpc.service = "STS",
                rpc.method = "AssumeRole"
            ))
            .await?;
        let credentials = response
            .credentials()
            .ok_or_else(|| anyhow!("STS returned no credentials"))?;
        let expiration = chrono::DateTime::from_timestamp(
            credentials.expiration().secs(),
            credentials.expiration().subsec_nanos(),
        )
        .ok_or_else(|| anyhow!("STS returned an invalid expiration"))?;
        if credentials.access_key_id().is_empty()
            || credentials.secret_access_key().is_empty()
            || credentials.session_token().is_empty()
            || expiration <= chrono::Utc::now()
        {
            return Err(anyhow!("STS returned empty or expired credentials"));
        }
        let expiration = match &mode {
            CredentialsAccess::DeviceExecute { expires_at, .. } => {
                expiration.min(super::device_execute_expiry(*expires_at)?)
            }
            _ => expiration,
        };
        if sts.provider == S3StsProvider::Aws {
            crate::audit::storage_access::record_aws_issuance(
                state,
                crate::audit::storage_access::AwsCredentialIssuance {
                    subject: sub,
                    app_id,
                    access: &mode,
                    role_arn: &sts.role_arn,
                    session_name: &session_name,
                    request_id: response.request_id(),
                    access_key_id: credentials.access_key_id(),
                    policy_sha256: &policy_sha256,
                    expiration,
                },
            )
            .await?;
        }
        Ok(Self {
            access_key_id: Some(credentials.access_key_id().to_owned()),
            secret_access_key: Some(credentials.secret_access_key().to_owned()),
            session_token: Some(credentials.session_token().to_owned()),
            meta_bucket: self.meta_bucket.clone(),
            content_bucket: self.content_bucket.clone(),
            logs_bucket: self.logs_bucket.clone(),
            region: self.region.clone(),
            expiration: Some(expiration),
            content_path_prefix,
            user_content_path_prefix,
        })
    }

    /// The S3 statements an access mode is minted with, before the KMS grant.
    /// `scoped_credentials` sends exactly this to STS, so tests read a mode's
    /// reach from here.
    fn session_policy(
        &self,
        sub: &str,
        app_id: &str,
        mode: &CredentialsAccess,
        provider: S3StsProvider,
        meta_express: bool,
    ) -> Result<flow_like_types::Value> {
        // S3-compatible providers use standard S3 policies even if an AWS
        // directory-bucket setting was left in their environment.
        let meta_express = provider == S3StsProvider::Aws && meta_express;
        let apps_prefix = format!("apps/{}", app_id);
        let db_prefix = format!("{}/storage/db", apps_prefix);
        let user_prefix = format!("users/{}/apps/{}", sub, app_id);
        let runs_prefix = format!("runs/{}", app_id);
        // The writers (`/tmp` presign, HTTP-sink offload) run both segments
        // through `storage_path_segment`, so the prefixes this credential
        // authorises have to as well — a raw `sink:abc` here would name a
        // directory nothing ever writes to.
        let (temporary_user_prefix, temporary_global_prefix) =
            crate::credentials::temporary_prefixes(sub, app_id);

        Ok(match mode {
            CredentialsAccess::EditApp => app_policy(self, &apps_prefix, meta_express, true),
            CredentialsAccess::ReadApp => app_policy(self, &apps_prefix, meta_express, false),
            CredentialsAccess::ReadAppContent => read_app_content_policy(self, &apps_prefix),
            CredentialsAccess::EditAppContent => edit_app_content_policy(self, &apps_prefix),
            CredentialsAccess::ReadAppFiles => app_files_policy(self, &apps_prefix, false),
            CredentialsAccess::EditAppFiles => app_files_policy(self, &apps_prefix, true),
            CredentialsAccess::ReadAppDb => read_app_content_policy(self, &db_prefix),
            CredentialsAccess::EditAppDb => edit_app_content_policy(self, &db_prefix),
            CredentialsAccess::EditUser => edit_user_policy(self, &user_prefix),
            CredentialsAccess::ReadUser => read_user_policy(self, &user_prefix),
            CredentialsAccess::InvokeNone => {
                invoke_none_policy(self, &user_prefix, &temporary_user_prefix)
            }
            CredentialsAccess::InvokeRead => invoke_read_policy(
                self,
                &apps_prefix,
                &user_prefix,
                &temporary_user_prefix,
                &temporary_global_prefix,
            ),
            CredentialsAccess::InvokeWrite => invoke_read_write_policy(
                self,
                &apps_prefix,
                &user_prefix,
                &temporary_user_prefix,
                &temporary_global_prefix,
            ),
            CredentialsAccess::DeviceExecute { write, expires_at } => device_execute_policy(
                &self.content_bucket,
                &self.region,
                &super::device_execute_prefixes(sub, app_id)?
                    .into_values()
                    .collect::<Vec<_>>(),
                *write,
                *expires_at,
            ),
            CredentialsAccess::ServerExecute => server_execute_policy(
                self,
                &apps_prefix,
                &user_prefix,
                &runs_prefix,
                &temporary_user_prefix,
                &temporary_global_prefix,
            ),
            CredentialsAccess::ShadowExecute => shadow_execute_policy(
                self,
                &apps_prefix,
                &user_prefix,
                &runs_prefix,
                &temporary_user_prefix,
                &temporary_global_prefix,
            ),
            CredentialsAccess::ReadLogs => read_logs_policy(self, &runs_prefix),
        })
    }
}

/// Answers what the session policy of an access mode permits, for tests in any
/// module. It understands the Allow-only shape the client file scopes use and
/// panics on anything else instead of guessing.
#[cfg(all(test, feature = "aws"))]
pub(crate) mod session_scope {
    use super::{AwsRuntimeCredentials, CredentialsAccess, S3StsProvider};

    pub(crate) const META_BUCKET: &str = "meta-secret";
    pub(crate) const CONTENT_BUCKET: &str = "content-data";

    pub(crate) struct SessionScope(flow_like_types::Value);

    impl SessionScope {
        pub(crate) fn of(sub: &str, app_id: &str, mode: &CredentialsAccess) -> Self {
            Self(
                AwsRuntimeCredentials::new(META_BUCKET, CONTENT_BUCKET, "logs", "us-east-1")
                    .session_policy(sub, app_id, mode, S3StsProvider::Aws, false)
                    .expect("the mode has a session policy"),
            )
        }

        pub(crate) fn policy(&self) -> &flow_like_types::Value {
            &self.0
        }

        /// Whether `action` is allowed on the object `key` in `bucket`.
        pub(crate) fn allows(&self, action: &str, bucket: &str, key: &str) -> bool {
            self.permits(action, &format!("arn:aws:s3:::{bucket}/{key}"), None)
        }

        /// Whether a listing of `bucket` restricted to `prefix` is allowed.
        pub(crate) fn lists(&self, bucket: &str, prefix: &str) -> bool {
            self.permits(
                "s3:ListBucket",
                &format!("arn:aws:s3:::{bucket}"),
                Some(prefix),
            )
        }

        fn permits(&self, action: &str, resource: &str, list_prefix: Option<&str>) -> bool {
            let statements = self.0["Statement"].as_array().expect("Statement array");
            statements.iter().any(|statement| {
                assert_eq!(statement["Effect"], "Allow", "{statement}");
                if !any_matches(&statement["Action"], action)
                    || !any_matches(&statement["Resource"], resource)
                {
                    return false;
                }
                let Some(condition) = statement.get("Condition") else {
                    return true;
                };
                let fence = &condition["StringLike"]["s3:prefix"];
                let sole_key = |value: &flow_like_types::Value| {
                    value.as_object().is_some_and(|object| object.len() == 1)
                };
                assert!(
                    fence.is_array() && sole_key(condition) && sole_key(&condition["StringLike"]),
                    "only the listing prefix fence is understood: {statement}"
                );
                list_prefix.is_some_and(|prefix| any_matches(fence, prefix))
            })
        }
    }

    fn any_matches(patterns: &flow_like_types::Value, value: &str) -> bool {
        patterns
            .as_array()
            .expect("a list of patterns")
            .iter()
            .any(|pattern| matches(pattern.as_str().expect("a string pattern"), value))
    }

    /// The policies end a pattern with `*` or use none at all.
    fn matches(pattern: &str, value: &str) -> bool {
        let (literal, open) = match pattern.strip_suffix('*') {
            Some(prefix) => (prefix, true),
            None => (pattern, false),
        };
        assert!(
            !literal.contains(['*', '?']),
            "unsupported wildcard in {pattern}"
        );
        if open {
            value.starts_with(literal)
        } else {
            value == literal
        }
    }
}

fn device_execute_policy(
    bucket: &str,
    region: &str,
    prefixes: &[String],
    write: bool,
    expires_at: i64,
) -> serde_json::Value {
    let bucket = format!("arn:aws:s3:::{bucket}");
    let objects = prefixes
        .iter()
        .map(|prefix| format!("{bucket}/{prefix}*"))
        .collect::<Vec<_>>();
    let list = prefixes
        .iter()
        .map(|prefix| format!("{prefix}*"))
        .collect::<Vec<_>>();
    let expiry = chrono::DateTime::from_timestamp(expires_at, 0)
        .expect("validated storage expiry")
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let actions = if write {
        vec![
            "s3:GetObject",
            "s3:PutObject",
            "s3:DeleteObject",
            "s3:AbortMultipartUpload",
            "s3:ListMultipartUploadParts",
        ]
    } else {
        vec!["s3:GetObject"]
    };
    let mut allowed = actions.clone();
    allowed.extend(["s3:ListBucket", "kms:Decrypt"]);
    if write {
        allowed.push("kms:GenerateDataKey");
    }
    let mut resources = vec![bucket.clone()];
    resources.extend(objects);
    // Put path lists only in the explicit denies to keep the policy under the
    // STS limit. These denies also constrain bucket policies granting directly
    // to the assumed session, which would bypass an implicit session denial.
    json!({"Version":"2012-10-17","Statement":[
        {"Effect":"Allow","Action":actions,"Resource":"*"},
        {"Effect":"Allow","Action":"s3:ListBucket","Resource":bucket},
        {"Effect":"Deny","NotAction":allowed,"Resource":"*"},
        {"Effect":"Deny","Action":"s3:*","NotResource":resources},
        {"Effect":"Deny","Action":"s3:ListBucket","Resource":bucket,"Condition":{"StringNotLike":{"s3:prefix":list}}},
        {"Effect":"Deny","Action":"kms:*","Resource":"*","Condition":{"StringNotEquals":{"kms:ViaService":format!("s3.{region}.amazonaws.com")}}},
        {"Effect":"Deny","Action":"*","Resource":"*","Condition":{"DateGreaterThanEquals":{"aws:CurrentTime":expiry}}}
    ]})
}

#[cfg(test)]
mod device_policy_tests {
    use super::*;
    #[test]
    fn device_policy_fits_uuid_and_auth0_scope_with_a_pinned_kms_key() {
        let prefixes = crate::credentials::device_execute_prefixes(
            "auth0|12345678901234567890",
            "12345678-1234-1234-1234-123456789123",
        )
        .unwrap()
        .into_values()
        .collect::<Vec<_>>();
        let mode = CredentialsAccess::DeviceExecute {
            write: true,
            expires_at: 1_800_000_000,
        };
        let keys = Box::leak(Box::new(KmsKeys {
            meta: None,
            content: Some(
                "arn:aws:kms:eu-central-1:123456789012:key/12345678-1234-1234-1234-123456789123"
                    .into(),
            ),
            logs: None,
        }));
        let mut policy = device_execute_policy(
            "flow-like-content",
            "eu-central-1",
            &prefixes,
            true,
            1_800_000_000,
        );
        policy["Statement"]
            .as_array_mut()
            .unwrap()
            .push(kms_statement(
                keys,
                &mode,
                kms_session_actions(&mode, false),
                "eu-central-1",
                false,
            ));
        assert!(
            policy.to_string().len() <= STS_POLICY_MAX_CHARS,
            "{}",
            policy.to_string().len()
        );
        let statements = policy["Statement"].as_array().unwrap();
        assert!(statements.iter().any(|s| s["Effect"] == "Deny"
            && s["Action"] == "s3:*"
            && s["NotResource"].as_array().is_some_and(|r| r.len() == 5)));
        assert!(statements.iter().any(|s| {
            s["Effect"] == "Deny"
                && s["Action"] == "s3:ListBucket"
                && s["Condition"]["StringNotLike"]["s3:prefix"]
                    .as_array()
                    .is_some_and(|r| r.len() == 4)
        }));
        let read =
            device_execute_policy("content", "eu-central-1", &prefixes, false, 1_800_000_000);
        let permitted = &read["Statement"][2]["NotAction"];
        assert!(
            !permitted
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a == "s3:PutObject"
                    || a == "s3:DeleteObject"
                    || a == "kms:GenerateDataKey")
        );
    }

    #[test]
    fn device_credentials_deny_direct_kms_even_without_pinned_keys() {
        let prefixes = crate::credentials::device_execute_prefixes("owner", "project")
            .unwrap()
            .into_values()
            .collect::<Vec<_>>();
        let keys = Box::leak(Box::new(KmsKeys {
            meta: None,
            content: None,
            logs: None,
        }));
        for region in ["eu-central-1", "us-east-1"] {
            for write in [false, true] {
                let mode = CredentialsAccess::DeviceExecute {
                    write,
                    expires_at: 1_800_000_000,
                };
                let mut policy =
                    device_execute_policy("content", region, &prefixes, write, 1_800_000_000);
                policy["Statement"]
                    .as_array_mut()
                    .unwrap()
                    .push(kms_statement(
                        keys,
                        &mode,
                        kms_session_actions(&mode, false),
                        region,
                        false,
                    ));
                let deny = policy["Statement"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|statement| {
                        statement["Effect"] == "Deny" && statement["Action"] == "kms:*"
                    })
                    .expect("DeviceExecute must fence common KMS permissions");
                assert_eq!(deny["Resource"], "*");
                assert_eq!(
                    deny["Condition"],
                    json!({"StringNotEquals":{"kms:ViaService":format!("s3.{region}.amazonaws.com")}})
                );
                // StringNotEquals also denies requests with no ViaService key,
                // including a direct call to KMS using the session credentials.
                assert!(policy.to_string().len() <= STS_POLICY_MAX_CHARS);
                assert_eq!(
                    kms_session_actions(&mode, false),
                    if write {
                        &["kms:Decrypt", "kms:GenerateDataKey"][..]
                    } else {
                        &["kms:Decrypt"][..]
                    }
                );
            }
        }
    }

    #[test]
    fn device_credentials_exclude_metadata_logs_global_scratch_and_other_users() {
        let prefixes = crate::credentials::device_execute_prefixes("auth0|user", "project")
            .unwrap()
            .into_values()
            .collect::<Vec<_>>();
        let policy =
            device_execute_policy("content", "eu-central-1", &prefixes, true, 1_800_000_000);
        assert!(policy.to_string().len() <= STS_POLICY_MAX_CHARS);
        assert_eq!(
            policy["Statement"][3]["NotResource"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        let wire = policy.to_string();
        for forbidden in ["metadata/", "media/", "tmp/global", "runs/", "users/other/"] {
            assert!(!wire.contains(forbidden));
        }
        assert!(wire.contains("DateGreaterThanEquals"));
        let read =
            device_execute_policy("content", "eu-central-1", &prefixes, false, 1_800_000_000)
                .to_string();
        assert!(!read.contains("s3:PutObject"));
        assert!(!read.contains("s3:DeleteObject"));
    }
}

/// STS caps a session policy at 2048 characters of plaintext.
const STS_POLICY_MAX_CHARS: usize = 2048;

#[cfg(feature = "aws")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum S3StsProvider {
    Aws,
    Rustfs,
}

#[cfg(feature = "aws")]
impl std::str::FromStr for S3StsProvider {
    type Err = flow_like_types::Error;
    fn from_str(value: &str) -> Result<Self> {
        match value {
            "aws" => Ok(Self::Aws),
            "rustfs" => Ok(Self::Rustfs),
            _ => Err(anyhow!("S3_STS_PROVIDER must be aws or rustfs")),
        }
    }
}

#[cfg(feature = "aws")]
struct StsSettings {
    provider: S3StsProvider,
    endpoint: Option<String>,
    issuer: Option<(String, String)>,
    role_arn: String,
    duration_seconds: i32,
}

#[cfg(feature = "aws")]
impl StsSettings {
    fn from_env() -> Result<Self> {
        let provider = non_empty_env("S3_STS_PROVIDER")
            .as_deref()
            .unwrap_or("aws")
            .parse()?;
        let endpoint = non_empty_env("STS_ENDPOINT_URL");
        let key = crate::storage_config::secret_env("STS_ISSUER_ACCESS_KEY")?;
        let secret = crate::storage_config::secret_env("STS_ISSUER_SECRET_KEY")?;
        let issuer = match (key, secret) {
            (Some(key), Some(secret)) => Some((key, secret)),
            (None, None) => None,
            _ => {
                return Err(anyhow!(
                    "Both STS issuer access and secret keys must be configured"
                ));
            }
        };
        if provider == S3StsProvider::Rustfs {
            if endpoint.is_none() || issuer.is_none() {
                return Err(anyhow!(
                    "RustFS requires STS_ENDPOINT_URL and dedicated STS issuer credentials"
                ));
            }
            if [
                "S3_KMS_KEY_ARN",
                "META_BUCKET_KMS_KEY_ARN",
                "CONTENT_BUCKET_KMS_KEY_ARN",
                "LOGS_BUCKET_KMS_KEY_ARN",
            ]
            .iter()
            .any(|name| non_empty_env(name).is_some())
                || env_flag("S3_KMS_BUCKET_KEY")
            {
                return Err(anyhow!(
                    "AWS SSE-KMS options are not supported by the RustFS provider profile"
                ));
            }
            if [
                "META_BUCKET_EXPRESS_ZONE",
                "CONTENT_BUCKET_EXPRESS_ZONE",
                "LOGS_BUCKET_EXPRESS_ZONE",
            ]
            .iter()
            .any(|name| env_flag(name))
            {
                return Err(anyhow!("RustFS does not support AWS S3 Express buckets"));
            }
        }
        let role_arn = non_empty_env("RUNTIME_ROLE_ARN")
            .or_else(|| {
                (provider == S3StsProvider::Rustfs)
                    .then(|| "arn:aws:iam::000000000000:role/flow-like-runtime".to_owned())
            })
            .ok_or_else(|| anyhow!("RUNTIME_ROLE_ARN environment variable not set"))?;
        let configured_duration = non_empty_env("STS_SESSION_TTL_SECONDS");
        let duration_seconds = parse_sts_duration(
            configured_duration
                .as_deref()
                .or_else(|| (provider == S3StsProvider::Rustfs).then_some("7200")),
        )?;
        Ok(Self {
            provider,
            endpoint,
            issuer,
            role_arn,
            duration_seconds,
        })
    }

    fn client(&self, shared: &aws_config::SdkConfig) -> aws_sdk_sts::Client {
        let mut config = aws_sdk_sts::config::Builder::from(shared);
        if let Some(endpoint) = &self.endpoint {
            config = config.endpoint_url(endpoint);
        }
        if let Some((key, secret)) = &self.issuer {
            config = config.credentials_provider(aws_sdk_sts::config::Credentials::new(
                key,
                secret,
                None,
                None,
                "flow-like-sts-issuer",
            ));
        }
        aws_sdk_sts::Client::from_conf(config.build())
    }
}

#[cfg(feature = "aws")]
fn parse_sts_duration(value: Option<&str>) -> Result<i32> {
    let duration = value
        .unwrap_or("3600")
        .parse::<i32>()
        .map_err(|_| anyhow!("STS_SESSION_TTL_SECONDS must be an integer"))?;
    if !(900..=43200).contains(&duration) {
        return Err(anyhow!(
            "STS_SESSION_TTL_SECONDS must be between 900 and 43200"
        ));
    }
    Ok(duration)
}

#[cfg(feature = "aws")]
fn env_flag(var: &str) -> bool {
    std::env::var(var)
        .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
        .unwrap_or(false)
}

#[cfg(feature = "aws")]
fn kms_bucket_key_enabled(value: Option<&str>) -> bool {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.eq_ignore_ascii_case("true") || value == "1")
        .unwrap_or(true)
}

#[cfg(feature = "aws")]
fn non_empty_env(var: &str) -> Option<String> {
    std::env::var(var)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Endpoint, S3 Express and SSE-KMS settings for the three buckets.
///
/// All of it comes from the environment and none of it changes within a
/// process, but `into_shared_credentials` runs on every credential handout —
/// so the whole block is resolved once and cloned from there.
#[cfg(feature = "aws")]
struct BucketConfigs {
    meta: Option<BucketConfig>,
    content: Option<BucketConfig>,
    logs: Option<BucketConfig>,
}

#[cfg(feature = "aws")]
fn bucket_configs() -> &'static BucketConfigs {
    static BUCKET_CONFIGS: std::sync::OnceLock<BucketConfigs> = std::sync::OnceLock::new();
    BUCKET_CONFIGS.get_or_init(|| {
        // Only the *explicitly configured* KMS keys become write headers.
        // A discovered key is one the bucket already applies by itself, so
        // repeating it on every request would buy nothing; naming it here is
        // how a deployment satisfies a bucket policy that refuses writes
        // arriving without `x-amz-server-side-encryption`.
        let kms = KmsKeys::configured();
        // Bucket Keys reduce KMS requests when an explicit key adds SSE-KMS headers.
        // Stores without an explicit key keep their bucket's encryption defaults.
        let kms_bucket_key = kms_bucket_key_enabled(non_empty_env("S3_KMS_BUCKET_KEY").as_deref());
        let use_path_style = env_flag("AWS_USE_PATH_STYLE");
        let public_endpoint =
            non_empty_env("S3_PUBLIC_ENDPOINT").or_else(|| non_empty_env("AWS_ENDPOINT"));

        // A bucket with no endpoint, no express flag and no key needs no
        // config at all.
        let config = |endpoint: Option<String>, express: bool, kms_key_arn: Option<String>| {
            (endpoint.is_some() || express || kms_key_arn.is_some() || use_path_style).then_some(
                BucketConfig {
                    allow_http: endpoint
                        .as_ref()
                        .is_some_and(|value| value.starts_with("http://")),
                    use_path_style,
                    endpoint,
                    express,
                    kms_key_arn,
                    kms_bucket_key,
                },
            )
        };

        BucketConfigs {
            meta: config(
                non_empty_env("META_BUCKET_ENDPOINT").or_else(|| public_endpoint.clone()),
                env_flag("META_BUCKET_EXPRESS_ZONE"),
                kms.meta.clone(),
            ),
            content: config(
                non_empty_env("CONTENT_BUCKET_ENDPOINT").or_else(|| public_endpoint.clone()),
                env_flag("CONTENT_BUCKET_EXPRESS_ZONE"),
                kms.content.clone(),
            ),
            logs: config(
                non_empty_env("LOGS_BUCKET_ENDPOINT").or_else(|| public_endpoint.clone()),
                env_flag("LOGS_BUCKET_EXPRESS_ZONE"),
                kms.logs.clone(),
            ),
        }
    })
}

/// Whether the meta bucket is an S3 Express directory bucket. On a directory
/// bucket the CreateSession token — not per-object IAM — authorizes every
/// zonal request, so the two bucket flavors need disjoint policy statements.
/// Emitting both flavors in one session policy pushed AssumeRole past its
/// packed-policy budget (PackedPolicyTooLargeException at dispatch).
#[cfg(feature = "aws")]
fn meta_bucket_express_zone() -> bool {
    bucket_configs()
        .meta
        .as_ref()
        .is_some_and(|config| config.express)
}

/// Whether any of the three buckets is an S3 Express directory bucket.
///
/// Only relevant to the KMS grant: directory buckets reach KMS as
/// `s3express`, so that service principal has to be allowed alongside `s3` —
/// but only where such a bucket exists, because every entry costs policy
/// budget.
#[cfg(feature = "aws")]
fn any_express_zone() -> bool {
    let configs = bucket_configs();
    [&configs.meta, &configs.content, &configs.logs]
        .into_iter()
        .any(|config| config.as_ref().is_some_and(|config| config.express))
}

// ============================================================================
// SSE-KMS (customer-managed keys)
// ============================================================================

/// The customer-managed KMS keys guarding the three buckets.
///
/// SSE-S3 and the AWS-managed `aws/s3` key need nothing here — S3 authorizes
/// those itself. A **customer** managed key does not: every `GetObject`
/// additionally needs `kms:Decrypt` on the key and every `PutObject`
/// additionally needs `kms:GenerateDataKey`. Session policies *intersect* with
/// the runtime role, so a policy naming only `s3:*` actions denies every
/// request against a CMK-encrypted bucket regardless of what the role itself
/// may do — which is why these grants have to be minted alongside the S3 ones
/// rather than left to the role.
#[cfg(feature = "aws")]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KmsKeys {
    pub meta: Option<String>,
    pub content: Option<String>,
    pub logs: Option<String>,
}

#[cfg(feature = "aws")]
impl KmsKeys {
    /// The explicitly configured keys, resolved once. `S3_KMS_KEY_ARN` covers
    /// the common case of one key for every bucket; the per-bucket variables
    /// override it.
    pub fn configured() -> &'static Self {
        static CONFIGURED: std::sync::OnceLock<KmsKeys> = std::sync::OnceLock::new();
        CONFIGURED.get_or_init(|| {
            let shared = non_empty_env("S3_KMS_KEY_ARN");
            let for_bucket = |var: &str| non_empty_env(var).or_else(|| shared.clone());

            KmsKeys {
                meta: for_bucket("META_BUCKET_KMS_KEY_ARN"),
                content: for_bucket("CONTENT_BUCKET_KMS_KEY_ARN"),
                logs: for_bucket("LOG_BUCKET_KMS_KEY_ARN"),
            }
        })
    }
}

/// Which buckets a credential mode touches, and therefore whose keys a pinned
/// KMS statement may name. It has to mirror the mode's S3 statements exactly:
/// a key named for a bucket the session cannot reach is a grant that buys
/// nothing, and one omitted for a bucket it can reach denies every request.
#[cfg(feature = "aws")]
struct KmsScope {
    meta: bool,
    content: bool,
    logs: bool,
}

#[cfg(feature = "aws")]
impl KmsScope {
    fn of(mode: &CredentialsAccess) -> Self {
        Self {
            // The executor modes never open the meta bucket: boards arrive as
            // presigned artifacts, widgets via the hub.
            meta: matches!(
                mode,
                CredentialsAccess::EditApp | CredentialsAccess::ReadApp
            ),
            // Every mode but `ReadLogs` works on app or user content.
            content: !matches!(mode, CredentialsAccess::ReadLogs),
            logs: matches!(
                mode,
                CredentialsAccess::ServerExecute
                    | CredentialsAccess::ShadowExecute
                    | CredentialsAccess::ReadLogs
            ),
        }
    }
}

/// The KMS actions a mode needs, tracking its effective S3 access: a reader
/// only unwraps an existing data key, a writer also has S3 wrap a new one.
#[cfg(feature = "aws")]
fn kms_session_actions(mode: &CredentialsAccess, meta_express: bool) -> &'static [&'static str] {
    const READ: &[&str] = &["kms:Decrypt"];
    const READ_WRITE: &[&str] = &["kms:Decrypt", "kms:GenerateDataKey"];

    let writes_objects = matches!(
        mode,
        CredentialsAccess::EditApp
            | CredentialsAccess::EditAppContent
            | CredentialsAccess::EditAppFiles
            | CredentialsAccess::EditAppDb
            | CredentialsAccess::EditUser
            // Despite their names, all invoke modes may write user/tmp data.
            | CredentialsAccess::InvokeNone
            | CredentialsAccess::InvokeRead
            | CredentialsAccess::InvokeWrite
            | CredentialsAccess::ServerExecute
            | CredentialsAccess::DeviceExecute { write: true, .. }
            // A shadow run may not touch app or user content, but it still
            // writes scratch and appends run logs.
            | CredentialsAccess::ShadowExecute
    );

    // S3 Express requires both permissions when it creates an SSE-KMS-backed
    // session, including a session constrained to ReadOnly.
    if writes_objects || (meta_express && matches!(mode, CredentialsAccess::ReadApp)) {
        READ_WRITE
    } else {
        READ
    }
}

/// The configured keys for the buckets a mode touches, or `None` when none of
/// them is pinned.
///
/// A bucket left unpinned contributes nothing: either it is not on a
/// customer-managed key and needs no KMS grant at all, or the deployment is
/// relying on the role policy for it. `S3_KMS_KEY_ARN` pins all three at once
/// and is the right lever whenever more than one bucket shares a key.
#[cfg(feature = "aws")]
fn scoped_kms_resources(
    keys: &'static KmsKeys,
    mode: &CredentialsAccess,
) -> Option<Vec<&'static str>> {
    let scope = KmsScope::of(mode);
    let mut resources: Vec<&'static str> = Vec::with_capacity(3);
    let candidates = [
        scope.meta.then_some(keys.meta.as_deref()).flatten(),
        scope.content.then_some(keys.content.as_deref()).flatten(),
        scope.logs.then_some(keys.logs.as_deref()).flatten(),
    ];
    for key in candidates.into_iter().flatten() {
        if !resources.contains(&key) {
            resources.push(key);
        }
    }

    (!resources.is_empty()).then_some(resources)
}

/// The KMS statement for a session policy.
///
/// `Resource: "*"` is the default and is not a widening: STS intersects the
/// session policy with the assumed role, whose bucket-module policies already
/// pin the exact CMK, `kms:ViaService` and the S3 encryption context. Naming
/// the keys here as well would only spend the 2048-character policy budget to
/// restate what the role already enforces.
///
/// A deployment that would rather not lean on the role policy alone pins the
/// keys with `S3_KMS_KEY_ARN` (or the per-bucket variables). The statement then
/// names those ARNs and carries its own `kms:ViaService` fence, so a leaked
/// session cannot reach KMS except through S3.
#[cfg(feature = "aws")]
fn kms_statement(
    keys: &'static KmsKeys,
    mode: &CredentialsAccess,
    actions: &[&str],
    region: &str,
    express: bool,
) -> flow_like_types::Value {
    let mut statement = json!({
        "Effect": "Allow",
        "Action": actions,
        "Resource": "*"
    });

    let Some(resources) = scoped_kms_resources(keys, mode) else {
        return statement;
    };

    // Directory buckets reach KMS as `s3express`, so that service principal
    // joins the fence only where such a bucket exists.
    let mut via_service = vec![format!("s3.{}.amazonaws.com", region)];
    if express {
        via_service.push(format!("s3express.{}.amazonaws.com", region));
    }

    statement["Resource"] = json!(resources);
    statement["Condition"] = json!({
        "StringEquals": { "kms:ViaService": via_service }
    });
    statement
}

/// KMS permissions have to appear in the inline AssumeRole policy as well as on
/// the assumed role. STS intersects the two, so omitting KMS here silently
/// strips the role's KMS grant from every scoped credential — including the
/// credentials behind presigned URLs, which is where it surfaces as an opaque
/// AccessDenied long after the mint succeeded.
#[cfg(feature = "aws")]
fn with_kms_session_permissions(
    mut policy: flow_like_types::Value,
    mode: &CredentialsAccess,
    actions: &[&str],
    region: &str,
) -> flow_like_types::Value {
    let statement = kms_statement(
        KmsKeys::configured(),
        mode,
        actions,
        region,
        any_express_zone(),
    );

    policy["Statement"]
        .as_array_mut()
        .expect("AWS scoped policy builders must emit a Statement array")
        .push(statement);
    policy
}

#[cfg(feature = "aws")]
impl AwsRuntimeCredentials {
    async fn store_config(&self) -> Result<FlowLikeConfig> {
        use flow_like::credentials::StoreType;
        use flow_like_types::tokio;

        let shared = SharedCredentials::Aws(self.internal_shared_credentials());
        let (meta_store, content_store, log_store) = tokio::join!(
            shared.to_store_type(StoreType::Meta),
            shared.to_store_type(StoreType::Content),
            shared.to_store_type(StoreType::Logs),
        );
        let mut config = FlowLikeConfig::with_default_store(content_store?);
        config.register_app_meta_store(meta_store?);
        config.register_log_store(log_store?);
        Ok(config)
    }

    fn internal_shared_credentials(&self) -> AwsSharedCredentials {
        let mut shared = self.aws_shared_credentials();
        if let Some(endpoint) = non_empty_env("S3_INTERNAL_ENDPOINT") {
            for config in [
                &mut shared.meta_config,
                &mut shared.content_config,
                &mut shared.logs_config,
            ] {
                let config = config.get_or_insert_with(BucketConfig::default);
                config.allow_http = endpoint.starts_with("http://");
                config.endpoint = Some(endpoint.clone());
            }
        }
        shared
    }

    /// Opens a standard-S3 `FlowLikeStore` for high-churn ephemeral prefixes
    /// (`system/dispatch/*`, `system/quota/*`, `system/hosted-ai/*`), avoiding
    /// S3 Express One Zone write/delete/list costs when `EPHEMERAL_BUCKET_NAME`
    /// is configured.
    pub(crate) async fn ephemeral_store(
        &self,
        bucket_name: String,
    ) -> Result<flow_like::flow_like_storage::files::store::FlowLikeStore> {
        use flow_like::credentials::SharedCredentialsTrait;
        if bucket_name == self.content_bucket {
            return self.aws_shared_credentials().to_store(false).await;
        }
        let mut shared = self.aws_shared_credentials();
        let endpoint = non_empty_env("EPHEMERAL_BUCKET_ENDPOINT")
            .or_else(|| non_empty_env("S3_PUBLIC_ENDPOINT"))
            .or_else(|| non_empty_env("AWS_ENDPOINT"));
        let kms_key_arn = non_empty_env("EPHEMERAL_BUCKET_KMS_KEY_ARN")
            .or_else(|| non_empty_env("S3_KMS_KEY_ARN"));
        let kms_bucket_key = kms_bucket_key_enabled(non_empty_env("S3_KMS_BUCKET_KEY").as_deref());
        let use_path_style = env_flag("AWS_USE_PATH_STYLE");
        shared.content_bucket = bucket_name;
        shared.content_config = (endpoint.is_some() || kms_key_arn.is_some() || use_path_style)
            .then_some(BucketConfig {
                allow_http: endpoint
                    .as_ref()
                    .is_some_and(|value| value.starts_with("http://")),
                use_path_style,
                endpoint,
                express: false,
                kms_key_arn,
                kms_bucket_key,
            });
        shared.to_store(false).await
    }

    /// The concrete AWS view of these credentials, including the per-bucket
    /// endpoint / express / SSE-KMS configuration read from the environment.
    fn aws_shared_credentials(&self) -> AwsSharedCredentials {
        let configs = bucket_configs();

        AwsSharedCredentials {
            access_key_id: self.access_key_id.clone(),
            secret_access_key: self.secret_access_key.clone(),
            session_token: self.session_token.clone(),
            meta_bucket: self.meta_bucket.clone(),
            content_bucket: self.content_bucket.clone(),
            logs_bucket: self.logs_bucket.clone(),
            meta_config: configs.meta.clone(),
            content_config: configs.content.clone(),
            logs_config: configs.logs.clone(),
            region: self.region.clone(),
            expiration: self.expiration,
            content_path_prefix: self.content_path_prefix.clone(),
            user_content_path_prefix: self.user_content_path_prefix.clone(),
        }
    }
}

#[cfg(feature = "aws")]
#[async_trait]
impl RuntimeCredentialsTrait for AwsRuntimeCredentials {
    fn into_shared_credentials(&self) -> SharedCredentials {
        SharedCredentials::Aws(self.aws_shared_credentials())
    }

    async fn to_db(&self, app_id: &str) -> Result<ConnectBuilder> {
        SharedCredentials::Aws(self.internal_shared_credentials())
            .to_db(app_id)
            .await
    }

    async fn to_db_scoped(&self, sub: &str, app_id: &str) -> Result<ConnectBuilder> {
        SharedCredentials::Aws(self.internal_shared_credentials())
            .to_db_scoped(sub, app_id)
            .await
    }

    #[tracing::instrument(
        name = "AwsRuntimeCredentials::to_state",
        skip(self, state),
        level = "debug"
    )]
    async fn to_state(&self, state: AppState) -> Result<FlowLikeState> {
        let http_client = HTTPClient::new_without_refetch();
        let mut config = self.store_config().await?;

        let (content_bucket, logs_bucket, key, secret, token) = (
            self.content_bucket.clone(),
            self.logs_bucket.clone(),
            self.access_key_id
                .clone()
                .ok_or(anyhow!("AWS_ACCESS_KEY_ID is not set"))?,
            self.secret_access_key
                .clone()
                .ok_or(anyhow!("AWS_SECRET_ACCESS_KEY is not set"))?,
            self.session_token.clone(),
        );

        // Run logs live on the logs bucket and the project/user databases on
        // the content bucket, so each takes its own SSE-KMS configuration.
        let shared = self.internal_shared_credentials();
        let logs_sse = flow_like::credentials::aws_credentials::s3_storage_options(
            shared.logs_config.as_ref(),
        );
        let content_sse = flow_like::credentials::aws_credentials::s3_storage_options(
            shared.content_config.as_ref(),
        );

        config.register_build_logs_database(Arc::new(make_s3_builder(
            logs_bucket,
            key.clone(),
            secret.clone(),
            token.clone(),
            logs_sse,
            self.region.clone(),
        )));
        config.register_build_project_database(Arc::new(make_s3_builder(
            content_bucket.clone(),
            key.clone(),
            secret.clone(),
            token.clone(),
            content_sse.clone(),
            self.region.clone(),
        )));
        config.register_build_user_database(Arc::new(make_s3_builder(
            content_bucket,
            key,
            secret,
            token,
            content_sse,
            self.region.clone(),
        )));

        let mut flow_like_state = FlowLikeState::new(config, http_client);

        flow_like_state.model_provider_config = state.provider.clone();
        flow_like_state.node_registry.write().await.node_registry = state.registry.clone();

        Ok(flow_like_state)
    }
}

fn make_s3_builder(
    bucket: String,
    access_key: String,
    secret_key: String,
    session_token: Option<String>,
    sse_options: Vec<(String, String)>,
    region: String,
) -> impl Fn(object_store::path::Path) -> ConnectBuilder {
    move |path| {
        let url = format!("s3://{}/{}", bucket, path);
        let mut builder = connect_lance(&url)
            .storage_option("aws_access_key_id".to_string(), access_key.clone())
            .storage_option("aws_secret_access_key".to_string(), secret_key.clone())
            .storage_option("aws_region".to_string(), region.clone());
        if let Some(token) = &session_token {
            builder = builder.storage_option("aws_session_token".to_string(), token.clone());
        }
        for (key, value) in &sse_options {
            builder = builder.storage_option(key.clone(), value.clone());
        }
        builder
    }
}

/// Run logs (`runs/{app_id}`) are written only by the server executor
/// (`ServerExecute`) and read only through the API (`ReadLogs`); the desktop
/// keeps its own local log store. None of the client-facing invoke policies
/// therefore names that prefix.
fn invoke_read_write_policy(
    credentials: &AwsRuntimeCredentials,
    apps_prefix: &str,
    user_prefix: &str,
    temporary_user_prefix: &str,
    temporary_global_prefix: &str,
) -> flow_like_types::Value {
    let policy = json!({
        "Version": "2012-10-17",
        "Statement": [
          {
            "Effect": "Allow",
            "Action": [
                "s3:ListBucket"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}", credentials.content_bucket)
            ],
            "Condition": {
                "StringLike": {
                    "s3:prefix": [
                        format!("{}/*", apps_prefix),
                        format!("{}/*", user_prefix),
                        format!("{}/*", temporary_user_prefix),
                        format!("{}/*", temporary_global_prefix)
                    ]
                }
            }
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject",
                "s3:PutObject",
                "s3:DeleteObject"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, apps_prefix),
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, user_prefix),
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_user_prefix),
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_global_prefix),
            ],
          }
        ],
    });

    policy
}

/// The executor's own grant: app and user content, scratch, and append-only
/// run logs. Nothing on the meta bucket — the board reaches the executor as a
/// presigned compiled artifact and widgets come from the hub, so this
/// credential never needs to address meta at all. On a directory bucket that
/// distinction is the whole game: `CreateSession` cannot be scoped below the
/// bucket, so the only meta grant that is not bucket-wide is none.
fn server_execute_policy(
    credentials: &AwsRuntimeCredentials,
    apps_prefix: &str,
    user_prefix: &str,
    runs_prefix: &str,
    temporary_user_prefix: &str,
    temporary_global_prefix: &str,
) -> flow_like_types::Value {
    let statements = vec![
        json!({
          "Effect": "Allow",
          "Action": [
              "s3:ListBucket"
          ],
          "Resource": [
              format!("arn:aws:s3:::{}", credentials.content_bucket)
          ],
          "Condition": {
              "StringLike": {
                  "s3:prefix": [
                      format!("{}/*", apps_prefix),
                      format!("{}/*", user_prefix),
                      format!("{}/*", temporary_user_prefix),
                      format!("{}/*", temporary_global_prefix)
                  ]
              }
          }
        }),
        json!({
          "Effect": "Allow",
          "Action": [
              "s3:GetObject",
              "s3:PutObject",
              "s3:DeleteObject"
          ],
          "Resource": [
              format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, apps_prefix),
              format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, user_prefix),
              format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_user_prefix),
              format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_global_prefix),
          ],
        }),
        json!({
          "Effect": "Allow",
          "Action": [
              "s3:ListBucket"
          ],
          "Resource": [
              format!("arn:aws:s3:::{}", credentials.logs_bucket)
          ],
          "Condition": {
              "StringLike": {
                  "s3:prefix": [
                      format!("{}/*", runs_prefix)
                  ]
              }
          }
        }),
        // Run logs are append-only: the executor creates and appends Lance
        // tables (fresh data files, `.txn` files, conditional-put manifests)
        // and never deletes; Lance's auto-cleanup is best-effort and logs on
        // denial. Without DeleteObject a compromised run cannot erase or
        // rewrite another run's audit trail.
        json!({
          "Effect": "Allow",
          "Action": [
              "s3:GetObject",
              "s3:PutObject"
          ],
          "Resource": [
              format!("arn:aws:s3:::{}/{}/*", credentials.logs_bucket, runs_prefix),
          ],
        }),
    ];
    json!({
        "Version": "2012-10-17",
        "Statement": statements,
    })
}

/// `server_execute_policy` for a shadow/replay run: identical list, log and
/// meta statements, but `s3:PutObject`/`s3:DeleteObject` are dropped on the
/// app and user content prefixes — a shadow run reads live content and may
/// never mutate it. Scratch (`tmp/*`) keeps read/write so request-file
/// offloads and cache paths still work, and run logs stay append-only so the
/// shadow run itself is recorded.
fn shadow_execute_policy(
    credentials: &AwsRuntimeCredentials,
    apps_prefix: &str,
    user_prefix: &str,
    runs_prefix: &str,
    temporary_user_prefix: &str,
    temporary_global_prefix: &str,
) -> flow_like_types::Value {
    let mut policy = server_execute_policy(
        credentials,
        apps_prefix,
        user_prefix,
        runs_prefix,
        temporary_user_prefix,
        temporary_global_prefix,
    );

    // Statement 1 is the content-bucket object statement (see
    // `server_execute_policy`); split it into read-only app/user content plus
    // read-write scratch. Rebuilding it here instead of duplicating the whole
    // policy keeps the two modes from drifting, and the split stays within the
    // STS packed-policy budget the ServerExecute tests pin.
    policy["Statement"][1] = json!({
      "Effect": "Allow",
      "Action": [
          "s3:GetObject"
      ],
      "Resource": [
          format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, apps_prefix),
          format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, user_prefix),
      ],
    });
    policy["Statement"]
        .as_array_mut()
        .expect("server_execute_policy statements are an array")
        .push(json!({
          "Effect": "Allow",
          "Action": [
              "s3:GetObject",
              "s3:PutObject",
              "s3:DeleteObject"
          ],
          "Resource": [
              format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_user_prefix),
              format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_global_prefix),
          ],
        }));

    policy
}

fn invoke_read_policy(
    credentials: &AwsRuntimeCredentials,
    apps_prefix: &str,
    user_prefix: &str,
    temporary_user_prefix: &str,
    temporary_global_prefix: &str,
) -> flow_like_types::Value {
    let policy = json!({
        "Version": "2012-10-17",
        "Statement": [
          {
            "Effect": "Allow",
            "Action": [
                "s3:ListBucket"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}", credentials.content_bucket)
            ],
            "Condition": {
                "StringLike": {
                    "s3:prefix": [
                        format!("{}/*", apps_prefix),
                        format!("{}/*", user_prefix),
                        format!("{}/*", temporary_user_prefix),
                        format!("{}/*", temporary_global_prefix)
                    ]
                }
            }
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject",
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, apps_prefix),
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_global_prefix),
            ],
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject",
                "s3:PutObject",
                "s3:DeleteObject"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, user_prefix),
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_user_prefix),
            ],
          }
        ],
    });

    policy
}

fn invoke_none_policy(
    credentials: &AwsRuntimeCredentials,
    user_prefix: &str,
    temporary_user_prefix: &str,
) -> flow_like_types::Value {
    let policy = json!({
        "Version": "2012-10-17",
        "Statement": [
          {
            "Effect": "Allow",
            "Action": [
                "s3:ListBucket"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}", credentials.content_bucket),
            ],
            "Condition": {
                "StringLike": {
                    "s3:prefix": [
                        format!("{}/*", user_prefix),
                        format!("{}/*", temporary_user_prefix),
                    ]
                }
            }
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject",
                "s3:PutObject",
                "s3:DeleteObject"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, user_prefix),
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, temporary_user_prefix),
            ],
          }
        ],
    });

    policy
}

fn app_policy(
    credentials: &AwsRuntimeCredentials,
    apps_prefix: &str,
    meta_express: bool,
    write: bool,
) -> flow_like_types::Value {
    let mut buckets = vec![format!("arn:aws:s3:::{}", credentials.content_bucket)];
    if !meta_express {
        buckets.push(format!("arn:aws:s3:::{}", credentials.meta_bucket));
    }
    let objects = buckets
        .iter()
        .map(|bucket| format!("{bucket}/{apps_prefix}/*"))
        .collect::<Vec<_>>();
    let actions = if write {
        vec!["s3:GetObject", "s3:PutObject", "s3:DeleteObject"]
    } else {
        vec!["s3:GetObject"]
    };
    let mut statements = vec![
        json!({
            "Effect": "Allow",
            "Action": ["s3:ListBucket"],
            "Resource": buckets,
            "Condition": {"StringLike": {"s3:prefix": [format!("{apps_prefix}/*")]}},
        }),
        json!({
            "Effect": "Allow",
            "Action": actions,
            "Resource": objects,
        }),
    ];
    if meta_express {
        // Directory buckets authorize zonal requests through CreateSession,
        // not object ARNs. Keep the existing role-policy resource boundary.
        let mut session = json!({
            "Effect": "Allow",
            "Action": ["s3express:CreateSession"],
            "Resource": ["*"],
        });
        if !write {
            session["Condition"] = json!({
                "StringEquals": {"s3express:SessionMode": "ReadOnly"},
            });
        }
        statements.push(session);
    }
    json!({"Version": "2012-10-17", "Statement": statements})
}

/// Read and write scope within the content bucket. Metadata stays behind the
/// API's resource permissions and validation. Callers choose the content prefix:
/// full app content, the project database, or the upload directory.
fn edit_app_content_policy(
    credentials: &AwsRuntimeCredentials,
    apps_prefix: &str,
) -> flow_like_types::Value {
    let policy = json!({
        "Version": "2012-10-17",
        "Statement": [
          {
            "Effect": "Allow",
            "Action": [
                "s3:ListBucket"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}", credentials.content_bucket)
            ],
            "Condition": {
                "StringLike": {
                    "s3:prefix": [
                        format!("{}/*", apps_prefix),
                    ]
                }
            }
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject",
                "s3:PutObject",
                "s3:DeleteObject"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, apps_prefix),
            ],
          }
        ],
    });

    policy
}

fn app_files_policy(
    credentials: &AwsRuntimeCredentials,
    apps_prefix: &str,
    write: bool,
) -> flow_like_types::Value {
    let upload_prefix = format!("{apps_prefix}/upload");
    if write {
        edit_app_content_policy(credentials, &upload_prefix)
    } else {
        read_app_content_policy(credentials, &upload_prefix)
    }
}

/// Read access to the content prefix excludes metadata that needs server-side
/// secret stripping. Offline forks sign individual files instead of issuing this
/// broader grant, so their exclusions remain enforced by the server.
fn read_app_content_policy(
    credentials: &AwsRuntimeCredentials,
    apps_prefix: &str,
) -> flow_like_types::Value {
    let policy = json!({
        "Version": "2012-10-17",
        "Statement": [
          {
            "Effect": "Allow",
            "Action": [
                "s3:ListBucket"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}", credentials.content_bucket)
            ],
            "Condition": {
                "StringLike": {
                    "s3:prefix": [
                        format!("{}/*", apps_prefix),
                    ]
                }
            }
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, apps_prefix),
            ],
          }
        ],
    });

    policy
}

fn edit_user_policy(
    credentials: &AwsRuntimeCredentials,
    user_prefix: &str,
) -> flow_like_types::Value {
    let policy = json!({
        "Version": "2012-10-17",
        "Statement": [
          {
            "Effect": "Allow",
            "Action": [
                "s3:ListBucket"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}", credentials.content_bucket)
            ],
            "Condition": {
                "StringLike": {
                    "s3:prefix": [
                        format!("{}/*", user_prefix),
                    ]
                }
            }
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject",
                "s3:PutObject",
                "s3:DeleteObject"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, user_prefix),
            ],
          }
        ],
    });

    policy
}

fn read_user_policy(
    credentials: &AwsRuntimeCredentials,
    user_prefix: &str,
) -> flow_like_types::Value {
    let policy = json!({
        "Version": "2012-10-17",
        "Statement": [
          {
            "Effect": "Allow",
            "Action": [
                "s3:ListBucket"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}", credentials.content_bucket)
            ],
            "Condition": {
                "StringLike": {
                    "s3:prefix": [
                        format!("{}/*", user_prefix),
                    ]
                }
            }
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.content_bucket, user_prefix),
            ],
          }
        ],
    });

    policy
}

/// `ServerExecute` writes run logs to the **logs** bucket, so that is where
/// `ReadLogs` has to look. Naming the content bucket here pointed the reader
/// at a prefix nothing writes.
fn read_logs_policy(
    credentials: &AwsRuntimeCredentials,
    runs_prefix: &str,
) -> flow_like_types::Value {
    let policy = json!({
        "Version": "2012-10-17",
        "Statement": [
          {
            "Effect": "Allow",
            "Action": [
                "s3:ListBucket"
            ],
            "Resource": [
                format!("arn:aws:s3:::{}", credentials.logs_bucket),
            ],
            "Condition": {
                "StringLike": {
                    "s3:prefix": [
                        format!("{}/*", runs_prefix),
                    ]
                }
            }
          },
          {
            "Effect": "Allow",
            "Action": [
                "s3:GetObject",
            ],
            "Resource": [
                format!("arn:aws:s3:::{}/{}/*", credentials.logs_bucket, runs_prefix),
            ],
          }
        ],
    });

    policy
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(all(test, feature = "aws"))]
mod tests {
    use super::*;
    use crate::credentials::RuntimeCredentialsTrait;
    use flow_like_storage::Path;
    use flow_like_storage::object_store::ObjectStoreExt;
    use flow_like_types::json::{from_str, to_string};
    use flow_like_types::tokio;

    #[test]
    fn kms_bucket_keys_default_on_for_explicit_keys_and_preserve_opt_out() {
        for value in [
            None,
            Some(""),
            Some(" "),
            Some("true"),
            Some("TRUE"),
            Some("1"),
        ] {
            let config = BucketConfig {
                kms_key_arn: Some("arn:aws:kms:eu-central-1:123456789012:key/test".into()),
                kms_bucket_key: kms_bucket_key_enabled(value),
                ..Default::default()
            };
            assert!(
                sse_kms_storage_options(Some(&config))
                    .contains(&("aws_sse_bucket_key_enabled".into(), "true".into()))
            );
        }
        for value in ["false", "FALSE", "0"] {
            assert!(!kms_bucket_key_enabled(Some(value)));
        }
        let no_key = BucketConfig {
            kms_bucket_key: kms_bucket_key_enabled(None),
            ..Default::default()
        };
        assert!(sse_kms_storage_options(Some(&no_key)).is_empty());
    }

    #[test]
    fn sts_provider_and_lifetime_are_explicit() {
        assert_eq!(
            "rustfs".parse::<S3StsProvider>().unwrap(),
            S3StsProvider::Rustfs
        );
        assert!("unknown".parse::<S3StsProvider>().is_err());
        assert_eq!(parse_sts_duration(None).unwrap(), 3600);
        assert_eq!(parse_sts_duration(Some("900")).unwrap(), 900);
        for invalid in ["0", "899", "43201", "-1", "garbage"] {
            assert!(parse_sts_duration(Some(invalid)).is_err());
        }
    }

    /// Exercise the locked AWS SDK against a local STS endpoint, including the
    /// signed issuer identity and the provider's returned expiry.
    #[tokio::test]
    async fn sts_client_uses_dedicated_endpoint_issuer_and_returned_expiration() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let expires = chrono::Utc::now() + chrono::Duration::minutes(17);
        let expiry_text = expires.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let response = format!(
            r#"<AssumeRoleResponse xmlns="https://sts.amazonaws.com/doc/2011-06-15/"><AssumeRoleResult><Credentials><AccessKeyId>scoped-key</AccessKeyId><SecretAccessKey>scoped-secret</SecretAccessKey><SessionToken>scoped-token</SessionToken><Expiration>{expiry_text}</Expiration></Credentials></AssumeRoleResult><ResponseMetadata><RequestId>test-request</RequestId></ResponseMetadata></AssumeRoleResponse>"#
        );
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let read = stream.read(&mut chunk).await.unwrap();
                assert_ne!(read, 0);
                request.extend_from_slice(&chunk[..read]);
                if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]);
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or_default();
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        let shared = aws_config::SdkConfig::builder()
            .behavior_version(aws_config::BehaviorVersion::latest())
            .region(aws_sdk_sts::config::Region::new("us-east-1"))
            .credentials_provider(aws_sdk_sts::config::SharedCredentialsProvider::new(
                aws_sdk_sts::config::Credentials::new(
                    "api-key",
                    "api-secret",
                    None,
                    None,
                    "api-test",
                ),
            ))
            .build();
        let settings = StsSettings {
            provider: S3StsProvider::Rustfs,
            endpoint: Some(format!("http://{address}")),
            issuer: Some(("issuer-key".into(), "issuer-secret".into())),
            role_arn: "arn:aws:iam::000000000000:role/test".into(),
            duration_seconds: 900,
        };
        let response = settings.client(&shared).assume_role()
            .role_arn(&settings.role_arn).role_session_name("test-session")
            .duration_seconds(settings.duration_seconds)
            .policy(r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":["s3:GetObject"],"Resource":["arn:aws:s3:::content/apps/a/*"]}]}"#)
            .send().await.unwrap();
        let request = tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert!(request.contains("Credential=issuer-key/"));
        assert!(!request.contains("api-key"));
        assert!(request.contains("/us-east-1/sts/aws4_request"));
        assert!(request.contains("Action=AssumeRole"));
        assert!(request.contains("DurationSeconds=900"));
        assert!(request.contains("Policy="));
        let credentials = AwsRuntimeCredentials::from(response.credentials.unwrap());
        assert_eq!(credentials.session_token.as_deref(), Some("scoped-token"));
        assert_eq!(
            credentials.expiration.unwrap().timestamp(),
            expires.timestamp()
        );
    }

    #[tokio::test]
    #[ignore]
    async fn test_aws_master_credentials_setup() {
        let creds = AwsRuntimeCredentials::from_env();
        assert!(
            creds.access_key_id.is_some(),
            "AWS_ACCESS_KEY_ID must be set"
        );
        assert!(
            creds.secret_access_key.is_some(),
            "AWS_SECRET_ACCESS_KEY must be set"
        );
        assert!(
            !creds.meta_bucket.is_empty(),
            "META_BUCKET or META_BUCKET_NAME must be set"
        );
        assert!(
            !creds.content_bucket.is_empty(),
            "CONTENT_BUCKET or CONTENT_BUCKET_NAME must be set"
        );
    }

    #[tokio::test]
    #[ignore]
    async fn test_aws_master_credentials_can_write() {
        let creds = AwsRuntimeCredentials::from_env();
        let shared = creds.into_shared_credentials();
        let store = shared
            .to_store(false)
            .await
            .expect("Failed to create store from master credentials");

        let test_path = format!(
            "test/master-write-test-{}.txt",
            flow_like_types::create_id()
        );
        let path = Path::from(test_path.as_str());

        match &store {
            flow_like::flow_like_storage::files::store::FlowLikeStore::AWS(s) => {
                s.put(&path, b"test content".to_vec().into())
                    .await
                    .expect("Master credentials should be able to write");
                s.delete(&path).await.ok();
            }
            _ => panic!("Expected AWS store"),
        }
    }

    #[tokio::test]
    #[ignore]
    async fn test_aws_master_credentials_can_read() {
        let creds = AwsRuntimeCredentials::from_env();
        let shared = creds.into_shared_credentials();
        let store = shared
            .to_store(false)
            .await
            .expect("Failed to create store from master credentials");

        let test_path = format!("test/master-read-test-{}.txt", flow_like_types::create_id());
        let path = Path::from(test_path.as_str());
        let content = b"read test content";

        match &store {
            flow_like::flow_like_storage::files::store::FlowLikeStore::AWS(s) => {
                s.put(&path, content.to_vec().into())
                    .await
                    .expect("Setup: write should succeed");

                let result = s.get(&path).await.expect("Read should succeed");
                let bytes = result.bytes().await.expect("Should get bytes");
                assert_eq!(bytes.as_ref(), content);

                s.delete(&path).await.ok();
            }
            _ => panic!("Expected AWS store"),
        }
    }

    fn test_aws_runtime_credentials() -> AwsRuntimeCredentials {
        AwsRuntimeCredentials {
            access_key_id: Some("AKIATEST".to_string()),
            secret_access_key: Some("secret".to_string()),
            session_token: Some("token".to_string()),
            meta_bucket: "meta-secret".to_string(),
            content_bucket: "content-data".to_string(),
            logs_bucket: "logs".to_string(),
            region: "us-east-1".to_string(),
            expiration: None,
            content_path_prefix: None,
            user_content_path_prefix: None,
        }
    }

    /// Reads each scope through the mode table, so a read mode wired to the
    /// write policy or to another directory fails here.
    #[test]
    fn app_file_modes_isolate_uploads_from_databases_metadata_and_other_apps() {
        use super::session_scope::{CONTENT_BUCKET, META_BUCKET, SessionScope};

        for (mode, write) in [
            (CredentialsAccess::ReadAppFiles, false),
            (CredentialsAccess::EditAppFiles, true),
        ] {
            let scope = SessionScope::of("user-1", "app-1", &mode);
            let upload = "apps/app-1/upload/reports/report.csv";
            assert!(scope.allows("s3:GetObject", CONTENT_BUCKET, upload));
            assert_eq!(scope.allows("s3:PutObject", CONTENT_BUCKET, upload), write);
            assert_eq!(
                scope.allows("s3:DeleteObject", CONTENT_BUCKET, upload),
                write
            );

            for (bucket, key) in [
                (
                    CONTENT_BUCKET,
                    "apps/app-1/storage/db/table.lance/data/file",
                ),
                (CONTENT_BUCKET, "apps/app-1/metadata/secret.json"),
                (META_BUCKET, "apps/app-1/upload/report.csv"),
                (META_BUCKET, "apps/app-1/boards/secret.board"),
                (CONTENT_BUCKET, "apps/app-10/upload/report.csv"),
                (CONTENT_BUCKET, "apps/app-1/upload-other/report.csv"),
                (CONTENT_BUCKET, "users/user-1/apps/app-1/upload/report.csv"),
                (CONTENT_BUCKET, "tmp/user/user-1/apps/app-1/report.csv"),
                ("logs", "runs/app-1/log.lance"),
            ] {
                for action in ["s3:GetObject", "s3:PutObject", "s3:DeleteObject"] {
                    assert!(
                        !scope.allows(action, bucket, key),
                        "{mode} must not allow {action} on {bucket}/{key}"
                    );
                }
            }
        }
    }

    #[test]
    fn app_file_modes_list_only_inside_the_upload_directory() {
        use super::session_scope::{CONTENT_BUCKET, META_BUCKET, SessionScope};

        for mode in [
            CredentialsAccess::ReadAppFiles,
            CredentialsAccess::EditAppFiles,
        ] {
            let scope = SessionScope::of("user-1", "app-1", &mode);
            assert!(scope.lists(CONTENT_BUCKET, "apps/app-1/upload/"));
            assert!(scope.lists(CONTENT_BUCKET, "apps/app-1/upload/reports/"));
            // The bare directory name also prefixes its siblings, so a listing
            // is granted only from the slash-terminated directory down.
            for prefix in [
                "",
                "apps/app-1/",
                "apps/app-1/upload",
                "apps/app-1/storage/db/",
                "apps/app-10/upload/",
                "apps/app-1/upload-other/",
                "users/user-1/apps/app-1/",
            ] {
                assert!(
                    !scope.lists(CONTENT_BUCKET, prefix),
                    "{mode} must not list {prefix:?}"
                );
            }
            assert!(!scope.lists(META_BUCKET, "apps/app-1/upload/"));

            let mut policy = scope.policy().clone();
            policy["Statement"]
                .as_array_mut()
                .expect("statements")
                .push(kms_statement(
                    test_kms_keys(),
                    &mode,
                    kms_session_actions(&mode, true),
                    "eu-central-1",
                    true,
                ));
            assert!(policy.to_string().len() <= STS_POLICY_MAX_CHARS);
            assert_eq!(
                scoped_content_path_prefixes("apps/app-1", "users/user-1/apps/app-1", &mode),
                (Some("apps/app-1".to_owned()), None)
            );
        }
    }

    #[tokio::test]
    async fn state_routes_log_sidecars_separately_from_content_and_scratch() {
        let config = test_aws_runtime_credentials()
            .store_config()
            .await
            .expect("stores build without network requests");

        for (store, expected_bucket) in [
            (config.stores.app_meta_store, "meta-secret"),
            (config.stores.app_storage_store, "content-data"),
            (config.stores.temporary_store, "content-data"),
            (config.stores.log_store, "logs"),
        ] {
            assert_eq!(
                store.expect("store is registered").as_generic().to_string(),
                format!("AmazonS3({expected_bucket})")
            );
        }
    }

    /// The regression this file carried: the policies interpolated the raw
    /// `sub` while every writer ran it through `storage_path_segment`, so a
    /// `sink:…` subject — which is what `trigger_http` uses whenever no PAT
    /// user resolves — produced a policy for a directory nothing writes to.
    #[test]
    fn test_aws_temporary_prefixes_match_what_the_writers_build() {
        let (temporary_user_prefix, _) =
            crate::credentials::temporary_prefixes("sink:abc", "app-1");
        let policy = to_string(&invoke_none_policy(
            &test_aws_runtime_credentials(),
            "users/sink:abc/apps/app-1",
            &temporary_user_prefix,
        ))
        .expect("policy should serialize");

        assert!(
            policy.contains(&format!("content-data/{temporary_user_prefix}/*")),
            "policy must name the prefix the writers use: {policy}"
        );
        assert!(
            !policy.contains("tmp/user/sink:abc"),
            "the raw subject must never reach a scratch prefix: {policy}"
        );
    }

    #[test]
    fn test_aws_invoke_policies_do_not_grant_meta_access() {
        let creds = test_aws_runtime_credentials();
        let apps_prefix = "apps/app-1";
        let user_prefix = "users/user-1/apps/app-1";
        let runs_prefix = "runs/app-1";
        let temporary_user_prefix = "tmp/user/user-1/apps/app-1";
        let temporary_global_prefix = "tmp/global/apps/app-1";

        let policies = [
            (
                "InvokeNone",
                invoke_none_policy(&creds, user_prefix, temporary_user_prefix),
            ),
            (
                "InvokeRead",
                invoke_read_policy(
                    &creds,
                    apps_prefix,
                    user_prefix,
                    temporary_user_prefix,
                    temporary_global_prefix,
                ),
            ),
            (
                "InvokeWrite",
                invoke_read_write_policy(
                    &creds,
                    apps_prefix,
                    user_prefix,
                    temporary_user_prefix,
                    temporary_global_prefix,
                ),
            ),
        ];

        for (mode, policy) in policies {
            let policy = to_string(&policy).expect("policy should serialize");
            assert!(
                !policy.contains("meta-secret"),
                "{mode} must not grant access to the meta bucket"
            );
            assert!(
                !policy.contains("s3express:CreateSession"),
                "{mode} should not need S3 Express sessions without meta access"
            );
            assert!(
                !policy.contains(runs_prefix),
                "{mode} must not reach the app's run logs; only ServerExecute writes and ReadLogs reads them"
            );
        }
    }

    #[test]
    fn test_aws_invoke_none_does_not_grant_app_content_access() {
        let creds = test_aws_runtime_credentials();
        let policy = invoke_none_policy(
            &creds,
            "users/user-1/apps/app-1",
            "tmp/user/user-1/apps/app-1",
        );
        let policy = to_string(&policy).expect("policy should serialize");

        assert!(
            !policy.contains("content-data/apps/app-1/*"),
            "InvokeNone must not grant app content access"
        );
        assert!(policy.contains("content-data/users/user-1/apps/app-1/*"));
        assert!(policy.contains("content-data/tmp/user/user-1/apps/app-1/*"));
        assert!(!policy.contains("content-data/runs/app-1/*"));
    }

    #[test]
    fn test_aws_invoke_none_shared_shape_has_no_app_content_prefix() {
        let (app, user) = scoped_content_path_prefixes(
            "apps/app-1",
            "users/user-1/apps/app-1",
            &CredentialsAccess::InvokeNone,
        );

        assert_eq!(app, None);
        assert_eq!(user, Some("users/user-1/apps/app-1".to_string()));
    }

    /// The executor's board arrives as a presigned compiled artifact and its
    /// widgets come from the hub, so its credential must not be able to
    /// address the meta bucket at all — on a directory bucket any
    /// `CreateSession` grant is bucket-wide, so "none" is the only scope.
    #[test]
    fn test_aws_server_execute_grants_no_meta_access() {
        let creds = test_aws_runtime_credentials();
        let policy = server_execute_policy(
            &creds,
            "apps/app-1",
            "users/user-1/apps/app-1",
            "runs/app-1",
            "tmp/user/user-1/apps/app-1",
            "tmp/global/apps/app-1",
        );
        let statements = policy["Statement"]
            .as_array()
            .expect("policy statements should be an array");
        for statement in statements {
            assert!(
                !statement["Resource"].to_string().contains("meta-secret"),
                "ServerExecute must not name the meta bucket: {statement}"
            );
        }
        let json = to_string(&policy).expect("policy should serialize");
        assert!(
            !json.contains("s3express"),
            "ServerExecute must not be able to open an express session: {json}"
        );
        assert!(json.contains("content-data/apps/app-1/*"));
        assert!(json.contains("logs/runs/app-1/*"));
        let logs_actions = statements
            .iter()
            .find(|statement| statement["Resource"].to_string().contains("logs/runs"))
            .expect("server execute should include run-log object access")["Action"]
            .to_string();
        assert!(logs_actions.contains("PutObject"));
        assert!(
            !logs_actions.contains("DeleteObject"),
            "ServerExecute run logs are append-only"
        );
    }

    /// A shadow run reads live app/user content but may never mutate it;
    /// scratch stays writable and run logs stay append-only.
    #[test]
    fn test_aws_shadow_execute_drops_content_writes_but_keeps_reads() {
        let creds = test_aws_runtime_credentials();
        let apps_prefix = "apps/app-1";
        let user_prefix = "users/user-1/apps/app-1";
        let policy = shadow_execute_policy(
            &creds,
            apps_prefix,
            user_prefix,
            "runs/app-1",
            "tmp/user/user-1/apps/app-1",
            "tmp/global/apps/app-1",
        );
        let statements = policy["Statement"]
            .as_array()
            .expect("policy statements should be an array");

        for statement in statements {
            let actions = statement["Action"].to_string();
            let resources = statement["Resource"].to_string();
            if !actions.contains("PutObject") && !actions.contains("DeleteObject") {
                continue;
            }
            assert!(
                !resources.contains(&format!("content-data/{apps_prefix}/"))
                    && !resources.contains(&format!("content-data/{user_prefix}/")),
                "ShadowExecute must not write app or user content: {statement}"
            );
        }

        let json = to_string(&policy).expect("policy should serialize");
        assert!(
            json.contains("content-data/apps/app-1/*"),
            "app content stays readable: {json}"
        );
        assert!(
            json.contains("content-data/tmp/user/user-1/apps/app-1/*"),
            "scratch stays reachable: {json}"
        );
        let logs_actions = statements
            .iter()
            .find(|statement| statement["Resource"].to_string().contains("logs/runs"))
            .expect("shadow execute still records run logs")["Action"]
            .to_string();
        assert!(logs_actions.contains("PutObject"));
        assert!(!logs_actions.contains("DeleteObject"));
    }

    /// The shadow variant adds one statement to `server_execute_policy`; both
    /// flavors must keep headroom under the 2048-char STS plaintext cap with
    /// realistic id lengths.
    #[test]
    fn test_aws_shadow_execute_stays_within_policy_budget() {
        let creds = test_aws_runtime_credentials();
        let app = "apps/v8f5p73w00itor03zlrai22w";
        let user = "users/auth0|64c9f0aa11bb22cc33dd44ee/apps/v8f5p73w00itor03zlrai22w";
        let runs = "runs/v8f5p73w00itor03zlrai22w";
        let tmp_user = "tmp/user/auth0|64c9f0aa11bb22cc33dd44ee/apps/v8f5p73w00itor03zlrai22w";
        let tmp_global = "tmp/global/apps/v8f5p73w00itor03zlrai22w";

        let policy = shadow_execute_policy(&creds, app, user, runs, tmp_user, tmp_global);
        let json = to_string(&policy).expect("policy should serialize");
        assert!(
            json.len() < 2000,
            "ShadowExecute policy grew to {} chars",
            json.len()
        );
    }

    /// Carrying meta statements once pushed AssumeRole past its packed-policy
    /// budget in production (PackedPolicyTooLargeException at dispatch). With
    /// the meta grant gone entirely the policy is smaller than either old
    /// flavor; keep it that way.
    #[test]
    fn test_aws_server_execute_stays_within_policy_budget() {
        let creds = test_aws_runtime_credentials();
        // Realistic id lengths: generated app ids and IdP subjects are long,
        // and every prefix repeats them several times.
        let app = "apps/v8f5p73w00itor03zlrai22w";
        let user = "users/auth0|64c9f0aa11bb22cc33dd44ee/apps/v8f5p73w00itor03zlrai22w";
        let runs = "runs/v8f5p73w00itor03zlrai22w";
        let tmp_user = "tmp/user/auth0|64c9f0aa11bb22cc33dd44ee/apps/v8f5p73w00itor03zlrai22w";
        let tmp_global = "tmp/global/apps/v8f5p73w00itor03zlrai22w";

        let policy = server_execute_policy(&creds, app, user, runs, tmp_user, tmp_global);
        let json = to_string(&policy).expect("policy should serialize");
        assert!(!json.contains("meta-secret"));
        assert!(!json.contains("s3express"));
        // STS caps the plaintext at 2048 characters and packs it into a
        // shared binary quota; keep real headroom.
        assert!(
            json.len() < 1600,
            "ServerExecute policy grew to {} chars",
            json.len()
        );
    }

    /// On a directory (S3 Express) bucket, per-object IAM statements are not
    /// evaluated. The CreateSession mode is the only thing that separates
    /// read from write. Read-only modes must therefore pin the session mode.
    #[test]
    fn test_aws_read_only_meta_modes_pin_readonly_express_session() {
        let creds = test_aws_runtime_credentials();
        let apps_prefix = "apps/app-1";

        let create_session_mode = |policy: flow_like_types::Value| -> Option<String> {
            policy["Statement"]
                .as_array()
                .expect("statements")
                .iter()
                .find(|s| s["Action"].to_string().contains("s3express:CreateSession"))
                .map(|s| s["Condition"]["StringEquals"]["s3express:SessionMode"].to_string())
        };

        assert_eq!(
            create_session_mode(app_policy(&creds, apps_prefix, true, false)).as_deref(),
            Some("\"ReadOnly\""),
            "ReadApp must only obtain ReadOnly express sessions"
        );
        assert_eq!(
            create_session_mode(server_execute_policy(
                &creds,
                apps_prefix,
                "users/user-1/apps/app-1",
                "runs/app-1",
                "tmp/user/user-1/apps/app-1",
                "tmp/global/apps/app-1",
            )),
            None,
            "ServerExecute must not be able to open any express session"
        );
        assert_eq!(
            create_session_mode(app_policy(&creds, apps_prefix, true, true)).as_deref(),
            Some("null"),
            "EditApp legitimately writes the meta bucket"
        );

        for mode in [CredentialsAccess::ReadApp, CredentialsAccess::EditApp] {
            let policy = creds
                .session_policy("user-1", "app-1", &mode, S3StsProvider::Aws, true)
                .unwrap();
            let statements = policy["Statement"].as_array().unwrap();
            assert_eq!(statements.len(), 3);
            assert_eq!(statements[2]["Resource"], json!(["*"]));
            assert_eq!(
                statements[0]["Resource"],
                json!(["arn:aws:s3:::content-data"])
            );
            assert_eq!(
                statements[1]["Resource"],
                json!(["arn:aws:s3:::content-data/apps/app-1/*"])
            );
            assert!(!policy.to_string().contains("arn:aws:s3express:"));
        }
    }

    #[test]
    fn rustfs_supported_modes_use_only_standard_s3_policies() {
        let creds = test_aws_runtime_credentials();
        // DeviceExecute is rejected for RustFS before policy construction.
        for mode in [
            CredentialsAccess::EditApp,
            CredentialsAccess::ReadApp,
            CredentialsAccess::ReadAppContent,
            CredentialsAccess::EditAppContent,
            CredentialsAccess::ReadAppFiles,
            CredentialsAccess::EditAppFiles,
            CredentialsAccess::ReadAppDb,
            CredentialsAccess::EditAppDb,
            CredentialsAccess::EditUser,
            CredentialsAccess::ReadUser,
            CredentialsAccess::InvokeNone,
            CredentialsAccess::InvokeRead,
            CredentialsAccess::InvokeWrite,
            CredentialsAccess::ServerExecute,
            CredentialsAccess::ShadowExecute,
            CredentialsAccess::ReadLogs,
        ] {
            let standard = creds
                .session_policy("user-1", "app-1", &mode, S3StsProvider::Aws, false)
                .unwrap();
            for configured_express in [false, true] {
                let policy = creds
                    .session_policy(
                        "user-1",
                        "app-1",
                        &mode,
                        S3StsProvider::Rustfs,
                        configured_express,
                    )
                    .unwrap();
                assert_eq!(policy, standard, "{mode:?}");
                assert!(!policy.to_string().contains("s3express"), "{mode:?}");
                for statement in policy["Statement"].as_array().unwrap() {
                    for action in statement["Action"].as_array().unwrap() {
                        assert!(action.as_str().unwrap().starts_with("s3:"), "{mode:?}");
                    }
                    for resource in statement["Resource"].as_array().unwrap() {
                        assert!(
                            resource.as_str().unwrap().starts_with("arn:aws:s3:::"),
                            "{mode:?}: {resource}"
                        );
                    }
                }
                assert!(to_string(&policy).unwrap().len() <= STS_POLICY_MAX_CHARS);
            }
        }
    }

    #[test]
    fn rustfs_app_policies_keep_metadata_content_and_app_boundaries() {
        use super::session_scope::{CONTENT_BUCKET, META_BUCKET, SessionScope};

        let creds = test_aws_runtime_credentials();
        let mut fixture = json!({});
        for (mode, write, name) in [
            (CredentialsAccess::ReadApp, false, "ReadApp"),
            (CredentialsAccess::EditApp, true, "EditApp"),
        ] {
            let scope = SessionScope::of("user-1", "app-1", &mode);
            let policy = creds
                .session_policy("user-1", "app-1", &mode, S3StsProvider::Rustfs, true)
                .unwrap();
            assert_eq!(&policy, scope.policy());
            assert_eq!(policy["Statement"].as_array().unwrap().len(), 2);
            for bucket in [META_BUCKET, CONTENT_BUCKET] {
                assert!(scope.allows("s3:GetObject", bucket, "apps/app-1/file"));
                assert_eq!(
                    scope.allows("s3:PutObject", bucket, "apps/app-1/file"),
                    write
                );
                assert_eq!(
                    scope.allows("s3:DeleteObject", bucket, "apps/app-1/file"),
                    write
                );
                assert!(scope.lists(bucket, "apps/app-1/"));
                for outside in ["", "apps/", "apps/app-1", "apps/app-10/", "apps/app-2/"] {
                    assert!(!scope.lists(bucket, outside), "{name}: {bucket}/{outside}");
                    for action in ["s3:GetObject", "s3:PutObject", "s3:DeleteObject"] {
                        assert!(!scope.allows(action, bucket, outside));
                    }
                }
            }
            for bucket in ["logs", "other-bucket"] {
                assert!(!scope.lists(bucket, "apps/app-1/"));
                for action in ["s3:GetObject", "s3:PutObject", "s3:DeleteObject"] {
                    assert!(!scope.allows(action, bucket, "apps/app-1/file"));
                }
            }
            fixture[name] = policy;
        }
        // The live STS probe can consume these generated policies and substitute
        // only its fixture bucket names and app ID.
        println!("RUSTFS_APP_POLICY_FIXTURE={fixture}");
    }

    /// `KmsKeys::configured()` is a process-wide `OnceLock` over the
    /// environment, so the pinned path is exercised through `kms_statement`
    /// with explicit keys instead of mutating `std::env` under a parallel
    /// test runner. Leaked here so the borrow can be `'static`.
    fn test_kms_keys() -> &'static KmsKeys {
        Box::leak(Box::new(KmsKeys {
            meta: Some(
                "arn:aws:kms:us-east-1:123456789012:key/11111111-1111-1111-1111-111111111111"
                    .to_string(),
            ),
            content: Some(
                "arn:aws:kms:us-east-1:123456789012:key/22222222-2222-2222-2222-222222222222"
                    .to_string(),
            ),
            logs: Some(
                "arn:aws:kms:us-east-1:123456789012:key/33333333-3333-3333-3333-333333333333"
                    .to_string(),
            ),
        }))
    }

    fn no_kms_keys() -> &'static KmsKeys {
        Box::leak(Box::new(KmsKeys::default()))
    }

    #[test]
    fn test_aws_session_kms_actions_follow_effective_s3_access() {
        for mode in [
            CredentialsAccess::ReadAppContent,
            CredentialsAccess::ReadAppFiles,
            CredentialsAccess::ReadAppDb,
            CredentialsAccess::ReadUser,
            CredentialsAccess::ReadLogs,
        ] {
            assert_eq!(
                kms_session_actions(&mode, false),
                &["kms:Decrypt"],
                "{mode} must not receive a data-key generation permission"
            );
        }

        for mode in [
            CredentialsAccess::EditApp,
            CredentialsAccess::EditAppContent,
            CredentialsAccess::EditAppFiles,
            CredentialsAccess::EditAppDb,
            CredentialsAccess::EditUser,
            CredentialsAccess::InvokeNone,
            CredentialsAccess::InvokeRead,
            CredentialsAccess::InvokeWrite,
            CredentialsAccess::ServerExecute,
        ] {
            assert_eq!(
                kms_session_actions(&mode, false),
                &["kms:Decrypt", "kms:GenerateDataKey"],
                "{mode} writes S3 objects and must be able to wrap a data key"
            );
        }

        assert_eq!(
            kms_session_actions(&CredentialsAccess::ReadApp, false),
            &["kms:Decrypt"],
            "standard-bucket ReadApp is a pure read"
        );
        assert_eq!(
            kms_session_actions(&CredentialsAccess::ReadApp, true),
            &["kms:Decrypt", "kms:GenerateDataKey"],
            "an SSE-KMS S3 Express ReadOnly session still requires both KMS actions"
        );
    }

    /// A shadow run never touches app or user content, but it does write
    /// scratch and append run logs — treating it as read-only would deny both
    /// on a CMK-encrypted bucket.
    #[test]
    fn test_aws_shadow_execute_can_wrap_data_keys() {
        assert_eq!(
            kms_session_actions(&CredentialsAccess::ShadowExecute, false),
            &["kms:Decrypt", "kms:GenerateDataKey"]
        );
    }

    /// Unpinned is the default: the assumed role's own policy is the boundary,
    /// and restating the key ARNs here would only spend policy budget.
    #[test]
    fn test_aws_unpinned_kms_statement_is_a_compact_role_ceiling() {
        let mode = CredentialsAccess::ReadUser;
        let statement = kms_statement(
            no_kms_keys(),
            &mode,
            kms_session_actions(&mode, false),
            "us-east-1",
            false,
        );

        assert_eq!(statement["Effect"], "Allow");
        assert_eq!(statement["Action"], json!(["kms:Decrypt"]));
        assert_eq!(statement["Resource"], "*");
        assert!(
            statement.get("Condition").is_none(),
            "an unpinned grant carries no condition: {statement}"
        );
    }

    /// With the ARNs configured the statement narrows to those keys and fences
    /// itself so a leaked session cannot call KMS except through S3.
    #[test]
    fn test_aws_pinned_kms_statement_names_keys_and_fences_via_service() {
        let mode = CredentialsAccess::ServerExecute;
        let statement = kms_statement(
            test_kms_keys(),
            &mode,
            kms_session_actions(&mode, false),
            "eu-west-1",
            true,
        );

        let resources = statement["Resource"].to_string();
        assert!(resources.contains("key/22222222"), "{resources}");
        assert!(resources.contains("key/33333333"), "{resources}");
        // The executor never opens the meta bucket, so its key stays unnamed.
        assert!(!resources.contains("key/11111111"), "{resources}");
        let via_service = statement["Condition"]["StringEquals"]["kms:ViaService"].to_string();
        assert!(
            via_service.contains("s3.eu-west-1.amazonaws.com"),
            "{via_service}"
        );
        assert!(
            via_service.contains("s3express.eu-west-1.amazonaws.com"),
            "{via_service}"
        );
    }

    /// The pinned resources must track the S3 statements: a mode that cannot
    /// read the meta bucket has no business holding its key.
    #[test]
    fn test_aws_pinned_kms_resources_follow_the_bucket_scope() {
        let keys = test_kms_keys();
        let meta_key = keys.meta.clone().expect("meta key");
        let logs_key = keys.logs.clone().expect("logs key");

        let content_key = keys.content.clone().expect("content key");

        let content_only = scoped_kms_resources(keys, &CredentialsAccess::EditAppContent)
            .expect("the content bucket is pinned");
        assert!(!content_only.contains(&meta_key.as_str()));
        assert!(!content_only.contains(&logs_key.as_str()));

        // `ReadLogs` reads the logs bucket and nothing else.
        let read_logs = scoped_kms_resources(keys, &CredentialsAccess::ReadLogs)
            .expect("the logs bucket is pinned");
        assert_eq!(read_logs, vec![logs_key.as_str()]);

        // The executor reads content and writes logs; boards arrive as presigned
        // artifacts, so the meta bucket and its key stay out of reach.
        let executor = scoped_kms_resources(keys, &CredentialsAccess::ServerExecute)
            .expect("the content and logs buckets are pinned");
        assert!(!executor.contains(&meta_key.as_str()));
        assert!(executor.contains(&content_key.as_str()));
        assert!(executor.contains(&logs_key.as_str()));
    }

    /// One key for all three buckets is the common setup; it must not appear
    /// three times in the resource list.
    #[test]
    fn test_aws_pinned_kms_resources_are_deduplicated() {
        let key = "arn:aws:kms:us-east-1:123456789012:key/11111111-1111-1111-1111-111111111111";
        let keys: &'static KmsKeys = Box::leak(Box::new(KmsKeys {
            meta: Some(key.to_string()),
            content: Some(key.to_string()),
            logs: Some(key.to_string()),
        }));

        assert_eq!(
            scoped_kms_resources(keys, &CredentialsAccess::ServerExecute),
            Some(vec![key])
        );
    }

    /// The KMS statement rides on top of the largest S3 policies; both the
    /// compact and the pinned form must fit the STS cap with realistic ids.
    #[test]
    fn test_aws_kms_statement_fits_the_policy_budget() {
        let creds = test_aws_runtime_credentials();
        let app = "apps/v8f5p73w00itor03zlrai22w";
        let user = "users/auth0|64c9f0aa11bb22cc33dd44ee/apps/v8f5p73w00itor03zlrai22w";
        let runs = "runs/v8f5p73w00itor03zlrai22w";
        let tmp_user = "tmp/user/auth0|64c9f0aa11bb22cc33dd44ee/apps/v8f5p73w00itor03zlrai22w";
        let tmp_global = "tmp/global/apps/v8f5p73w00itor03zlrai22w";

        for express in [true, false] {
            for keys in [no_kms_keys(), test_kms_keys()] {
                for mode in [
                    CredentialsAccess::ServerExecute,
                    CredentialsAccess::ShadowExecute,
                ] {
                    let build = if matches!(mode, CredentialsAccess::ServerExecute) {
                        server_execute_policy
                    } else {
                        shadow_execute_policy
                    };
                    let mut policy = build(&creds, app, user, runs, tmp_user, tmp_global);
                    policy["Statement"]
                        .as_array_mut()
                        .expect("statements")
                        .push(kms_statement(
                            keys,
                            &mode,
                            kms_session_actions(&mode, express),
                            "eu-central-1",
                            express,
                        ));

                    let json = to_string(&policy).expect("policy should serialize");
                    assert!(
                        json.len() <= STS_POLICY_MAX_CHARS,
                        "{mode} policy with KMS grants grew to {} chars",
                        json.len()
                    );
                }
            }
        }
    }

    /// Run logs are written to the logs bucket by `ServerExecute`; `ReadLogs`
    /// pointed at the content bucket and read a prefix nothing writes.
    #[test]
    fn test_aws_read_logs_uses_only_the_logs_bucket() {
        let policy = to_string(&read_logs_policy(
            &test_aws_runtime_credentials(),
            "runs/app-1",
        ))
        .expect("policy should serialize");

        assert!(policy.contains("arn:aws:s3:::logs"));
        assert!(policy.contains("arn:aws:s3:::logs/runs/app-1/*"));
        assert!(
            !policy.contains("content-data"),
            "ReadLogs must not target the content bucket: {policy}"
        );
    }

    #[test]
    fn test_aws_runtime_credentials_serialization() {
        let creds = AwsRuntimeCredentials {
            access_key_id: Some("AKIATEST".to_string()),
            secret_access_key: Some("secret".to_string()),
            session_token: Some("token".to_string()),
            meta_bucket: "meta".to_string(),
            content_bucket: "content".to_string(),
            logs_bucket: "logs".to_string(),
            region: "us-east-1".to_string(),
            expiration: None,
            content_path_prefix: None,
            user_content_path_prefix: None,
        };

        let json = to_string(&creds).expect("Failed to serialize");
        let deserialized: AwsRuntimeCredentials = from_str(&json).expect("Failed to deserialize");

        assert_eq!(creds.access_key_id, deserialized.access_key_id);
        assert_eq!(creds.region, deserialized.region);
    }

    #[test]
    fn test_credentials_access_display() {
        use crate::credentials::CredentialsAccess;

        assert_eq!(format!("{}", CredentialsAccess::EditApp), "edit_app");
        assert_eq!(format!("{}", CredentialsAccess::ReadApp), "read_app");
        assert_eq!(format!("{}", CredentialsAccess::InvokeNone), "invoke_none");
        assert_eq!(format!("{}", CredentialsAccess::InvokeRead), "invoke_read");
        assert_eq!(
            format!("{}", CredentialsAccess::InvokeWrite),
            "invoke_write"
        );
        assert_eq!(
            format!("{}", CredentialsAccess::ServerExecute),
            "server_execute"
        );
        assert_eq!(format!("{}", CredentialsAccess::ReadLogs), "read_logs");
    }
}
