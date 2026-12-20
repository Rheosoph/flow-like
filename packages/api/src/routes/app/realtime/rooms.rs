//! A room grant authorizes signaling for one browser certificate. Only the trusted host
//! receives the grant and the optional relay credentials.
use crate::{
    backend_jwt::{self, TokenType},
    error::ApiError,
    realtime_ice::RealtimeIceServer,
    state::AppState,
};
use axum::{Json, http::header, response::IntoResponse};
use flow_like_types::{anyhow, create_id};
use serde::Serialize;

const LIFETIME_SECONDS: u32 = 300;

#[derive(Serialize)]
struct RoomClaims<'a> {
    typ: &'static str,
    aud: &'static str,
    scope: &'static str,
    iss: &'static str,
    sub: &'a str,
    app_room: &'a str,
    fingerprint: &'a str,
    peer_id: String,
    jti: String,
    iat: i64,
    nbf: i64,
    exp: i64,
}

#[derive(Serialize)]
struct RoomAccess {
    jwt: String,
    topic: String,
    peer_id: String,
    expires_at: i64,
    signaling_servers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ice_servers: Option<Vec<RealtimeIceServer>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ice_expires_at: Option<i64>,
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn claims<'a>(
    master: &[u8; 32],
    sub: &'a str,
    room: &'a str,
    fingerprint: &'a str,
) -> Result<RoomClaims<'a>, ApiError> {
    if !lower_hex(room, 32) || !lower_hex(fingerprint, 64) {
        return Err(ApiError::bad_request(
            "Invalid room or SHA-256 certificate fingerprint",
        ));
    }
    // Renewals keep their identity. A different account presenting the same fingerprint
    // receives a different ID.
    let peer_id = super::policy::digest(master, &["peer", room, fingerprint, sub]);
    let time =
        backend_jwt::make_time_claims(TokenType::Realtime, Some(i64::from(LIFETIME_SECONDS)));
    Ok(RoomClaims {
        typ: "app_room",
        aud: "flow-like-app-room",
        scope: "app.room",
        iss: backend_jwt::issuer(),
        sub,
        app_room: room,
        fingerprint,
        peer_id,
        jti: create_id(),
        iat: time.iat,
        nbf: time.nbf,
        exp: time.exp,
    })
}

/// The caller checks current membership and derives the room from the app and its audience.
pub(super) async fn join(
    state: &AppState,
    sub: &str,
    room: &str,
    fingerprint: &str,
) -> Result<impl IntoResponse, ApiError> {
    let claims = claims(&state.encryption_key, sub, room, fingerprint)?;
    let signaling_servers = state
        .platform_config
        .signaling
        .clone()
        .filter(|servers| !servers.is_empty())
        .ok_or_else(|| {
            ApiError::service_unavailable("This hub has no signaling servers configured")
        })?;
    let jwt = backend_jwt::sign_typed(&claims, "flow-like-app-room+jwt")
        .map_err(|e| ApiError::internal_error(anyhow!("Room signing failed: {e}")))?;
    let issued = state
        .realtime_ice
        .issue_bounded(
            &format!("app-room:{room}:{sub}"),
            &claims.jti,
            LIFETIME_SECONDS,
            claims.iat,
        )
        .await
        .map_err(|_| ApiError::bad_gateway("Room connection servers are unavailable"))?;
    let (ice_servers, ice_expires_at) = issued
        .map(|i| (Some(i.ice_servers), Some(i.expires_at)))
        .unwrap_or_default();
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(RoomAccess {
            jwt,
            topic: format!("app-room:{room}:v1"),
            peer_id: claims.peer_id,
            expires_at: claims.exp,
            signaling_servers,
            ice_servers,
            ice_expires_at,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_bound_to_account_room_and_certificate_across_renewals() {
        let master = &[4; 32];
        let room = &"1".repeat(32);
        let fp = &"a".repeat(64);
        let first = claims(master, "alice", room, fp).unwrap();
        let renewal = claims(master, "alice", room, fp).unwrap();
        assert_eq!(first.peer_id, renewal.peer_id);
        assert_ne!(first.jti, renewal.jti);
        assert_eq!(first.exp - first.iat, 300);
        assert!(lower_hex(&first.peer_id, 32));
        for id in [
            claims(master, "bob", room, fp).unwrap().peer_id,
            claims(master, "alice", &"2".repeat(32), fp)
                .unwrap()
                .peer_id,
            claims(master, "alice", room, &"b".repeat(64))
                .unwrap()
                .peer_id,
        ] {
            assert_ne!(first.peer_id, id);
        }
        let wire = serde_json::to_value(first).unwrap();
        assert_eq!(wire["typ"], "app_room");
        assert_eq!(wire["aud"], "flow-like-app-room");
        assert_eq!(wire["scope"], "app.room");
        assert_eq!(wire["app_room"], room.as_str());
        assert_eq!(wire["fingerprint"], fp.as_str());
        for field in ["board_id", "app_id", "conversation_id", "bot_screens"] {
            assert!(wire.get(field).is_none());
        }
    }

    #[test]
    fn rejects_noncanonical_or_missing_fingerprints() {
        for fp in [
            "".into(),
            "0".repeat(63),
            "A".repeat(64),
            "z".repeat(64),
            "0".repeat(65),
        ] {
            assert!(claims(&[4; 32], "alice", &"1".repeat(32), &fp).is_err());
        }
    }
}
