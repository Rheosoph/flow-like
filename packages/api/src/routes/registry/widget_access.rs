//! Path-carried access to the widget files of one package version.
//!
//! A widget iframe sends no credentials, so a version the anonymous rules do
//! not open (a private package, a version only its maintainers see, or any
//! package while `unauthorized_read` is off) never loads in one. The host
//! asks for an access token with its own credentials and puts it into the
//! sandbox URL as a `~{token}` segment right after the version, so the
//! wrapper, the document and every relative asset URL carry it.
//!
//! The token binds one package version and its bundle hash and never names the
//! viewer: widget code can read its own URL, and the token only reaches files
//! of the bundle that code already runs from. A token minted through a
//! project's licence also names the project, and every request re-checks that
//! the project still licenses the version.
//!
//! A browser caches by URL, and the token is part of the URL of every file
//! the frame loads. So the token is the same string for everyone who is let
//! into one bundle (through one project, when through a project) during one
//! [`ACCESS_WINDOW_SECONDS`] window: it is signed over claims that depend on
//! the window alone. A token that changed with every request for one would
//! make each page load download the widget again.

use super::widget_asset::authorize_widget_version;
use super::widget_policy::{invalid_app_id, parse_widget_request};
use crate::backend_jwt::{self, BackendJwtError, TokenType, issuer};
use crate::error::ApiError;
use crate::middleware::jwt::AppUser;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use flow_like_wasm_schema::sha256_hex;
use flow_like_wasm_schema::widget_frame::{is_valid_package_id, is_web_grant_token};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Leads the sandbox path segment that carries an access token.
pub const WIDGET_ACCESS_SEGMENT_PREFIX: char = '~';

/// How long the token of one bundle stays the same string, and with it how
/// long a browser can reuse the files it cached under it. A token works for
/// this long plus the lifetime a host is told to reuse it for, so a longer
/// window also means a leaked sandbox URL reaches the bundle's files longer.
pub const ACCESS_WINDOW_SECONDS: i64 = 30 * 24 * 60 * 60;
/// How far the clocks of two API instances may differ around a window start.
const ACCESS_CLOCK_SKEW_SECONDS: i64 = 60;

/// Start of the window `now` lies in. Each binding starts its windows at its
/// own moment, so the tokens of all bundles never change at once.
fn access_window_start(now: i64, binding: &[&str]) -> i64 {
    let digest = sha256_hex(binding.join("\n").as_bytes());
    let offset = u64::from_str_radix(&digest[..15], 16).unwrap_or(0) as i64 % ACCESS_WINDOW_SECONDS;
    (now - offset).div_euclid(ACCESS_WINDOW_SECONDS) * ACCESS_WINDOW_SECONDS + offset
}

/// The claims every mint for this binding signs while `now` lies in one window.
fn access_claims(
    package_id: &str,
    version: &str,
    bundle_hash: &str,
    app_id: Option<&str>,
    now: i64,
) -> WidgetAccessClaims {
    let start = access_window_start(
        now,
        &[package_id, version, bundle_hash, app_id.unwrap_or_default()],
    );
    WidgetAccessClaims {
        package_id: package_id.to_string(),
        version: version.to_string(),
        bundle_hash: bundle_hash.to_string(),
        app_id: app_id.map(str::to_string),
        token_type: TokenType::WidgetAccess,
        iss: issuer().to_string(),
        aud: TokenType::WidgetAccess.audience().to_string(),
        iat: start,
        nbf: start - ACCESS_CLOCK_SKEW_SECONDS,
        exp: start + ACCESS_WINDOW_SECONDS + TokenType::WidgetAccess.default_ttl_seconds(),
        jti: start.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetAccessClaims {
    pub package_id: String,
    pub version: String,
    pub bundle_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,

    #[serde(rename = "typ")]
    pub token_type: TokenType,
    pub iss: String,
    pub aud: String,
    pub iat: i64,
    pub nbf: i64,
    pub exp: i64,
    pub jti: String,
}

impl WidgetAccessClaims {
    pub fn is_bound_to(&self, package_id: &str, version: &str) -> bool {
        self.package_id == package_id && self.version == version
    }
}

/// `app_id` names the project whose licence let the viewer in, when nothing
/// else did. The token works for at least the lifetime the host is told
/// (`TokenType::WidgetAccess`'s) and is the same for every call in one window.
pub fn sign_widget_access(
    package_id: &str,
    version: &str,
    bundle_hash: &str,
    app_id: Option<&str>,
) -> Result<String, BackendJwtError> {
    backend_jwt::sign(&access_claims(
        package_id,
        version,
        bundle_hash,
        app_id,
        chrono::Utc::now().timestamp(),
    ))
}

/// Verify an access token. Binding it to the request path and the version's
/// bundle hash is the caller's responsibility.
pub fn verify_widget_access(token: &str) -> Result<WidgetAccessClaims, BackendJwtError> {
    if !is_web_grant_token(token) {
        return Err(BackendJwtError::DecodingError(
            "Widget access token is not a compact JWT".to_string(),
        ));
    }
    let claims: WidgetAccessClaims =
        backend_jwt::verify_with_leeway(token, TokenType::WidgetAccess, 0)?;
    if claims.token_type != TokenType::WidgetAccess {
        return Err(BackendJwtError::TokenTypeMismatch {
            expected: TokenType::WidgetAccess,
            got: claims.token_type,
        });
    }
    Ok(claims)
}

/// Splits `~{token}/{rest}` into the token and the sandbox path behind it.
/// `None` when the first segment is not a token, so a bundle file whose path
/// starts with `~` is still served as a file.
pub fn split_access_segment(path: &str) -> Option<(&str, &str)> {
    let (token, rest) = path
        .strip_prefix(WIDGET_ACCESS_SEGMENT_PREFIX)?
        .split_once('/')?;
    (is_web_grant_token(token) && !rest.is_empty()).then_some((token, rest))
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WidgetAccessRequest {
    pub version: String,
    /// Project the widget runs in. Members of a project that uses this
    /// version get access without access to the package itself.
    #[serde(default)]
    pub app_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WidgetAccessResponse {
    /// The `~{access}` sandbox path segment, or null when the widget files
    /// load without one.
    pub access: Option<String>,
    /// Seconds until the access token stops working.
    pub expires_in: i64,
}

/// POST /registry/package/{package_id}/widget-access
#[utoipa::path(
    post,
    path = "/registry/package/{package_id}/widget-access",
    tag = "registry",
    description = "Get access for loading a package widget in a frame, which sends no sign-in. When the widget's files are not public, load them with '~' and the returned access value as the path segment right after the version; when access is null, load them as they are. Members of a project that uses this version get access through the project.",
    params(("package_id" = String, Path, description = "Package ID")),
    request_body = WidgetAccessRequest,
    responses(
        (status = 200, description = "Access for the widget files, or null when they need none", body = WidgetAccessResponse),
        (status = 400, description = "Malformed request: INVALID_APP_ID or INVALID_WIDGET_REQUEST"),
        (status = 403, description = "No access to this package"),
        (status = 404, description = "Package or version not found, or the version ships no widgets"),
        (status = 503, description = "Widget access or the WASM registry is not configured on this server")
    ),
    security(("bearer_auth" = []))
)]
pub async fn mint_widget_access(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(package_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    if !is_valid_package_id(&package_id) {
        return Err(ApiError::not_found(format!(
            "Package '{}' not found",
            package_id
        )));
    }
    let request: WidgetAccessRequest = match parse_widget_request(&body) {
        Ok(request) => request,
        Err(error) => return Ok(error.into_response()),
    };
    if let Some(error) = invalid_app_id(request.app_id.as_deref()) {
        return Ok(error.into_response());
    }

    let authorized = authorize_widget_version(
        &state,
        &user,
        &package_id,
        &request.version,
        request.app_id.as_deref(),
    )
    .await?;
    let anonymous = authorize_widget_version(
        &state,
        &AppUser::Unauthorized,
        &package_id,
        &request.version,
        None,
    )
    .await
    .is_ok();
    let access = if anonymous {
        None
    } else {
        let token = sign_widget_access(
            &package_id,
            &request.version,
            &authorized.bundle_hash,
            authorized.through_project.as_deref(),
        )
        .map_err(|error| {
            tracing::warn!(
                package_id = %package_id,
                version = %request.version,
                %error,
                "Widget access token could not be signed"
            );
            ApiError::service_unavailable("Widget access is not configured on this server")
        })?;
        Some(token)
    };

    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(WidgetAccessResponse {
            access,
            expires_in: TokenType::WidgetAccess.default_ttl_seconds(),
        }),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "4f1c0a3b2d5e6f708192a3b4c5d6e7f80112233445566778899aabbccddeeff0";

    #[test]
    fn widget_access_round_trips_and_binds_one_version() {
        backend_jwt::init_for_tests();
        let token = sign_widget_access("com.example.maps", "1.2.0", HASH, None).unwrap();
        assert!(is_web_grant_token(&token));

        let claims = verify_widget_access(&token).unwrap();
        assert_eq!(claims.bundle_hash, HASH);
        assert_eq!(claims.app_id, None);
        assert!(claims.is_bound_to("com.example.maps", "1.2.0"));
        assert!(!claims.is_bound_to("com.example.maps", "1.3.0"));
        assert!(!claims.is_bound_to("com.example.other", "1.2.0"));
        let now = chrono::Utc::now().timestamp();
        assert!(claims.iat <= now && now - claims.iat < ACCESS_WINDOW_SECONDS);
        assert!(
            claims.exp - now >= TokenType::WidgetAccess.default_ttl_seconds(),
            "a token works for at least the lifetime the host is told"
        );

        let through_project =
            sign_widget_access("com.example.maps", "1.2.0", HASH, Some("app_1")).unwrap();
        assert_eq!(
            verify_widget_access(&through_project)
                .unwrap()
                .app_id
                .as_deref(),
            Some("app_1")
        );
    }

    #[test]
    fn widget_access_is_one_token_per_binding_and_window() {
        backend_jwt::init_for_tests();
        let sign = |package: &str, app: Option<&str>, now: i64| {
            backend_jwt::sign(&access_claims(package, "1.2.0", HASH, app, now)).unwrap()
        };
        let now = 1_800_000_000;
        let start = access_claims("com.example.maps", "1.2.0", HASH, None, now).iat;
        let last = start + ACCESS_WINDOW_SECONDS - 1;

        // The sandbox URL holds the token, so a browser's cache hits only while
        // every mint in the window yields the same string, signature included.
        let token = sign("com.example.maps", None, now);
        for moment in [start, now, last] {
            assert_eq!(sign("com.example.maps", None, moment), token, "{moment}");
        }
        for moment in [start - 1, last + 1] {
            assert_ne!(sign("com.example.maps", None, moment), token, "{moment}");
        }
        assert_ne!(sign("com.example.maps", Some("app_1"), now), token);
        assert_ne!(sign("com.example.other", None, now), token);

        let ttl = TokenType::WidgetAccess.default_ttl_seconds();
        for moment in [start, last] {
            let claims = access_claims("com.example.maps", "1.2.0", HASH, None, moment);
            assert!(
                claims.nbf < moment,
                "usable on an instance whose clock is behind"
            );
            assert!(claims.exp - moment >= ttl);
            assert!(claims.exp - moment <= ACCESS_WINDOW_SECONDS + ttl);
        }
    }

    #[test]
    fn widget_access_windows_of_different_bundles_start_at_different_moments() {
        let now = 1_800_000_000;
        let starts: std::collections::BTreeSet<i64> = (0..32)
            .map(|index| {
                access_claims(&format!("com.example.p{index}"), "1.0.0", HASH, None, now).iat
            })
            .collect();
        assert!(starts.len() > 28, "{starts:?}");
        assert!(
            starts
                .iter()
                .all(|start| *start <= now && now - start < ACCESS_WINDOW_SECONDS)
        );
        assert!(access_window_start(-5, &["a"]) <= -5);
    }

    #[test]
    fn widget_grants_never_pass_as_access() {
        use super::super::widget_grant_jwt::{WidgetGrantParams, sign_widget_grant};

        backend_jwt::init_for_tests();
        let grant = sign_widget_grant(WidgetGrantParams {
            package_id: "com.example.maps".into(),
            version: "1.2.0".into(),
            bundle_hash: HASH.into(),
            widget_id: "live-map".into(),
            preview: false,
            policy_digest: format!("sha256:{HASH}"),
            runtime: None,
            ttl_seconds: None,
        })
        .unwrap()
        .token;
        assert!(verify_widget_access(&grant).is_err());
        assert!(verify_widget_access("not-a-token").is_err());
    }

    #[test]
    fn widget_access_segment_splits_off_the_sandbox_path() {
        let token = "eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiJ4In0.c2lnbmF0dXJl-_x";
        assert!(split_access_segment("frame/live-map/0").is_none());
        assert!(split_access_segment("widgets/live-map/index.0.html").is_none());

        let path = format!("~{token}/frame/live-map/0");
        assert_eq!(
            split_access_segment(&path),
            Some((token, "frame/live-map/0"))
        );

        for plain in [
            format!("~{token}"),
            format!("~{token}/"),
            "~partytown/partytown.js".to_string(),
            "~/frame/live-map/0".to_string(),
        ] {
            assert_eq!(
                split_access_segment(&plain),
                None,
                "{plain} carries no token"
            );
        }
    }
}
