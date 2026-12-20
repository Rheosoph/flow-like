//! Unified Backend JWT module for all API authentication needs
//!
//! This module provides a single keypair for all backend JWT operations:
//! - **Executor tokens**: For execution environments to call back to the API
//! - **User tokens**: For users to poll execution status
//! - **Realtime tokens**: For y-webrtc collaboration
//! - **ChannelResponder tokens**: For clients to push replies into a run's channel
//! - **WidgetGrant tokens**: For one approved widget policy at one pinned widget document path
//!
//! IMPORTANT: The keypair must be injected at deploy time via environment variables
//! to support horizontal scaling. All API instances must use the same keypair.
//!
//! Environment variables:
//! - `BACKEND_KEY`: Base64-encoded PEM private key (ES256/P-256)
//! - `BACKEND_PUB`: Base64-encoded PEM public key (ES256/P-256)
//! - `BACKEND_KID`: Key identifier (defaults to "backend-es256-v1")

use flow_like_types::base64::Engine;
use flow_like_types::base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use p256::{
    PublicKey as P256PublicKey, elliptic_curve::sec1::ToEncodedPoint, pkcs8::DecodePublicKey,
};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

// ============================================================================
// Environment Variables
// ============================================================================

/// Environment variable for the base64-encoded PEM private key
pub const BACKEND_KEY_ENV: &str = "BACKEND_KEY";
/// Environment variable for the base64-encoded PEM public key
pub const BACKEND_PUB_ENV: &str = "BACKEND_PUB";
/// Environment variable for the key identifier
pub const BACKEND_KID_ENV: &str = "BACKEND_KID";

const ISSUER: &str = "flow-like";
const DEFAULT_CLOCK_LEEWAY_SECONDS: u64 = 60;

// ============================================================================
// Token Types & Audiences
// ============================================================================

/// Token type - determines what the token can be used for
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TokenType {
    /// Token for executors to call back to API (progress, events)
    Executor,
    /// Token for compilation workers to call back to API (status)
    Compiler,
    /// Token for users to poll execution status
    User,
    /// Token for realtime collaboration (y-webrtc)
    Realtime,
    /// App channel access, presented alongside the viewer's session.
    AppChannel,
    /// Token for clients to push replies / inbound messages into one run's channel
    ChannelResponder,
    /// Token for one app to call another app it is connected to.
    /// Carries both the origin and target app id; only valid for the target.
    AppConnection,
    /// Capability carried as Page-action request data. It authorizes one exact
    /// Page action target and must never be treated as an authenticated actor.
    PageAction,
    /// Capability carried in a widget sandbox URL. It widens one widget
    /// document to one approved policy and never authorizes access.
    WidgetGrant,
    /// Capability carried in a widget sandbox URL that lets an iframe, which
    /// sends no credentials, load the files of one package version the viewer
    /// was authorized for when it was minted.
    WidgetAccess,
    /// One redemption of a controller-approved device onboarding package.
    DeviceEnrollment,
    /// Device control-plane access bound to a registered device auth key.
    DeviceSession,
    DeviceSignaling,
    InstanceProject,
    /// One workload's sender-bound hosted resource authority.
    InstanceResource,
    /// A bot turn calling the API as the bot. Carries `bot_id`, `turn_id` and an optional
    /// `conv_id`, never an owner or a permission.
    Bot,
}

impl TokenType {
    /// Get the audience string for this token type
    pub fn audience(&self) -> &'static str {
        match self {
            TokenType::Executor => "flow-like-executor",
            TokenType::Compiler => "flow-like-compiler",
            TokenType::User => "flow-like-user",
            TokenType::Realtime => "y-webrtc",
            TokenType::AppChannel => "flow-like-app-channel",
            TokenType::ChannelResponder => "flow-like-channel-responder",
            TokenType::AppConnection => "flow-like-app-connection",
            TokenType::PageAction => "flow-like-page-action",
            TokenType::WidgetGrant => "flow-like-widget-grant",
            TokenType::WidgetAccess => "flow-like-widget-access",
            TokenType::DeviceEnrollment => "flow-like-device-enrollment",
            TokenType::DeviceSession => "flow-like-device-control",
            TokenType::DeviceSignaling => "flow-like-device-signaling",
            TokenType::InstanceProject => "flow-like-project-resources",
            TokenType::InstanceResource => "flow-like-model-proxy",
            TokenType::Bot => "flow-like-bot",
        }
    }

    /// Get the default TTL in seconds for this token type
    pub fn default_ttl_seconds(&self) -> i64 {
        match self {
            TokenType::Executor => 24 * 60 * 60, // 24 hours
            TokenType::Compiler => 24 * 60 * 60, // 24 hours
            TokenType::User => 60 * 60,          // 1 hour
            TokenType::Realtime => 3 * 60 * 60,  // 3 hours
            TokenType::AppChannel => 5 * 60,
            TokenType::ChannelResponder => 60 * 60, // 1 hour; callers pass the channel lifetime
            TokenType::AppConnection => 10 * 60,    // 10 minutes
            TokenType::PageAction => 24 * 60 * 60,  // 24 hours
            TokenType::WidgetGrant => 60 * 60,      // 1 hour
            TokenType::WidgetAccess => 12 * 60 * 60, // 12 hours
            TokenType::DeviceEnrollment => 24 * 60 * 60,
            TokenType::DeviceSession => 10 * 60,
            TokenType::DeviceSignaling | TokenType::InstanceProject => 5 * 60,
            TokenType::InstanceResource => 5 * 60,
            TokenType::Bot => 15 * 60,
        }
    }
}

// ============================================================================
// Static Key Storage (initialized via init() from State::new)
// ============================================================================

static PRIVATE_KEY_PEM: OnceLock<Vec<u8>> = OnceLock::new();
static PUBLIC_KEY_PEM: OnceLock<Vec<u8>> = OnceLock::new();
static KID: OnceLock<String> = OnceLock::new();

/// Initialize the backend JWT keys from pre-resolved secret values.
/// Must be called once during State construction. Subsequent calls are no-ops.
pub fn init(private_key_b64: Option<&str>, public_key_b64: Option<&str>, kid: Option<String>) {
    if let Some(b64) = private_key_b64
        && let Ok(pem) = STANDARD.decode(b64)
    {
        let _ = PRIVATE_KEY_PEM.set(pem);
    }
    if let Some(b64) = public_key_b64
        && let Ok(pem) = STANDARD.decode(b64)
    {
        let _ = PUBLIC_KEY_PEM.set(pem);
    }
    let _ = KID.set(kid.unwrap_or_else(|| "backend-es256-v1".to_string()));
}

fn get_kid() -> &'static str {
    KID.get().map(|s| s.as_str()).unwrap_or("backend-es256-v1")
}

// ============================================================================
// Error Type
// ============================================================================

/// Error type for backend JWT operations
#[derive(Debug)]
pub enum BackendJwtError {
    MissingPrivateKey,
    MissingPublicKey,
    EncodingError(String),
    DecodingError(String),
    InvalidPublicKey(String),
    TokenTypeMismatch { expected: TokenType, got: TokenType },
}

impl std::fmt::Display for BackendJwtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackendJwtError::MissingPrivateKey => write!(
                f,
                "Backend signing key not configured (missing {} env var)",
                BACKEND_KEY_ENV
            ),
            BackendJwtError::MissingPublicKey => write!(
                f,
                "Backend public key not configured (missing {} env var)",
                BACKEND_PUB_ENV
            ),
            BackendJwtError::EncodingError(msg) => write!(f, "Failed to encode JWT: {}", msg),
            BackendJwtError::DecodingError(msg) => write!(f, "Failed to decode JWT: {}", msg),
            BackendJwtError::InvalidPublicKey(msg) => write!(f, "Invalid public key: {}", msg),
            BackendJwtError::TokenTypeMismatch { expected, got } => {
                write!(
                    f,
                    "Token type mismatch: expected {:?}, got {:?}",
                    expected, got
                )
            }
        }
    }
}

impl std::error::Error for BackendJwtError {}

// ============================================================================
// Configuration Check
// ============================================================================

/// Check if backend JWT signing is available
pub fn is_configured() -> bool {
    PRIVATE_KEY_PEM.get().is_some() && PUBLIC_KEY_PEM.get().is_some()
}

// ============================================================================
// Signing
// ============================================================================

/// Sign a JWT with custom claims
///
/// The claims must include a `typ` field with `TokenType` and standard JWT fields.
pub fn sign<T: Serialize>(claims: &T) -> Result<String, BackendJwtError> {
    sign_typed(claims, "JWT")
}

/// Sign a profile whose JOSE type is checked separately from the payload's `typ`.
pub fn sign_typed<T: Serialize>(claims: &T, jose_type: &str) -> Result<String, BackendJwtError> {
    let private_key = PRIVATE_KEY_PEM
        .get()
        .ok_or(BackendJwtError::MissingPrivateKey)?;

    let mut header = Header::new(Algorithm::ES256);
    header.typ = Some(jose_type.to_string());
    header.kid = Some(get_kid().to_string());

    let encoding_key = EncodingKey::from_ec_pem(private_key)
        .map_err(|e| BackendJwtError::EncodingError(e.to_string()))?;

    encode(&header, claims, &encoding_key)
        .map_err(|e| BackendJwtError::EncodingError(e.to_string()))
}

/// Strict profile verifier for registered devices. Existing token profiles retain
/// their own compatibility rules through [`verify`].
pub fn verify_typed<T: for<'de> Deserialize<'de>>(
    token: &str,
    expected_type: TokenType,
    jose_type: &str,
) -> Result<T, BackendJwtError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ProfileHeader {
        alg: Algorithm,
        typ: String,
        kid: String,
    }
    if token.len() > 16_384 {
        return Err(BackendJwtError::DecodingError(
            "Device JWT exceeds size limit".into(),
        ));
    }
    let encoded_header = token.split('.').next().unwrap_or_default();
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded_header)
        .map_err(|_| BackendJwtError::DecodingError("Invalid JWT profile header".into()))?;
    let header: ProfileHeader = serde_json::from_slice(&bytes)
        .map_err(|_| BackendJwtError::DecodingError("Invalid JWT profile header".into()))?;
    if header.alg != Algorithm::ES256 || header.typ != jose_type || header.kid != get_kid() {
        return Err(BackendJwtError::DecodingError(
            "Invalid JWT profile header".into(),
        ));
    }
    let mut validation = Validation::new(Algorithm::ES256);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[expected_type.audience()]);
    validation.set_required_spec_claims(&["iss", "sub", "aud", "exp", "nbf", "iat"]);
    validation.validate_nbf = true;
    validation.leeway = 0;
    decode_with(token, &validation)
}

// ============================================================================
// Verification
// ============================================================================

/// Verify and decode a JWT with expected token type
///
/// Validates issuer, audience (based on token type), and expiration.
pub fn verify<T: for<'de> Deserialize<'de>>(
    token: &str,
    expected_type: TokenType,
) -> Result<T, BackendJwtError> {
    let mut validation = Validation::new(Algorithm::ES256);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[expected_type.audience()]);
    validation.leeway = DEFAULT_CLOCK_LEEWAY_SECONDS;
    decode_with(token, &validation)
}

/// Cached tokens retain the same clock allowance as the signature verifier.
pub(crate) fn cached_token_is_current(exp: i64, now: i64) -> bool {
    exp >= now.saturating_sub(DEFAULT_CLOCK_LEEWAY_SECONDS as i64)
}

/// Verify like [`verify`], but with an explicit clock leeway applied to both
/// `exp` and `nbf`. A leeway of `0` rejects a token the second it expires.
pub fn verify_with_leeway<T: for<'de> Deserialize<'de>>(
    token: &str,
    expected_type: TokenType,
    leeway_seconds: u64,
) -> Result<T, BackendJwtError> {
    let mut validation = Validation::new(Algorithm::ES256);
    validation.set_issuer(&[ISSUER]);
    validation.set_audience(&[expected_type.audience()]);
    validation.leeway = leeway_seconds;
    validation.validate_nbf = true;
    decode_with(token, &validation)
}

fn decode_with<T: for<'de> Deserialize<'de>>(
    token: &str,
    validation: &Validation,
) -> Result<T, BackendJwtError> {
    let public_key = PUBLIC_KEY_PEM
        .get()
        .ok_or(BackendJwtError::MissingPublicKey)?;

    let decoding_key = DecodingKey::from_ec_pem(public_key)
        .map_err(|e| BackendJwtError::DecodingError(e.to_string()))?;

    let token_data = decode::<T>(token, &decoding_key, validation)
        .map_err(|e| BackendJwtError::DecodingError(e.to_string()))?;

    Ok(token_data.claims)
}

/// Verify a JWT without checking audience (for introspection)
pub fn verify_any<T: for<'de> Deserialize<'de>>(token: &str) -> Result<T, BackendJwtError> {
    let mut validation = Validation::new(Algorithm::ES256);
    validation.set_issuer(&[ISSUER]);
    validation.validate_aud = false;
    decode_with(token, &validation)
}

// ============================================================================
// JWKS (JSON Web Key Set)
// ============================================================================

/// JWK representation for JWKS endpoint
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Jwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
    pub alg: String,
    pub kid: String,
    #[serde(rename = "use")]
    pub r#use: String,
}

/// JWKS (JSON Web Key Set) for public key distribution
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Jwks {
    pub keys: Vec<Jwk>,
}

/// Get the JWKS containing the public key for JWT verification
pub fn get_jwks() -> Result<Jwks, BackendJwtError> {
    let public_key_pem = PUBLIC_KEY_PEM
        .get()
        .ok_or(BackendJwtError::MissingPublicKey)?;

    let pem = String::from_utf8_lossy(public_key_pem);
    let pubkey: P256PublicKey = P256PublicKey::from_public_key_pem(&pem)
        .map_err(|e| BackendJwtError::InvalidPublicKey(e.to_string()))?;

    let encoded = pubkey.to_encoded_point(false); // uncompressed
    let x = encoded
        .x()
        .ok_or_else(|| BackendJwtError::InvalidPublicKey("Missing X coord".to_string()))?;
    let y = encoded
        .y()
        .ok_or_else(|| BackendJwtError::InvalidPublicKey("Missing Y coord".to_string()))?;

    let jwk = Jwk {
        kty: "EC".to_string(),
        crv: "P-256".to_string(),
        x: URL_SAFE_NO_PAD.encode(x),
        y: URL_SAFE_NO_PAD.encode(y),
        alg: "ES256".to_string(),
        kid: get_kid().to_string(),
        r#use: "sig".to_string(),
    };

    Ok(Jwks { keys: vec![jwk] })
}

// ============================================================================
// Helpers for building claims
// ============================================================================

/// Standard JWT time claims
pub struct TimeClaims {
    pub iat: i64,
    pub nbf: i64,
    pub exp: i64,
}

/// Generate standard time claims for a token
pub fn make_time_claims(token_type: TokenType, ttl_override: Option<i64>) -> TimeClaims {
    let iat = chrono::Utc::now().timestamp();
    let ttl = ttl_override.unwrap_or_else(|| token_type.default_ttl_seconds());
    TimeClaims {
        iat,
        nbf: iat - 30, // 30 second clock skew allowance
        exp: iat + ttl,
    }
}

/// Get the issuer string
pub fn issuer() -> &'static str {
    ISSUER
}

/// Install a throwaway P-256 keypair so signing tests exercise the real sign/verify path.
/// Serialized: the two halves live in separate `OnceLock`s, so concurrent test threads each
/// minting their own pair could otherwise install a private key from one and the public key
/// from another. A no-op once a keypair is present, so it composes with `BACKEND_KEY` runs.
#[cfg(test)]
pub(crate) fn init_for_tests() {
    use p256::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};

    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        if is_configured() {
            return;
        }
        let secret = loop {
            let bytes: [u8; 32] = rand::random();
            if let Ok(key) = p256::SecretKey::from_slice(&bytes) {
                break key;
            }
        };
        let private_pem = secret
            .to_pkcs8_pem(LineEnding::LF)
            .expect("test key encodes as PKCS#8 PEM");
        let public_pem = secret
            .public_key()
            .to_public_key_pem(LineEnding::LF)
            .expect("test key encodes as SPKI PEM");
        init(
            Some(&STANDARD.encode(private_pem.as_bytes())),
            Some(&STANDARD.encode(public_pem.as_bytes())),
            None,
        );
    });
}

/// The installed public key, for tests that verify with another component's verifier.
#[cfg(all(test, feature = "query-in-process"))]
pub(crate) fn public_key_pem_for_tests() -> Option<&'static [u8]> {
    PUBLIC_KEY_PEM.get().map(Vec::as_slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Serialize, Deserialize)]
    struct TestClaims {
        sub: String,
        #[serde(rename = "typ")]
        token_type: TokenType,
        iss: String,
        aud: String,
        iat: i64,
        nbf: i64,
        exp: i64,
    }

    #[test]
    fn cached_expiry_preserves_verifier_clock_leeway() {
        assert!(cached_token_is_current(1_000, 1_060));
        assert!(!cached_token_is_current(1_000, 1_061));

        init_for_tests();
        let now = chrono::Utc::now().timestamp();
        for (elapsed, expected) in [(30, true), (90, false)] {
            let claims = TestClaims {
                sub: "test-user".into(),
                token_type: TokenType::Executor,
                iss: ISSUER.into(),
                aud: TokenType::Executor.audience().into(),
                iat: now - 120,
                nbf: now - 120,
                exp: now - elapsed,
            };
            let token = sign(&claims).unwrap();
            assert_eq!(
                verify::<TestClaims>(&token, TokenType::Executor).is_ok(),
                expected
            );
            assert_eq!(cached_token_is_current(claims.exp, now), expected);
        }
    }

    #[test]
    fn test_jwt_roundtrip() {
        init_for_tests();

        let time = make_time_claims(TokenType::Executor, None);
        let claims = TestClaims {
            sub: "test-user".to_string(),
            token_type: TokenType::Executor,
            iss: ISSUER.to_string(),
            aud: TokenType::Executor.audience().to_string(),
            iat: time.iat,
            nbf: time.nbf,
            exp: time.exp,
        };

        let token = sign(&claims).expect("Failed to sign");
        let decoded: TestClaims = verify(&token, TokenType::Executor).expect("Failed to verify");

        assert_eq!(decoded.sub, claims.sub);
        assert_eq!(decoded.token_type, TokenType::Executor);
    }
}

/// Prepare the signed claims before moving a staged payload into object storage.
pub struct ClaimCheckSigner(serde_json::Value);

impl ClaimCheckSigner {
    pub fn new(payload: &[u8]) -> Result<Self, BackendJwtError> {
        let payload_json: serde_json::Value = serde_json::from_slice(payload)
            .map_err(|e| BackendJwtError::DecodingError(e.to_string()))?;
        let token = payload_json
            .get("executor_jwt")
            .or_else(|| payload_json.get("compiler_jwt"))
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                BackendJwtError::DecodingError("Staged payload has no worker JWT".to_string())
            })?;
        let original: serde_json::Value = verify_any(token)?;
        let mut claims = serde_json::json!({
            "iss": original["iss"], "aud": original["aud"], "typ": original["typ"],
            "exp": original["exp"], "purpose": "claim-check",
            "claim_check": {"remote_url_hash": "", "content_hash": blake3::hash(payload).to_hex().to_string()}
        });
        for field in ["iat", "nbf"] {
            if let Some(value) = original.get(field) {
                claims[field] = value.clone();
            }
        }
        Ok(Self(claims))
    }

    pub fn sign_url(self, remote_url: &str) -> Result<String, BackendJwtError> {
        let proof = self.sign(remote_url)?;
        Ok(flow_like_types::dispatch::signed_claim_check_url(
            remote_url, &proof,
        ))
    }

    pub fn sign(mut self, remote_url: &str) -> Result<String, BackendJwtError> {
        self.0["claim_check"]["remote_url_hash"] = blake3::hash(remote_url.as_bytes())
            .to_hex()
            .to_string()
            .into();
        sign(&self.0)
    }
}

#[cfg(test)]
mod claim_check_signer_tests {
    use super::*;

    #[test]
    fn signature_binds_destination_contents_and_original_expiry() {
        init_for_tests();
        let exp = chrono::Utc::now().timestamp() + 300;
        let original = sign(&serde_json::json!({
            "sub":"user", "typ":"executor", "iss":"flow-like",
            "aud":"flow-like-executor", "exp":exp
        }))
        .unwrap();
        let body =
            serde_json::to_vec(&serde_json::json!({"executor_jwt":original,"input":"value"}))
                .unwrap();
        let remote_url = "https://storage.example/bucket/object?signature=one";
        let token = ClaimCheckSigner::new(&body)
            .unwrap()
            .sign(remote_url)
            .unwrap();
        let claims: serde_json::Value = verify(&token, TokenType::Executor).unwrap();
        assert_eq!(claims["exp"], exp);
        assert_eq!(claims["purpose"], "claim-check");
        assert!(claims.get("sub").is_none());
        let binding: flow_like_types::dispatch::ClaimCheckBinding =
            serde_json::from_value(claims["claim_check"].clone()).unwrap();
        assert!(binding.matches_url(remote_url));
        assert!(binding.matches_body(&body));
        assert!(!binding.matches_url("http://169.254.169.254/metadata"));
        assert!(!binding.matches_body(b"replaced"));
        assert!(ClaimCheckSigner::new(br#"{"executor_jwt":"unsigned"}"#).is_err());
    }
    #[test]
    fn large_worker_claims_do_not_inflate_the_queue_proof() {
        init_for_tests();
        let original = sign(&serde_json::json!({
            "sub":"user", "typ":"executor", "iss":"flow-like",
            "aud":"flow-like-executor", "exp":chrono::Utc::now().timestamp()+300,
            "large_existing_claim":"x".repeat(32*1024)
        }))
        .unwrap();
        let body = serde_json::to_vec(&serde_json::json!({"executor_jwt":original})).unwrap();
        let proof = ClaimCheckSigner::new(&body)
            .unwrap()
            .sign("https://store.example/job")
            .unwrap();
        assert!(proof.len() < 1024);
    }
}
