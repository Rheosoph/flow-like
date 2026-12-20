use crate::{
    bot_notify::display_name,
    entity::{
        bot, notification, push_notification_target,
        sea_orm_active_enums::{
            NotificationType, PushNotificationTargetPlatform, PushNotificationTargetProvider,
        },
    },
    notification_images::prepare_notification_icon,
    routes::{
        app::{
            connection::{app_meta_lookup, graph::presign_media},
            events::db::decrypt_token,
        },
        bots::avatar::current_avatar_url,
    },
    state::AppState,
};
use flow_like::hub::{PushNotificationProviderType, PushNotificationsConfig};
use flow_like_secrets::{ExposeSecret, SecretRef};
use flow_like_types::create_id;
use flow_like_types::tokio::sync::RwLock;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use reqwest::StatusCode;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, EntityTrait,
    QueryFilter, QueryOrder, sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Instant;

const NOTIFICATION_DEDUPE_WINDOW_SECONDS: i64 = 10;

#[cfg(feature = "azure")]
use base64::Engine;
#[cfg(feature = "azure")]
use hmac::{Hmac, Mac};
#[cfg(feature = "azure")]
use sha2::Sha256;

fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

struct CachedAccessToken {
    token: String,
    expires_at: Instant,
}

static GOOGLE_TOKEN_CACHE: OnceLock<RwLock<Option<CachedAccessToken>>> = OnceLock::new();

fn google_token_cache() -> &'static RwLock<Option<CachedAccessToken>> {
    GOOGLE_TOKEN_CACHE.get_or_init(|| RwLock::new(None))
}

#[derive(Clone, Debug)]
pub struct DispatchNotificationInput {
    pub notification_priority: flow_like_types::user_availability::NotificationPriority,
    pub bot_context: Option<flow_like_types::bot_notify::BotNotificationContext>,
    pub user_id: String,
    pub app_id: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    pub image: Option<String>,
    pub link: Option<String>,
    pub notification_type: NotificationType,
    pub source_run_id: Option<String>,
    pub source_node_id: Option<String>,
}

impl DispatchNotificationInput {
    /// Approval and review cards are addressed to the person, so they pass Focus like mentions.
    pub(crate) fn focus_priority(
        &self,
    ) -> flow_like_types::user_availability::NotificationPriority {
        use flow_like_types::user_availability::NotificationPriority;
        let addressed = self
            .bot_context
            .as_ref()
            .is_some_and(|context| context.review_only || context.approval_id.is_some());
        match self.notification_priority {
            NotificationPriority::Routine if addressed => NotificationPriority::Mention,
            priority => priority,
        }
    }
}

/// Provider acceptance does not confirm that a device displayed the notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushDispatchStatus {
    Disabled,
    Suppressed,
    NoTargets,
    Accepted,
    Partial,
    Failed,
    /// An existing record was reused without a new push attempt; its earlier outcome is unknown.
    Deduplicated,
}

impl PushDispatchStatus {
    pub fn is_success(self) -> bool {
        !matches!(self, Self::Partial | Self::Failed | Self::Deduplicated)
    }

    fn from_counts(accepted: usize, failed: usize) -> Self {
        match (accepted, failed) {
            (0, 0) => Self::NoTargets,
            (_, 0) => Self::Accepted,
            (0, _) => Self::Failed,
            _ => Self::Partial,
        }
    }
}

pub struct DispatchNotificationResult {
    pub id: String,
    pub push_status: PushDispatchStatus,
}

/// The app a workflow notification comes from. Apple devices show it as the sender,
/// so each app's notifications stack under its own name instead of Flow Like.
#[derive(Clone, Debug)]
struct PushSender {
    name: String,
    icon: Option<String>,
    thread_id: String,
}

const MAX_PUSH_SENDER_NAME_BYTES: usize = 128;

/// A bot's notifications come from the bot: its name and the picture of its current look.
async fn bot_sender(
    state: &AppState,
    input: &DispatchNotificationInput,
    bot_id: &str,
) -> PushSender {
    let found = bot::Entity::find_by_id(bot_id)
        .filter(bot::Column::DeletedAt.is_null())
        .one(&state.db)
        .await;
    let (name, icon) = match found {
        Ok(Some(bot)) => {
            let icon = match current_avatar_url(state, &bot).await {
                Ok(icon) => icon.filter(|url| is_push_image_url(url)),
                Err(error) => {
                    tracing::warn!(%error, %bot_id, "Could not sign the bot's avatar for a push notification");
                    None
                }
            };
            (display_name(&bot), icon)
        }
        Ok(None) => (input.title.clone(), None),
        Err(error) => {
            tracing::warn!(%error, %bot_id, "Could not load the bot for a push notification");
            (input.title.clone(), None)
        }
    };
    PushSender {
        name,
        icon,
        thread_id: flow_like_types::bot_notify::group_key(bot_id),
    }
}

/// Apple devices show every sender; Android shows only bots, whose pushes the app draws itself.
fn presents_sender(
    input: &DispatchNotificationInput,
    target: &push_notification_target::Model,
) -> bool {
    match target.platform {
        PushNotificationTargetPlatform::Ios => true,
        PushNotificationTargetPlatform::Android => input.bot_context.is_some(),
        PushNotificationTargetPlatform::Desktop => false,
    }
}

/// Deliveries to devices that show no sender skip the lookup.
async fn push_sender(
    state: &AppState,
    input: &DispatchNotificationInput,
    targets: &[push_notification_target::Model],
) -> Option<PushSender> {
    if !targets.iter().any(|target| presents_sender(input, target)) {
        return None;
    }
    if let Some(bot_id) = input
        .link
        .as_deref()
        .and_then(flow_like_types::bot_notify::bot_id_from_link)
    {
        return Some(bot_sender(state, input, bot_id).await);
    }
    let app_id = input
        .app_id
        .as_ref()
        .filter(|_| matches!(input.notification_type, NotificationType::Workflow))?;
    let mut metas = match app_meta_lookup(state, std::slice::from_ref(app_id)).await {
        Ok(metas) => metas,
        Err(error) => {
            tracing::warn!(%error, %app_id, "Could not load the app name for a push notification");
            return None;
        }
    };
    let mut meta = metas.remove(app_id)?;
    let name = meta.name.trim().to_string();
    if name.is_empty() {
        return None;
    }
    meta.banner = None;
    let icon = presign_media(state, &HashMap::from([(app_id.clone(), meta)]))
        .await
        .remove(app_id)
        .and_then(|(icon, _)| icon)
        .filter(|url| is_push_image_url(url));
    Some(PushSender {
        name,
        icon,
        thread_id: app_id.clone(),
    })
}

const DELIVERY_METADATA_KEY: &str = "_flow_like_push_delivery";
const TARGET_STALE_DAYS: i64 = 30;
const TARGET_UPDATE_ATTEMPTS: usize = 5;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct PushDeliveryRecord {
    pub status: PushDispatchStatus,
    pub attempted_at: chrono::DateTime<chrono::Utc>,
    pub error: Option<String>,
    notification_id: String,
}

pub(crate) fn push_delivery_record(
    metadata: Option<&serde_json::Value>,
) -> Option<PushDeliveryRecord> {
    serde_json::from_value(metadata?.get(DELIVERY_METADATA_KEY)?.clone()).ok()
}

pub(crate) fn push_target_is_stale(
    target: &push_notification_target::Model,
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    target.last_seen_at <= now - chrono::Duration::days(TARGET_STALE_DAYS)
}

/// The delivery record is server-owned. Client metadata updates cannot replace it.
pub(crate) fn registration_metadata(
    client: Option<serde_json::Value>,
    previous: Option<&serde_json::Value>,
) -> Option<serde_json::Value> {
    let mut metadata = match client {
        Some(serde_json::Value::Object(object)) => object,
        Some(value) => serde_json::Map::from_iter([("client".to_string(), value)]),
        None => serde_json::Map::new(),
    };
    for key in [
        DELIVERY_METADATA_KEY,
        crate::routes::bots::live_activities::METADATA_KEY,
    ] {
        metadata.remove(key);
        let scope_changed = key == crate::routes::bots::live_activities::METADATA_KEY
            && previous.and_then(|value| value.get("native_scope")) != metadata.get("native_scope");
        if !scope_changed && let Some(record) = previous.and_then(|value| value.get(key)) {
            metadata.insert(key.to_string(), record.clone());
        }
    }
    (!metadata.is_empty()).then_some(serde_json::Value::Object(metadata))
}

pub(crate) fn metadata_unchanged(metadata: &Option<serde_json::Value>) -> Condition {
    Condition::all().add(match metadata {
        Some(value) => push_notification_target::Column::Metadata.eq(value.clone()),
        None => push_notification_target::Column::Metadata.is_null(),
    })
}

pub(crate) async fn update_registration_metadata(
    db: &impl ConnectionTrait,
    target_id: &str,
    token_encrypted: &str,
    client: Option<serde_json::Value>,
) -> Result<(), sea_orm::DbErr> {
    for _ in 0..TARGET_UPDATE_ATTEMPTS {
        let Some(target) = push_notification_target::Entity::find_by_id(target_id)
            .filter(push_notification_target::Column::TokenEncrypted.eq(token_encrypted))
            .one(db)
            .await?
        else {
            return Ok(());
        };
        let metadata = registration_metadata(client.clone(), target.metadata.as_ref());
        let changed = push_notification_target::Entity::update_many()
            .col_expr(
                push_notification_target::Column::Metadata,
                Expr::value(metadata),
            )
            .filter(push_notification_target::Column::Id.eq(target_id))
            .filter(push_notification_target::Column::TokenEncrypted.eq(token_encrypted))
            .filter(metadata_unchanged(&target.metadata))
            .exec(db)
            .await?;
        if changed.rows_affected > 0 {
            return Ok(());
        }
    }
    Err(sea_orm::DbErr::Custom(
        "Push target metadata changed during registration; retry registration".to_string(),
    ))
}

#[derive(Clone, Debug, Default)]
pub struct ProviderTargetRegistration {
    pub endpoint_arn: Option<String>,
    pub installation_id: Option<String>,
}

/// The fields of a Google service-account key file this crate signs with.
#[derive(Debug, Deserialize)]
pub(crate) struct GoogleServiceAccount {
    pub(crate) client_email: String,
    pub(crate) private_key: String,
    #[serde(default)]
    #[cfg_attr(
        not(feature = "channel-gcp"),
        allow(dead_code, reason = "read by the GCP channel signer")
    )]
    pub(crate) private_key_id: Option<String>,
    #[serde(default)]
    pub(crate) token_uri: Option<String>,
}

impl GoogleServiceAccount {
    pub(crate) fn parse(service_account_json: &str) -> flow_like_types::Result<Self> {
        let account: Self = serde_json::from_str(service_account_json)
            .map_err(|e| flow_like_types::anyhow!("service account JSON is malformed: {e}"))?;
        if account.client_email.trim().is_empty() || account.private_key.trim().is_empty() {
            return Err(flow_like_types::anyhow!(
                "service account JSON is missing client_email or private_key"
            ));
        }
        Ok(account)
    }
}

const FIREBASE_MESSAGING_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

#[derive(Debug, Serialize)]
struct GoogleClaims<'a> {
    iss: &'a str,
    scope: &'a str,
    aud: &'a str,
    exp: usize,
    iat: usize,
}

#[derive(Debug, Deserialize)]
struct GoogleTokenResponse {
    access_token: String,
}

#[derive(Debug, Deserialize)]
struct FcmErrorResponse {
    error: Option<FcmErrorBody>,
}

#[derive(Debug, Deserialize)]
struct FcmErrorBody {
    #[allow(dead_code)]
    code: Option<u16>,
    #[allow(dead_code)]
    message: Option<String>,
    #[allow(dead_code)]
    status: Option<String>,
    details: Option<Vec<FcmErrorDetail>>,
}

#[derive(Debug, Deserialize)]
struct FcmErrorDetail {
    #[serde(rename = "errorCode")]
    error_code: Option<String>,
}

enum FcmOutcome {
    Success,
    InvalidateTarget(String),
    Transient(u16, String),
    Permanent(String),
}

pub async fn dispatch_notification(
    state: &AppState,
    input: DispatchNotificationInput,
) -> Result<String, sea_orm::DbErr> {
    Ok(dispatch_notification_with_status(state, input).await?.id)
}

pub async fn dispatch_notification_with_status(
    state: &AppState,
    mut input: DispatchNotificationInput,
) -> Result<DispatchNotificationResult, sea_orm::DbErr> {
    let prepared_icon = prepare_notification_icon(state, &input.user_id, input.icon.as_deref())
        .await
        .map_err(|error| sea_orm::DbErr::Custom(error.to_string()))?;
    input.icon = prepared_icon.stored_icon;
    if input.source_run_id.is_some() || input.source_node_id.is_some() {
        let cutoff = chrono::Utc::now().fixed_offset()
            - chrono::Duration::seconds(NOTIFICATION_DEDUPE_WINDOW_SECONDS);
        let mut existing = notification::Entity::find()
            .filter(notification::Column::UserId.eq(input.user_id.clone()))
            .filter(notification::Column::Title.eq(input.title.clone()))
            .filter(notification::Column::Type.eq(input.notification_type.clone()))
            .filter(notification::Column::CreatedAt.gte(cutoff));

        existing = match &input.app_id {
            Some(value) => existing.filter(notification::Column::AppId.eq(value.clone())),
            None => existing.filter(notification::Column::AppId.is_null()),
        };
        existing = match &input.description {
            Some(value) => existing.filter(notification::Column::Description.eq(value.clone())),
            None => existing.filter(notification::Column::Description.is_null()),
        };
        existing = match &input.icon {
            Some(value) => existing.filter(notification::Column::Icon.eq(value.clone())),
            None => existing.filter(notification::Column::Icon.is_null()),
        };
        existing = match &input.link {
            Some(value) => existing.filter(notification::Column::Link.eq(value.clone())),
            None => existing.filter(notification::Column::Link.is_null()),
        };
        existing = match &input.source_run_id {
            Some(value) => existing.filter(notification::Column::SourceRunId.eq(value.clone())),
            None => existing.filter(notification::Column::SourceRunId.is_null()),
        };
        existing = match &input.source_node_id {
            Some(value) => existing.filter(notification::Column::SourceNodeId.eq(value.clone())),
            None => existing.filter(notification::Column::SourceNodeId.is_null()),
        };

        if let Some(notification) = existing
            .order_by_desc(notification::Column::CreatedAt)
            .one(&state.db)
            .await?
        {
            tracing::info!(
                notification_id = %notification.id,
                user_id = %input.user_id,
                source_run_id = ?input.source_run_id,
                source_node_id = ?input.source_node_id,
                "Reusing recently-created matching notification"
            );
            input.icon = prepared_icon.push_icon;
            let push_status = push_to_user(state, &notification.id, &input, true)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, notification_id = %notification.id, "Failed to retry push notification");
                    PushDispatchStatus::Failed
                });
            return Ok(DispatchNotificationResult {
                id: notification.id,
                push_status,
            });
        }
    }

    let notification_id = create_id();
    let notification = notification::ActiveModel {
        id: Set(notification_id.clone()),
        user_id: Set(input.user_id.clone()),
        app_id: Set(input.app_id.clone()),
        title: Set(input.title.clone()),
        description: Set(input.description.clone()),
        icon: Set(input.icon.clone()),
        link: Set(input.link.clone()),
        r#type: Set(input.notification_type.clone()),
        read: Set(false),
        source_run_id: Set(input.source_run_id.clone()),
        source_node_id: Set(input.source_node_id.clone()),
        created_at: Set(chrono::Utc::now().fixed_offset()),
        read_at: Set(None),
    };

    notification.insert(&state.db).await?;
    state
        .channels
        .publish_realtime_invalidation(&input.user_id)
        .await;

    input.icon = prepared_icon.push_icon;
    let push_status = match push_to_user(state, &notification_id, &input, false).await {
        Ok(status) => status,
        Err(error) => {
            tracing::warn!(
                error = %error,
                notification_id = %notification_id,
                user_id = %input.user_id,
                "Failed to dispatch push notification"
            );
            PushDispatchStatus::Failed
        }
    };

    Ok(DispatchNotificationResult {
        id: notification_id,
        push_status,
    })
}

/// Persist a stable notification identity for a durable delivery job. Push retries
/// carry that same id so receiving clients can deduplicate repeated delivery.
pub async fn dispatch_notification_idempotent(
    state: &AppState,
    notification_id: &str,
    mut input: DispatchNotificationInput,
) -> Result<DispatchNotificationResult, sea_orm::DbErr> {
    let prepared_icon = prepare_notification_icon(state, &input.user_id, input.icon.as_deref())
        .await
        .map_err(|error| sea_orm::DbErr::Custom(error.to_string()))?;
    input.icon = prepared_icon.stored_icon;
    insert_notification_idempotent(&state.db, notification_id, &input).await?;
    input.icon = prepared_icon.push_icon;
    push_stored_notification(state, notification_id, &input).await
}

/// The row of [`dispatch_notification_idempotent`]: a repeat of `notification_id` writes nothing.
/// `db` may be the caller's transaction; push with [`push_stored_notification`] once it
/// committed. `input.icon` is stored as given, so an icon that needs
/// [`prepare_notification_icon`] must be prepared before the transaction.
pub(crate) async fn insert_notification_idempotent<C: ConnectionTrait>(
    db: &C,
    notification_id: &str,
    input: &DispatchNotificationInput,
) -> Result<(), sea_orm::DbErr> {
    notification::Entity::insert(notification::ActiveModel {
        id: Set(notification_id.to_owned()),
        user_id: Set(input.user_id.clone()),
        app_id: Set(input.app_id.clone()),
        title: Set(input.title.clone()),
        description: Set(input.description.clone()),
        icon: Set(input.icon.clone()),
        link: Set(input.link.clone()),
        r#type: Set(input.notification_type.clone()),
        read: Set(false),
        source_run_id: Set(input.source_run_id.clone()),
        source_node_id: Set(input.source_node_id.clone()),
        created_at: Set(chrono::Utc::now().fixed_offset()),
        read_at: Set(None),
    })
    .on_conflict(
        sea_orm::sea_query::OnConflict::column(notification::Column::Id)
            .do_nothing()
            .to_owned(),
    )
    .exec_without_returning(db)
    .await?;
    Ok(())
}

/// What [`dispatch_notification_idempotent`] does once its row is stored: wake the recipient's
/// clients and push under the same id, so a repeat is deduplicated on the device.
pub(crate) async fn push_stored_notification(
    state: &AppState,
    notification_id: &str,
    input: &DispatchNotificationInput,
) -> Result<DispatchNotificationResult, sea_orm::DbErr> {
    state
        .channels
        .publish_realtime_invalidation(&input.user_id)
        .await;
    let push_status = push_to_user(state, notification_id, input, false)
        .await
        .map_err(|error| sea_orm::DbErr::Custom(error.to_string()))?;
    Ok(DispatchNotificationResult {
        id: notification_id.to_owned(),
        push_status,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn prepare_provider_target_registration(
    state: &AppState,
    user_id: &str,
    device_id: &str,
    platform: PushNotificationTargetPlatform,
    provider: PushNotificationTargetProvider,
    token: &str,
    existing_endpoint_arn: Option<&str>,
    existing_installation_id: Option<&str>,
) -> flow_like_types::Result<ProviderTargetRegistration> {
    let config = &state.platform_config.push_notifications;

    match provider {
        PushNotificationTargetProvider::Fcm => Ok(ProviderTargetRegistration::default()),
        PushNotificationTargetProvider::AwsSns => {
            #[cfg(feature = "aws")]
            {
                let endpoint_arn = register_aws_sns_target(
                    state,
                    config,
                    user_id,
                    device_id,
                    &platform,
                    token,
                    existing_endpoint_arn,
                )
                .await?;

                Ok(ProviderTargetRegistration {
                    endpoint_arn: Some(endpoint_arn),
                    installation_id: None,
                })
            }
            #[cfg(not(feature = "aws"))]
            {
                let _ = (
                    state,
                    user_id,
                    device_id,
                    platform,
                    token,
                    existing_endpoint_arn,
                    existing_installation_id,
                );
                Err(flow_like_types::anyhow!(
                    "AWS SNS push registration requires the aws feature"
                ))
            }
        }
        PushNotificationTargetProvider::AzureNotificationHubs => {
            #[cfg(feature = "azure")]
            {
                let installation_id = register_azure_installation(
                    config,
                    user_id,
                    device_id,
                    &platform,
                    token,
                    existing_installation_id,
                )
                .await?;

                Ok(ProviderTargetRegistration {
                    endpoint_arn: None,
                    installation_id: Some(installation_id),
                })
            }
            #[cfg(not(feature = "azure"))]
            {
                let _ = (
                    state,
                    user_id,
                    device_id,
                    platform,
                    token,
                    existing_endpoint_arn,
                    existing_installation_id,
                );
                Err(flow_like_types::anyhow!(
                    "Azure Notification Hubs registration requires the azure feature"
                ))
            }
        }
    }
}

pub fn configured_provider(
    config: &PushNotificationsConfig,
) -> Option<PushNotificationTargetProvider> {
    match config.provider.as_ref()? {
        PushNotificationProviderType::Fcm => Some(PushNotificationTargetProvider::Fcm),
        PushNotificationProviderType::AwsSns => Some(PushNotificationTargetProvider::AwsSns),
        PushNotificationProviderType::AzureNotificationHubs => {
            Some(PushNotificationTargetProvider::AzureNotificationHubs)
        }
    }
}

async fn push_to_user(
    state: &AppState,
    notification_id: &str,
    input: &DispatchNotificationInput,
    retry_failed_only: bool,
) -> flow_like_types::Result<PushDispatchStatus> {
    let availability = crate::routes::user::availability::load(&state.db, &input.user_id).await?;
    if !availability.allows_notification(
        input.focus_priority(),
        chrono::Utc::now().timestamp_millis(),
    ) {
        return Ok(PushDispatchStatus::Suppressed);
    }
    let config = &state.platform_config.push_notifications;
    if !config.enabled {
        return Ok(PushDispatchStatus::Disabled);
    }

    let Some(provider) = configured_provider(config) else {
        return Err(flow_like_types::anyhow!(
            "Push notifications are enabled without a provider"
        ));
    };

    let stale_cutoff =
        chrono::Utc::now().fixed_offset() - chrono::Duration::days(TARGET_STALE_DAYS);

    let targets = push_notification_target::Entity::find()
        .filter(push_notification_target::Column::UserId.eq(input.user_id.clone()))
        .filter(push_notification_target::Column::Provider.eq(provider.clone()))
        .filter(push_notification_target::Column::PushEnabled.eq(true))
        .filter(push_notification_target::Column::InvalidatedAt.is_null())
        .filter(push_notification_target::Column::LastSeenAt.gt(stale_cutoff))
        .order_by_desc(push_notification_target::Column::LastSeenAt)
        .all(&state.db)
        .await?;

    let sender = push_sender(state, input, &targets).await;

    let mut accepted = 0;
    let mut failed = 0;
    for target in targets {
        if !is_target_allowed(config, &target.platform) {
            continue;
        }
        if retry_failed_only && !should_retry_delivery(&target, notification_id) {
            continue;
        }

        let attempted_at = chrono::Utc::now();

        let Some(token) = decrypt_token(&target.token_encrypted, &state.encryption_key) else {
            failed += 1;
            tracing::warn!(target_id = %target.id, "Failed to decrypt push token");
            record_delivery_result_logged(
                &state.db, &target, notification_id, attempted_at,
                Some("The server could not read this device's push token. Reactivate push notifications on this device."), false,
            ).await;
            continue;
        };

        let result = match provider {
            PushNotificationTargetProvider::Fcm => {
                send_via_fcm(
                    state,
                    config,
                    &target,
                    &token,
                    notification_id,
                    input,
                    sender.as_ref(),
                )
                .await
            }
            PushNotificationTargetProvider::AwsSns => {
                #[cfg(feature = "aws")]
                {
                    send_via_aws_sns(state, &target, notification_id, input, sender.as_ref()).await
                }
                #[cfg(not(feature = "aws"))]
                {
                    Err(flow_like_types::anyhow!(
                        "AWS SNS push delivery requires the aws feature"
                    ))
                }
            }
            PushNotificationTargetProvider::AzureNotificationHubs => {
                #[cfg(feature = "azure")]
                {
                    send_via_azure_notification_hubs(
                        config,
                        &target,
                        notification_id,
                        input,
                        sender.as_ref(),
                    )
                    .await
                }
                #[cfg(not(feature = "azure"))]
                {
                    Err(flow_like_types::anyhow!(
                        "Azure Notification Hubs delivery requires the azure feature"
                    ))
                }
            }
        };

        if let Err(error) = result {
            failed += 1;
            let message = error.to_string();
            record_delivery_result_logged(
                &state.db,
                &target,
                notification_id,
                attempted_at,
                Some(delivery_error_message(&message)),
                should_invalidate_target(&message),
            )
            .await;

            tracing::warn!(
                error = %message,
                target_id = %target.id,
                provider = ?provider,
                failure_count = target.failure_count,
                "Push target send failed"
            );
        } else {
            accepted += 1;
            record_delivery_result_logged(
                &state.db,
                &target,
                notification_id,
                attempted_at,
                None,
                false,
            )
            .await;
        }
    }

    if retry_failed_only && accepted == 0 && failed == 0 {
        return Ok(PushDispatchStatus::Deduplicated);
    }
    Ok(PushDispatchStatus::from_counts(accepted, failed))
}

fn should_retry_delivery(target: &push_notification_target::Model, notification_id: &str) -> bool {
    push_delivery_record(target.metadata.as_ref()).is_some_and(|record| {
        record.notification_id == notification_id && record.status == PushDispatchStatus::Failed
    })
}

fn delivery_error_message(message: &str) -> &'static str {
    if message.contains("THIRD_PARTY_AUTH_ERROR") {
        "FCM THIRD_PARTY_AUTH_ERROR: Apple push credentials are missing or invalid. The hub administrator must check the APNs credentials in Firebase."
    } else if message.contains("SENDER_ID_MISMATCH") {
        "FCM SENDER_ID_MISMATCH: This device and the push server use different Firebase projects. The hub administrator must check the Firebase configuration."
    } else if message.contains("UNREGISTERED") {
        "FCM UNREGISTERED: This device's push token is no longer registered. Reactivate push notifications on this device."
    } else if message.contains("INVALID_ARGUMENT") {
        "FCM INVALID_ARGUMENT: Firebase rejected the push token or notification payload. The hub administrator must inspect the delivery logs."
    } else if message.contains("service account")
        || message.contains("OAuth")
        || message.contains("status 401")
        || message.contains("status 403")
    {
        "Push service authentication failed. The hub administrator must check the push credentials and permissions."
    } else {
        "The push provider did not accept this notification. Try again. If delivery keeps failing, ask the hub administrator to inspect the delivery logs."
    }
}

fn is_target_allowed(
    config: &PushNotificationsConfig,
    platform: &PushNotificationTargetPlatform,
) -> bool {
    match platform {
        PushNotificationTargetPlatform::Desktop => config.allow_desktop,
        PushNotificationTargetPlatform::Android | PushNotificationTargetPlatform::Ios => {
            config.allow_mobile
        }
    }
}

const MAX_PUSH_PAYLOAD_BYTES: usize = 4096;
const MAX_PUSH_IMAGE_URL_BYTES: usize = 2048;

fn is_push_image_url(value: &str) -> bool {
    if value.len() > MAX_PUSH_IMAGE_URL_BYTES {
        return false;
    }
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") {
        return false;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_broadcast()
                && !ip.is_multicast()
                && !ip.is_documentation()
                && ip.octets()[0] != 0
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_unique_local()
                && !ip.is_unicast_link_local()
                && !ip.is_multicast()
                && ip.to_ipv4_mapped().is_none()
        }
        Err(_) => host.contains('.'),
    }
}

fn notification_image_url(input: &DispatchNotificationInput) -> Option<&str> {
    input
        .image
        .as_deref()
        .filter(|url| is_push_image_url(url))
        .or_else(|| input.icon.as_deref().filter(|url| is_push_image_url(url)))
}

fn push_text(value: &str, max_bytes: usize) -> &str {
    let mut end = value.len().min(max_bytes);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn remove_payload_keys(value: &mut serde_json::Value, keys: &[&str]) {
    if let Some(object) = value.as_object_mut() {
        object.retain(|key, _| !keys.contains(&key.as_str()));
        for child in object.values_mut() {
            remove_payload_keys(child, keys);
        }
    }
}

fn has_payload_key(value: &serde_json::Value, key: &str) -> bool {
    value.as_object().is_some_and(|object| {
        object.contains_key(key) || object.values().any(|child| has_payload_key(child, key))
    })
}

fn shorten_payload_preview(value: &mut serde_json::Value, title_bytes: usize, body_bytes: usize) {
    if let Some(object) = value.as_object_mut() {
        for (key, child) in object.iter_mut() {
            if let Some(text) = child.as_str() {
                let limit = match key.as_str() {
                    "title" => Some(title_bytes),
                    "body" => Some(body_bytes),
                    _ => None,
                };
                if let Some(limit) = limit {
                    *child = serde_json::json!(push_text(text, limit));
                }
            } else {
                shorten_payload_preview(child, title_bytes, body_bytes);
            }
        }
    }
}

/// Preserve routing when media and text previews compete for the payload budget.
fn fit_push_payload(mut payload: serde_json::Value) -> flow_like_types::Result<serde_json::Value> {
    if serde_json::to_vec(&payload)?.len() <= MAX_PUSH_PAYLOAD_BYTES {
        return Ok(payload);
    }
    let mut media = vec!["icon", "image", "fcm_options", "app_icon"];
    // The service extension still has to run to show the app as sender.
    if !has_payload_key(&payload, "app_name") {
        media.push("mutable-content");
    }
    remove_payload_keys(&mut payload, &media);
    for (title_bytes, body_bytes) in [(128, 512), (64, 128)] {
        if serde_json::to_vec(&payload)?.len() <= MAX_PUSH_PAYLOAD_BYTES {
            return Ok(payload);
        }
        shorten_payload_preview(&mut payload, title_bytes, body_bytes);
    }
    if serde_json::to_vec(&payload)?.len() > MAX_PUSH_PAYLOAD_BYTES {
        return Err(flow_like_types::anyhow!(
            "Push payload exceeds 4096 bytes while preserving notification routing"
        ));
    }
    Ok(payload)
}

/// Fields the iOS notification service extension reads to present the app as sender.
/// `thread-id` gives each app its own notification stack.
fn apply_apns_sender(payload: &mut serde_json::Value, sender: Option<&PushSender>) {
    let Some(sender) = sender else {
        return;
    };
    payload["aps"]["thread-id"] = serde_json::json!(sender.thread_id);
    payload["aps"]["mutable-content"] = serde_json::json!(1);
    payload["app_name"] = serde_json::json!(push_text(&sender.name, MAX_PUSH_SENDER_NAME_BYTES));
    if let Some(icon) = &sender.icon {
        payload["app_icon"] = serde_json::json!(icon);
    }
}

/// Fields the Android app reads to draw a bot's push as a message from the bot, stacked with its
/// others under `thread_id`; the same names as on Apple devices.
fn apply_android_sender(data: &mut serde_json::Value, sender: Option<&PushSender>) {
    let Some(sender) = sender else {
        return;
    };
    data["thread_id"] = serde_json::json!(sender.thread_id);
    data["app_name"] = serde_json::json!(push_text(&sender.name, MAX_PUSH_SENDER_NAME_BYTES));
    if let Some(icon) = &sender.icon {
        data["app_icon"] = serde_json::json!(icon);
    }
}

#[cfg(any(feature = "aws", feature = "azure", test))]
fn apns_payload(
    input: &DispatchNotificationInput,
    data: HashMap<String, String>,
    sender: Option<&PushSender>,
) -> flow_like_types::Result<serde_json::Value> {
    let mut payload = serde_json::json!({
        "aps": {
            "alert": {
                "title": push_text(&input.title, 256),
                "body": push_text(input.description.as_deref().unwrap_or_default(), 1024),
            },
            "sound": "default",
        }
    });
    if let Some(map) = payload.as_object_mut() {
        for (key, value) in data {
            map.insert(key, serde_json::Value::String(value));
        }
    }
    if let Some(image) = notification_image_url(input) {
        payload["aps"]["mutable-content"] = serde_json::json!(1);
        payload["image"] = serde_json::json!(image);
    }
    if let Some(context) = &input.bot_context {
        payload["aps"]["category"] = serde_json::json!(context.category());
        payload["aps"]["content-available"] = serde_json::json!(1);
    }
    apply_apns_sender(&mut payload, sender);
    fit_push_payload(payload)
}

fn should_invalidate_target(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    if lower.starts_with("[invalid-push-target]") {
        return true;
    }
    // Generic FCM INVALID_ARGUMENT also describes payload errors.
    if lower.starts_with("fcm ") {
        return false;
    }
    lower.contains("unregistered")
        || lower.contains("not registered")
        || lower.contains("invalid registration")
        || lower.contains("requested entity was not found")
        || lower.contains("endpointdisabled")
        || lower.contains("endpoint is disabled")
        || lower.contains("invalid token")
        || lower.contains("sender_id_mismatch")
}

/// Number of consecutive provider-classified "token is dead" failures we
/// tolerate before marking a push target as invalidated. A single failure
/// (transient FCM/APNs hiccup, fluky network) must NEVER kill a target —
/// the device may be online and the next send will succeed and reset the
/// counter. Only sustained, repeated invalidation-class errors disable.
const INVALIDATION_FAILURE_THRESHOLD: i32 = 15;

async fn record_delivery_result_logged(
    db: &impl ConnectionTrait,
    target: &push_notification_target::Model,
    notification_id: &str,
    attempted_at: chrono::DateTime<chrono::Utc>,
    error: Option<&str>,
    invalidates_token: bool,
) {
    if let Err(error) = record_delivery_result(
        db,
        target,
        notification_id,
        attempted_at,
        error,
        invalidates_token,
    )
    .await
    {
        tracing::warn!(%error, target_id = %target.id, %notification_id, "Could not store push delivery result");
    }
}

/// A send made with an old token must not invalidate a newer registration.
async fn record_delivery_result(
    db: &impl ConnectionTrait,
    sent_target: &push_notification_target::Model,
    notification_id: &str,
    attempted_at: chrono::DateTime<chrono::Utc>,
    error: Option<&str>,
    invalidates_token: bool,
) -> Result<(), sea_orm::DbErr> {
    for _ in 0..TARGET_UPDATE_ATTEMPTS {
        let Some(target) = push_notification_target::Entity::find_by_id(sent_target.id.clone())
            .filter(
                push_notification_target::Column::TokenEncrypted
                    .eq(sent_target.token_encrypted.clone()),
            )
            .one(db)
            .await?
        else {
            return Ok(());
        };
        if push_delivery_record(target.metadata.as_ref())
            .is_some_and(|record| record.attempted_at > attempted_at)
        {
            return Ok(());
        }
        let record = PushDeliveryRecord {
            status: if error.is_some() {
                PushDispatchStatus::Failed
            } else {
                PushDispatchStatus::Accepted
            },
            attempted_at,
            error: error.map(ToOwned::to_owned),
            notification_id: notification_id.to_string(),
        };
        let mut metadata = registration_metadata(target.metadata.clone(), target.metadata.as_ref())
            .unwrap_or_else(|| serde_json::json!({}));
        metadata[DELIVERY_METADATA_KEY] = serde_json::to_value(record)
            .map_err(|error| sea_orm::DbErr::Custom(error.to_string()))?;
        let failures = if error.is_none() {
            0
        } else if invalidates_token {
            target.failure_count.saturating_add(1)
        } else {
            target.failure_count
        };
        let now = chrono::Utc::now().fixed_offset();
        let mut update = push_notification_target::Entity::update_many()
            .col_expr(
                push_notification_target::Column::Metadata,
                Expr::value(Some(metadata)),
            )
            .col_expr(
                push_notification_target::Column::FailureCount,
                Expr::value(failures),
            )
            .col_expr(
                push_notification_target::Column::UpdatedAt,
                Expr::value(now),
            )
            .filter(push_notification_target::Column::Id.eq(target.id.clone()))
            .filter(
                push_notification_target::Column::TokenEncrypted
                    .eq(sent_target.token_encrypted.clone()),
            )
            .filter(push_notification_target::Column::FailureCount.eq(target.failure_count))
            .filter(push_notification_target::Column::PushEnabled.eq(target.push_enabled))
            .filter(metadata_unchanged(&target.metadata));
        let disable =
            invalidates_token && failures >= INVALIDATION_FAILURE_THRESHOLD && target.push_enabled;
        if disable {
            update = update
                .col_expr(
                    push_notification_target::Column::PushEnabled,
                    Expr::value(false),
                )
                .col_expr(
                    push_notification_target::Column::InvalidatedAt,
                    Expr::value(Some(now)),
                )
                .col_expr(
                    push_notification_target::Column::InvalidationReason,
                    Expr::value(Some(format!(
                        "{failures} consecutive invalidation-class failures; last reason: {}",
                        error.unwrap_or_default()
                    ))),
                );
        }
        if update.exec(db).await?.rows_affected > 0 {
            if disable {
                tracing::warn!(target_id = %target.id, failure_count = failures, "Push target disabled after exceeding failure threshold");
            }
            return Ok(());
        }
    }
    Err(sea_orm::DbErr::Custom(
        "Push target changed while recording its delivery result".to_string(),
    ))
}

/// Reads the service account JSON via the secret store.
/// The resolved value can be either the raw JSON string or a path to a `.json` file.
async fn resolve_service_account_json(
    state: &AppState,
    env_name: &str,
) -> flow_like_types::Result<String> {
    let value = state
        .secrets
        .get_secret_string(&SecretRef::new(env_name))
        .await
        .map(|s| s.expose_secret().to_string())
        .map_err(|_| {
            flow_like_types::anyhow!("FCM service account secret '{}' is not set", env_name)
        })?;

    let trimmed = value.trim();
    if trimmed.starts_with('{') {
        return Ok(value);
    }

    std::fs::read_to_string(trimmed).map_err(|e| {
        flow_like_types::anyhow!("Failed to read service account file '{}': {}", trimmed, e)
    })
}

async fn send_via_fcm(
    state: &AppState,
    config: &PushNotificationsConfig,
    target: &push_notification_target::Model,
    token: &str,
    notification_id: &str,
    input: &DispatchNotificationInput,
    sender: Option<&PushSender>,
) -> flow_like_types::Result<()> {
    let fcm = config
        .fcm
        .as_ref()
        .ok_or_else(|| flow_like_types::anyhow!("Missing FCM push configuration"))?;

    let service_account_json =
        resolve_service_account_json(state, &fcm.service_account_json_env).await?;

    let url = format!(
        "https://fcm.googleapis.com/v1/projects/{}/messages:send",
        fcm.project_id
    );

    let body = fcm_message_body(config, target, token, notification_id, input, sender)?;

    const MAX_RETRIES: u32 = 2;
    let mut attempt = 0;

    loop {
        let access_token = fetch_google_access_token(&service_account_json).await?;

        let response = shared_http_client()
            .post(&url)
            .bearer_auth(access_token)
            .json(&body)
            .send()
            .await?;

        let outcome = classify_fcm_response(response).await;
        match outcome {
            FcmOutcome::Success => return Ok(()),
            FcmOutcome::InvalidateTarget(reason) => {
                return Err(flow_like_types::anyhow!("[invalid-push-target] {}", reason));
            }
            FcmOutcome::Transient(status, text) => {
                attempt += 1;
                if attempt > MAX_RETRIES {
                    return Err(flow_like_types::anyhow!(
                        "FCM request failed after {} retries with status {}: {}",
                        MAX_RETRIES,
                        status,
                        text
                    ));
                }
                let delay = std::time::Duration::from_millis(500 * 2u64.pow(attempt - 1));
                flow_like_types::tokio::time::sleep(delay).await;
            }
            FcmOutcome::Permanent(reason) => {
                return Err(flow_like_types::anyhow!("{}", reason));
            }
        }
    }
}

pub(crate) async fn send_live_activity(
    state: &AppState,
    target: &push_notification_target::Model,
    activity_token: &str,
    content: serde_json::Value,
    end: bool,
    timestamp: i64,
) -> flow_like_types::Result<()> {
    let config = state
        .platform_config
        .push_notifications
        .fcm
        .as_ref()
        .ok_or_else(|| flow_like_types::anyhow!("FCM is not configured"))?;
    let token = decrypt_token(&target.token_encrypted, &state.encryption_key)
        .ok_or_else(|| flow_like_types::anyhow!("Push target token unavailable"))?;
    let credentials = resolve_service_account_json(state, &config.service_account_json_env).await?;
    let access_token = fetch_google_access_token(&credentials).await?;
    let mut aps = serde_json::json!({"timestamp": timestamp, "event": if end { "end" } else { "update" }, "content-state": content});
    if end {
        aps["dismissal-date"] = serde_json::json!(timestamp + 300);
    } else {
        aps["stale-date"] = serde_json::json!(timestamp + 900);
    }
    let body = serde_json::json!({"message": {"token": token, "apns": {
        "live_activity_token": activity_token,
        "headers": {"apns-priority": "5", "apns-push-type": "liveactivity"},
        "payload": {"aps": aps}
    }}});
    let response = shared_http_client()
        .post(format!(
            "https://fcm.googleapis.com/v1/projects/{}/messages:send",
            config.project_id
        ))
        .bearer_auth(access_token)
        .timeout(std::time::Duration::from_secs(10))
        .json(&body)
        .send()
        .await?;
    if response.status().is_success() {
        Ok(())
    } else {
        Err(flow_like_types::anyhow!(
            "Live Activity provider returned {}",
            response.status()
        ))
    }
}

fn fcm_message_body(
    config: &PushNotificationsConfig,
    target: &push_notification_target::Model,
    token: &str,
    notification_id: &str,
    input: &DispatchNotificationInput,
    sender: Option<&PushSender>,
) -> flow_like_types::Result<serde_json::Value> {
    let data = notification_data(notification_id, target, input);
    let apns_data = data.clone();

    let mut notification_obj = serde_json::json!({
        "title": push_text(&input.title, 256),
        "body": push_text(input.description.as_deref().unwrap_or_default(), 1024),
    });
    if target.platform != PushNotificationTargetPlatform::Ios
        && let Some(image_url) = notification_image_url(input)
    {
        notification_obj["image"] = serde_json::Value::String(image_url.to_string());
    }

    let mut body = serde_json::json!({
        "message": {
            "token": token,
            "notification": notification_obj,
            "data": data,
        }
    });

    if target.platform == PushNotificationTargetPlatform::Android && input.bot_context.is_some() {
        body["message"]
            .as_object_mut()
            .unwrap()
            .remove("notification");
        body["message"]["android"] = serde_json::json!({"priority": "HIGH"});
        apply_android_sender(&mut body["message"]["data"], sender);
    }
    if target.platform == PushNotificationTargetPlatform::Android && input.bot_context.is_none() {
        let mut android_notification = serde_json::Map::new();
        if let Some(channel_id) = target.channel_id.clone().or(config.channel_id.clone()) {
            android_notification.insert(
                "channel_id".to_string(),
                serde_json::Value::String(channel_id),
            );
        }
        if let Some(image_url) = notification_image_url(input) {
            android_notification.insert(
                "image".to_string(),
                serde_json::Value::String(image_url.to_string()),
            );
        }
        if !android_notification.is_empty() {
            body["message"]["android"] = serde_json::json!({
                "notification": android_notification,
            });
        }
    }

    // iOS-specific: sound + badge via APNS payload
    if target.platform == PushNotificationTargetPlatform::Ios {
        let mut apns = serde_json::json!({
            "payload": {
                "aps": {
                    "sound": "default",
                    "badge": 1,
                }
            }
        });

        if let Some(payload) = apns
            .get_mut("payload")
            .and_then(serde_json::Value::as_object_mut)
        {
            for (key, value) in apns_data {
                payload.insert(key, value);
            }
        }

        if let Some(image_url) = notification_image_url(input) {
            apns["payload"]["aps"]["mutable-content"] = serde_json::json!(1);
            apns["fcm_options"] = serde_json::json!({
                "image": image_url,
            });
        }
        if let Some(context) = &input.bot_context {
            apns["payload"]["aps"]["category"] = serde_json::json!(context.category());
            apns["payload"]["aps"]["content-available"] = serde_json::json!(1);
        }
        apply_apns_sender(&mut apns["payload"], sender);

        body["message"]["apns"] = apns;
        // The native client reads custom fields from APNs userInfo. Keeping a
        // second copy in FCM data wastes the notification's payload budget.
        body["message"].as_object_mut().unwrap().remove("data");
    }

    fit_push_payload(body)
}

async fn classify_fcm_response(response: reqwest::Response) -> FcmOutcome {
    let status = response.status();
    if status.is_success() {
        return FcmOutcome::Success;
    }

    let status_code = status.as_u16();
    let text = response.text().await.unwrap_or_default();
    classify_fcm_error(status_code, text)
}

fn classify_fcm_error(status_code: u16, text: String) -> FcmOutcome {
    let fcm_error_code = serde_json::from_str::<FcmErrorResponse>(&text)
        .ok()
        .and_then(|r| r.error)
        .and_then(|e| {
            e.details
                .and_then(|d| d.into_iter().find_map(|detail| detail.error_code))
        });

    let reason = if let Some(ref code) = fcm_error_code {
        format!("FCM error {}: {} (HTTP {})", code, text, status_code)
    } else {
        format!("FCM request failed with status {}: {}", status_code, text)
    };

    match fcm_error_code.as_deref() {
        Some("UNREGISTERED") | Some("SENDER_ID_MISMATCH") => FcmOutcome::InvalidateTarget(reason),
        _ if matches!(status_code, 429 | 500 | 503) => FcmOutcome::Transient(status_code, reason),
        _ => FcmOutcome::Permanent(reason),
    }
}

fn notification_data(
    notification_id: &str,
    target: &push_notification_target::Model,
    input: &DispatchNotificationInput,
) -> serde_json::Map<String, serde_json::Value> {
    notification_string_data(notification_id, target, input)
        .into_iter()
        .map(|(key, value)| (key, serde_json::Value::String(value)))
        .collect()
}

fn notification_string_data(
    notification_id: &str,
    target: &push_notification_target::Model,
    input: &DispatchNotificationInput,
) -> HashMap<String, String> {
    let mut data = HashMap::new();
    data.insert("notification_id".to_string(), notification_id.to_string());
    data.insert(
        "notification_priority".to_string(),
        match input.notification_priority {
            flow_like_types::user_availability::NotificationPriority::Routine => "routine",
            flow_like_types::user_availability::NotificationPriority::Mention => "mention",
            flow_like_types::user_availability::NotificationPriority::Call => "call",
        }
        .to_string(),
    );
    if let Some(context) = &input.bot_context {
        data.insert("user_id".to_string(), input.user_id.clone());
        if let Some(scope) = target
            .metadata
            .as_ref()
            .and_then(|value| value.get("native_scope"))
            .and_then(serde_json::Value::as_str)
            .filter(|scope| scope.len() <= 1024)
        {
            data.insert("native_scope".to_string(), scope.to_string());
        }
        data.extend(
            context
                .fields()
                .into_iter()
                .map(|(key, value)| (key.to_string(), value.to_string())),
        );
        data.insert(
            "title".to_string(),
            push_text(&input.title, 256).to_string(),
        );
        data.insert(
            "body".to_string(),
            push_text(input.description.as_deref().unwrap_or_default(), 1024).to_string(),
        );
    }
    if target.device_id.len() <= 256 {
        data.insert("device_id".to_string(), target.device_id.clone());
    }
    data.insert(
        "notification_type".to_string(),
        match &input.notification_type {
            NotificationType::Workflow => "WORKFLOW".to_string(),
            NotificationType::System => "SYSTEM".to_string(),
        },
    );

    if let Some(app_id) = &input.app_id {
        data.insert("app_id".to_string(), app_id.clone());
    }
    if let Some(link) = &input.link {
        data.insert("link".to_string(), link.clone());
    }
    // Icons belong in the media fields. Inline image bytes cannot fit push payloads;
    // the authenticated history endpoint supplies the persistent notification icon.
    if let Some(run_id) = &input.source_run_id {
        data.insert("source_run_id".to_string(), run_id.clone());
    }
    if let Some(node_id) = &input.source_node_id {
        data.insert("source_node_id".to_string(), node_id.clone());
    }

    data
}

#[cfg(feature = "aws")]
async fn register_aws_sns_target(
    state: &AppState,
    config: &PushNotificationsConfig,
    user_id: &str,
    device_id: &str,
    platform: &PushNotificationTargetPlatform,
    token: &str,
    existing_endpoint_arn: Option<&str>,
) -> flow_like_types::Result<String> {
    let aws = config
        .aws_sns
        .as_ref()
        .ok_or_else(|| flow_like_types::anyhow!("Missing AWS SNS push configuration"))?;
    let platform_application_arn = aws_platform_application_arn(aws, platform)?;
    let client = aws_sdk_sns::Client::new(&state.aws_client);
    let custom_user_data = format!("user:{};device:{}", user_id, device_id);

    if let Some(endpoint_arn) = existing_endpoint_arn {
        client
            .set_endpoint_attributes()
            .endpoint_arn(endpoint_arn)
            .attributes("Token", token)
            .attributes("Enabled", "true")
            .attributes("CustomUserData", &custom_user_data)
            .send()
            .await?;
        return Ok(endpoint_arn.to_string());
    }

    let created = client
        .create_platform_endpoint()
        .platform_application_arn(platform_application_arn)
        .token(token)
        .custom_user_data(custom_user_data)
        .send()
        .await?;

    created
        .endpoint_arn()
        .map(ToOwned::to_owned)
        .ok_or_else(|| flow_like_types::anyhow!("AWS SNS did not return an endpoint ARN"))
}

#[cfg(feature = "aws")]
async fn send_via_aws_sns(
    state: &AppState,
    target: &push_notification_target::Model,
    notification_id: &str,
    input: &DispatchNotificationInput,
    sender: Option<&PushSender>,
) -> flow_like_types::Result<()> {
    let endpoint_arn = target
        .endpoint_arn
        .as_ref()
        .ok_or_else(|| flow_like_types::anyhow!("AWS SNS target is missing an endpoint ARN"))?;
    let payload = aws_sns_payload(
        target,
        input,
        notification_string_data(notification_id, target, input),
        sender,
    )?;

    aws_sdk_sns::Client::new(&state.aws_client)
        .publish()
        .target_arn(endpoint_arn)
        .message_structure("json")
        .message(payload)
        .send()
        .await?;

    Ok(())
}

#[cfg(feature = "aws")]
fn aws_platform_application_arn(
    aws: &flow_like::hub::AwsSnsPushNotificationsConfig,
    platform: &PushNotificationTargetPlatform,
) -> flow_like_types::Result<String> {
    let env_name = match platform {
        PushNotificationTargetPlatform::Android => &aws.android_platform_application_arn_env,
        PushNotificationTargetPlatform::Ios => &aws.ios_platform_application_arn_env,
        PushNotificationTargetPlatform::Desktop => {
            return Err(flow_like_types::anyhow!(
                "AWS SNS desktop push targets are not supported"
            ));
        }
    };

    std::env::var(env_name).map_err(|_| {
        flow_like_types::anyhow!(
            "AWS SNS platform application ARN env var '{}' is not set",
            env_name
        )
    })
}

#[cfg(feature = "aws")]
fn aws_sns_payload(
    target: &push_notification_target::Model,
    input: &DispatchNotificationInput,
    data: HashMap<String, String>,
    sender: Option<&PushSender>,
) -> flow_like_types::Result<String> {
    let default_body = push_text(input.description.as_deref().unwrap_or(&input.title), 1024);
    let payload = match target.platform {
        PushNotificationTargetPlatform::Android => {
            if input.bot_context.is_some() {
                let mut gcm = serde_json::json!({"priority": "high", "data": data});
                apply_android_sender(&mut gcm["data"], sender);
                return Ok(serde_json::to_string(&serde_json::json!({
                    "default": default_body,
                    "GCM": serde_json::to_string(&fit_push_payload(gcm)?)?
                }))?);
            }
            let mut notification = serde_json::json!({
                "title": push_text(&input.title, 256),
                "body": push_text(input.description.as_deref().unwrap_or_default(), 1024),
            });

            if let Some(channel_id) = &target.channel_id {
                notification["channel_id"] = serde_json::Value::String(channel_id.clone());
            }
            if let Some(image_url) = notification_image_url(input) {
                notification["image"] = serde_json::Value::String(image_url.to_string());
            }

            serde_json::json!({
                "default": default_body,
                "GCM": serde_json::to_string(&fit_push_payload(serde_json::json!({
                    "notification": notification,
                    "data": data,
                }))?)?,
            })
        }
        PushNotificationTargetPlatform::Ios => {
            let apns = apns_payload(input, data, sender)?;

            serde_json::json!({
                "default": default_body,
                "APNS": serde_json::to_string(&apns)?,
                "APNS_SANDBOX": serde_json::to_string(&apns)?,
            })
        }
        PushNotificationTargetPlatform::Desktop => {
            return Err(flow_like_types::anyhow!(
                "AWS SNS desktop push targets are not supported"
            ));
        }
    };

    Ok(serde_json::to_string(&payload)?)
}

#[cfg(feature = "azure")]
async fn register_azure_installation(
    config: &PushNotificationsConfig,
    user_id: &str,
    device_id: &str,
    platform: &PushNotificationTargetPlatform,
    token: &str,
    existing_installation_id: Option<&str>,
) -> flow_like_types::Result<String> {
    let azure = config
        .azure_notification_hubs
        .as_ref()
        .ok_or_else(|| flow_like_types::anyhow!("Missing Azure Notification Hubs configuration"))?;
    let resource_uri = azure_hub_resource_uri(azure);
    let installation_id = existing_installation_id
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| sanitize_installation_id(&format!("{}-{}", user_id, device_id)));
    let authorization = azure_sas_token(
        &resource_uri,
        &std::env::var(&azure.sas_key_name_env).map_err(|_| {
            flow_like_types::anyhow!(
                "Azure Notification Hubs SAS key name env var '{}' is not set",
                azure.sas_key_name_env
            )
        })?,
        &std::env::var(&azure.sas_key_value_env).map_err(|_| {
            flow_like_types::anyhow!(
                "Azure Notification Hubs SAS key value env var '{}' is not set",
                azure.sas_key_value_env
            )
        })?,
    )?;

    let response = reqwest::Client::new()
        .put(format!(
            "{}/installations/{}?api-version=2020-06",
            resource_uri, installation_id
        ))
        .header("Authorization", authorization)
        .header("Content-Type", "application/json;charset=utf-8")
        .json(&serde_json::json!({
            "installationId": installation_id,
            "platform": azure_platform_name(platform)?,
            "pushChannel": token,
            "tags": [format!("user:{}", user_id), format!("device:{}", device_id)],
        }))
        .send()
        .await?;

    if response.status().is_success() {
        Ok(installation_id)
    } else {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        Err(flow_like_types::anyhow!(
            "Azure Notification Hubs installation request failed with status {}: {}",
            status,
            text
        ))
    }
}

#[cfg(feature = "azure")]
async fn send_via_azure_notification_hubs(
    config: &PushNotificationsConfig,
    target: &push_notification_target::Model,
    notification_id: &str,
    input: &DispatchNotificationInput,
    sender: Option<&PushSender>,
) -> flow_like_types::Result<()> {
    let azure = config
        .azure_notification_hubs
        .as_ref()
        .ok_or_else(|| flow_like_types::anyhow!("Missing Azure Notification Hubs configuration"))?;
    let resource_uri = azure_hub_resource_uri(azure);
    let authorization = azure_sas_token(
        &resource_uri,
        &std::env::var(&azure.sas_key_name_env).map_err(|_| {
            flow_like_types::anyhow!(
                "Azure Notification Hubs SAS key name env var '{}' is not set",
                azure.sas_key_name_env
            )
        })?,
        &std::env::var(&azure.sas_key_value_env).map_err(|_| {
            flow_like_types::anyhow!(
                "Azure Notification Hubs SAS key value env var '{}' is not set",
                azure.sas_key_value_env
            )
        })?,
    )?;

    let response = reqwest::Client::new()
        .post(format!("{}/messages/?api-version=2015-01", resource_uri))
        .header("Authorization", authorization)
        .header("Content-Type", "application/json;charset=utf-8")
        .header(
            "ServiceBusNotification-Format",
            azure_message_format(&target.platform)?,
        )
        .header(
            "ServiceBusNotification-Tags",
            format!("device:{}", target.device_id),
        )
        .body(azure_message_payload(
            target,
            notification_id,
            input,
            sender,
        )?)
        .send()
        .await?;

    if response.status().is_success() {
        Ok(())
    } else {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        Err(flow_like_types::anyhow!(
            "Azure Notification Hubs send failed with status {}: {}",
            status,
            text
        ))
    }
}

#[cfg(feature = "azure")]
fn azure_message_payload(
    target: &push_notification_target::Model,
    notification_id: &str,
    input: &DispatchNotificationInput,
    sender: Option<&PushSender>,
) -> flow_like_types::Result<String> {
    let data = notification_data(notification_id, target, input);

    match target.platform {
        PushNotificationTargetPlatform::Android => {
            if input.bot_context.is_some() {
                let mut message = serde_json::json!({
                    "message": {"android": {"priority": "HIGH"}, "data": data}
                });
                apply_android_sender(&mut message["message"]["data"], sender);
                return Ok(serde_json::to_string(&fit_push_payload(message)?)?);
            }
            let mut notification = serde_json::json!({
                "title": push_text(&input.title, 256),
                "body": push_text(input.description.as_deref().unwrap_or_default(), 1024),
            });
            if let Some(image_url) = notification_image_url(input) {
                notification["image"] = serde_json::Value::String(image_url.to_string());
            }

            Ok(serde_json::to_string(&fit_push_payload(
                serde_json::json!({
                    "message": {
                        "notification": notification,
                        "data": data,
                    }
                }),
            )?)?)
        }
        PushNotificationTargetPlatform::Ios => {
            let apns = apns_payload(
                input,
                notification_string_data(notification_id, target, input),
                sender,
            )?;
            Ok(serde_json::to_string(&apns)?)
        }
        PushNotificationTargetPlatform::Desktop => Err(flow_like_types::anyhow!(
            "Azure Notification Hubs desktop push targets are not supported"
        )),
    }
}

#[cfg(feature = "azure")]
fn azure_message_format(
    platform: &PushNotificationTargetPlatform,
) -> flow_like_types::Result<&'static str> {
    match platform {
        PushNotificationTargetPlatform::Android => Ok("fcmv1"),
        PushNotificationTargetPlatform::Ios => Ok("apple"),
        PushNotificationTargetPlatform::Desktop => Err(flow_like_types::anyhow!(
            "Azure Notification Hubs desktop push targets are not supported"
        )),
    }
}

#[cfg(feature = "azure")]
fn azure_platform_name(
    platform: &PushNotificationTargetPlatform,
) -> flow_like_types::Result<&'static str> {
    match platform {
        PushNotificationTargetPlatform::Android => Ok("fcmv1"),
        PushNotificationTargetPlatform::Ios => Ok("apns"),
        PushNotificationTargetPlatform::Desktop => Err(flow_like_types::anyhow!(
            "Azure Notification Hubs desktop push targets are not supported"
        )),
    }
}

#[cfg(feature = "azure")]
fn azure_hub_resource_uri(
    azure: &flow_like::hub::AzureNotificationHubsPushNotificationsConfig,
) -> String {
    format!(
        "https://{}.servicebus.windows.net/{}",
        azure.namespace, azure.hub_name
    )
}

#[cfg(feature = "azure")]
fn azure_sas_token(
    resource_uri: &str,
    key_name: &str,
    key_value: &str,
) -> flow_like_types::Result<String> {
    type HmacSha256 = Hmac<Sha256>;

    let expiry = (chrono::Utc::now().timestamp() + 3600).to_string();
    let encoded_uri = urlencoding::encode(resource_uri).into_owned();
    let to_sign = format!("{}\n{}", encoded_uri, expiry);
    let key_bytes = base64::engine::general_purpose::STANDARD.decode(key_value)?;
    let mut mac = HmacSha256::new_from_slice(&key_bytes)?;
    mac.update(to_sign.as_bytes());
    let signature = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());

    Ok(format!(
        "SharedAccessSignature sr={}&sig={}&se={}&skn={}",
        encoded_uri,
        urlencoding::encode(&signature),
        expiry,
        urlencoding::encode(key_name),
    ))
}

#[cfg(feature = "azure")]
fn sanitize_installation_id(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect()
}

async fn fetch_google_access_token(service_account_json: &str) -> flow_like_types::Result<String> {
    // Check cache first
    let cache = google_token_cache();
    {
        let guard = cache.read().await;
        if let Some(cached) = guard.as_ref()
            && Instant::now() < cached.expires_at
        {
            return Ok(cached.token.clone());
        }
    }

    // Cache miss or expired – fetch a new token
    let token =
        exchange_google_service_account(service_account_json, FIREBASE_MESSAGING_SCOPE).await?;

    // Cache the new token with a 55-minute TTL (5-min safety buffer on 60-min lifetime)
    {
        let mut guard = cache.write().await;
        *guard = Some(CachedAccessToken {
            token: token.clone(),
            expires_at: Instant::now() + std::time::Duration::from_secs(55 * 60),
        });
    }

    Ok(token)
}

/// Exchange a service-account key for an OAuth access token carrying `scope` (space separated
/// scopes allowed). Uncached: callers own their cache policy.
pub(crate) async fn exchange_google_service_account(
    service_account_json: &str,
    scope: &str,
) -> flow_like_types::Result<String> {
    let service_account = GoogleServiceAccount::parse(service_account_json)?;
    let now = chrono::Utc::now().timestamp() as usize;
    let aud = service_account
        .token_uri
        .clone()
        .unwrap_or_else(|| "https://oauth2.googleapis.com/token".to_string());

    let claims = GoogleClaims {
        iss: &service_account.client_email,
        scope,
        aud: &aud,
        iat: now,
        exp: now + 3600,
    };

    let jwt = encode(
        &Header::new(Algorithm::RS256),
        &claims,
        &EncodingKey::from_rsa_pem(service_account.private_key.as_bytes())?,
    )?;

    let response = shared_http_client()
        .post(&aud)
        .form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", jwt.as_str()),
        ])
        .send()
        .await?;

    if response.status() != StatusCode::OK {
        let text = response.text().await.unwrap_or_default();
        return Err(flow_like_types::anyhow!(
            "Google OAuth token exchange failed: {}",
            text
        ));
    }

    let token: GoogleTokenResponse = response.json().await?;
    Ok(token.access_token)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn delivery_database(
        target: &push_notification_target::Model,
    ) -> sea_orm::DatabaseConnection {
        let db = sea_orm::Database::connect(
            sea_orm::ConnectOptions::new("sqlite::memory:")
                .max_connections(1)
                .clone(),
        )
        .await
        .unwrap();
        db.execute_unprepared("ATTACH DATABASE ':memory:' AS public")
            .await
            .unwrap();
        db.execute_unprepared(r#"CREATE TABLE public."PushNotificationTarget" (
            id TEXT PRIMARY KEY, "userId" TEXT NOT NULL, "deviceId" TEXT NOT NULL,
            platform TEXT NOT NULL, provider TEXT NOT NULL, "tokenEncrypted" TEXT NOT NULL,
            "endpointArn" TEXT, "installationId" TEXT, "channelId" TEXT, "deviceName" TEXT,
            metadata TEXT, "pushEnabled" BOOLEAN NOT NULL, "failureCount" INTEGER NOT NULL,
            "lastRegisteredAt" TEXT NOT NULL, "lastSeenAt" TEXT NOT NULL,
            "invalidatedAt" TEXT, "invalidationReason" TEXT, "createdAt" TEXT NOT NULL, "updatedAt" TEXT NOT NULL
        )"#).await.unwrap();
        let model: push_notification_target::ActiveModel = target.clone().into();
        model.reset_all().insert(&db).await.unwrap();
        db
    }

    async fn stored_target(db: &sea_orm::DatabaseConnection) -> push_notification_target::Model {
        push_notification_target::Entity::find_by_id("target-id")
            .one(db)
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn delivery_errors_survive_registration_until_a_successful_send() {
        let mut target = target(PushNotificationTargetPlatform::Ios);
        target.metadata = Some(serde_json::json!({"source": "startup"}));
        let db = delivery_database(&target).await;
        let failed_at = chrono::Utc::now();
        let reason = delivery_error_message("FCM THIRD_PARTY_AUTH_ERROR: provider-private-details");
        for offset in 0..INVALIDATION_FAILURE_THRESHOLD {
            record_delivery_result(
                &db,
                &target,
                "notice",
                failed_at + chrono::Duration::seconds(offset as i64),
                Some(reason),
                false,
            )
            .await
            .unwrap();
        }
        let stored = stored_target(&db).await;
        assert!(stored.push_enabled);
        assert_eq!(stored.failure_count, 0);
        assert!(stored.invalidated_at.is_none());
        assert_eq!(
            push_delivery_record(stored.metadata.as_ref())
                .unwrap()
                .status,
            PushDispatchStatus::Failed
        );
        assert!(should_retry_delivery(&stored, "notice"));
        assert!(!should_retry_delivery(&stored, "different-notice"));

        update_registration_metadata(
            &db,
            &target.id,
            &target.token_encrypted,
            Some(serde_json::json!({
                "source": "settings", "_flow_like_push_delivery": {"status": "accepted"}
            })),
        )
        .await
        .unwrap();
        let stored = stored_target(&db).await;
        assert_eq!(stored.metadata.as_ref().unwrap()["source"], "settings");
        assert_eq!(
            push_delivery_record(stored.metadata.as_ref())
                .unwrap()
                .error
                .as_deref(),
            Some(reason)
        );
        assert!(
            !stored
                .metadata
                .as_ref()
                .unwrap()
                .to_string()
                .contains("provider-private-details")
        );

        record_delivery_result(
            &db,
            &target,
            "notice",
            failed_at + chrono::Duration::seconds(30),
            None,
            false,
        )
        .await
        .unwrap();
        let stored = stored_target(&db).await;
        let delivery = push_delivery_record(stored.metadata.as_ref()).unwrap();
        assert_eq!(delivery.status, PushDispatchStatus::Accepted);
        assert_eq!(delivery.error, None);
        assert!(!should_retry_delivery(&stored, "notice"));
    }

    #[tokio::test]
    async fn old_token_and_out_of_order_results_cannot_replace_current_delivery_state() {
        let mut target = target(PushNotificationTargetPlatform::Ios);
        target.failure_count = INVALIDATION_FAILURE_THRESHOLD - 1;
        let db = delivery_database(&target).await;
        let now = chrono::Utc::now();
        record_delivery_result(&db, &target, "new-notice", now, None, false)
            .await
            .unwrap();
        record_delivery_result(
            &db,
            &target,
            "old-notice",
            now - chrono::Duration::seconds(1),
            Some("Old failure"),
            true,
        )
        .await
        .unwrap();
        let stored = stored_target(&db).await;
        assert_eq!(stored.failure_count, 0);
        assert!(stored.push_enabled);
        assert_eq!(
            push_delivery_record(stored.metadata.as_ref())
                .unwrap()
                .notification_id,
            "new-notice"
        );

        push_notification_target::Entity::update_many()
            .col_expr(
                push_notification_target::Column::TokenEncrypted,
                Expr::value("new-encrypted-token"),
            )
            .exec(&db)
            .await
            .unwrap();
        record_delivery_result(
            &db,
            &target,
            "notice",
            now + chrono::Duration::seconds(1),
            Some("Old token failure"),
            true,
        )
        .await
        .unwrap();
        let stored = stored_target(&db).await;
        assert_eq!(stored.failure_count, 0);
        assert!(stored.push_enabled);
        assert_eq!(
            push_delivery_record(stored.metadata.as_ref())
                .unwrap()
                .status,
            PushDispatchStatus::Accepted
        );
    }

    #[tokio::test]
    async fn only_token_failures_reach_the_invalidation_threshold() {
        let mut target = target(PushNotificationTargetPlatform::Ios);
        target.failure_count = INVALIDATION_FAILURE_THRESHOLD - 1;
        let db = delivery_database(&target).await;
        record_delivery_result(
            &db,
            &target,
            "notice",
            chrono::Utc::now(),
            Some("Token no longer registered"),
            true,
        )
        .await
        .unwrap();
        let stored = stored_target(&db).await;
        assert_eq!(stored.failure_count, INVALIDATION_FAILURE_THRESHOLD);
        assert!(!stored.push_enabled);
        assert!(stored.invalidated_at.is_some());
        assert!(
            stored
                .invalidation_reason
                .unwrap()
                .contains("Token no longer registered")
        );
    }

    #[test]
    fn clients_cannot_supply_delivery_diagnostics_and_staleness_matches_dispatch_cutoff() {
        let metadata = registration_metadata(
            Some(serde_json::json!({
                "source": "settings", "_flow_like_push_delivery": {"status": "accepted"}
            })),
            None,
        )
        .unwrap();
        assert_eq!(metadata, serde_json::json!({"source": "settings"}));
        let mut target = target(PushNotificationTargetPlatform::Ios);
        let now = chrono::Utc::now();
        target.last_seen_at = (now - chrono::Duration::days(30)).fixed_offset();
        assert!(push_target_is_stale(&target, now));
        target.last_seen_at += chrono::Duration::seconds(1);
        assert!(!push_target_is_stale(&target, now));
        assert!(!should_retry_delivery(&target, "notice"));
    }

    #[test]
    fn metadata_compare_and_swap_binds_json_values_for_postgres() {
        use sea_orm::{DatabaseBackend, QueryTrait};
        let before = serde_json::json!({"source": "settings"});
        let after = serde_json::json!({"source": "settings", "_flow_like_push_delivery": {"status": "accepted"}});
        let query = push_notification_target::Entity::update_many()
            .col_expr(
                push_notification_target::Column::Metadata,
                Expr::value(Some(after.clone())),
            )
            .filter(metadata_unchanged(&Some(before.clone())))
            .build(DatabaseBackend::Postgres);
        assert!(query.sql.contains("\"metadata\" = $1"));
        assert!(query.sql.contains("\"metadata\" = $2"));
        let values = query.values.unwrap().0;
        assert_eq!(
            values,
            vec![
                sea_orm::Value::Json(Some(Box::new(after))),
                sea_orm::Value::Json(Some(Box::new(before)))
            ]
        );
    }

    fn push_config() -> PushNotificationsConfig {
        PushNotificationsConfig {
            channel_id: Some("default-channel".to_string()),
            ..Default::default()
        }
    }

    fn target(platform: PushNotificationTargetPlatform) -> push_notification_target::Model {
        let now = chrono::Utc::now().fixed_offset();

        push_notification_target::Model {
            id: "target-id".to_string(),
            user_id: "user-id".to_string(),
            device_id: "device-id".to_string(),
            platform,
            provider: PushNotificationTargetProvider::Fcm,
            token_encrypted: "encrypted-token".to_string(),
            endpoint_arn: None,
            installation_id: None,
            channel_id: Some("target-channel".to_string()),
            device_name: None,
            metadata: None,
            push_enabled: true,
            failure_count: 0,
            last_registered_at: now,
            last_seen_at: now,
            invalidated_at: None,
            invalidation_reason: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn notification_input() -> DispatchNotificationInput {
        DispatchNotificationInput {
            notification_priority: Default::default(),
            bot_context: None,
            user_id: "user-id".to_string(),
            app_id: Some("app-id".to_string()),
            title: "Build finished".to_string(),
            description: Some("The workflow completed.".to_string()),
            icon: None,
            image: Some("https://cdn.example.com/image.png".to_string()),
            link: Some("flow-like://notification/target-id".to_string()),
            notification_type: NotificationType::Workflow,
            source_run_id: Some("run-id".to_string()),
            source_node_id: None,
        }
    }

    fn message_object(body: &serde_json::Value) -> &serde_json::Map<String, serde_json::Value> {
        body.get("message")
            .and_then(serde_json::Value::as_object)
            .expect("FCM body contains a message object")
    }

    #[test]
    fn approval_and_review_pushes_pass_focus_like_mentions() {
        use flow_like_types::user_availability::{
            AvailabilityOverride, AvailabilitySource, AvailabilityState, AvailabilityStatus,
            NotificationPriority,
        };
        let focus = AvailabilityState {
            status_override: Some(AvailabilityOverride {
                status: AvailabilityStatus::Focus,
                source: AvailabilitySource::Manual,
                until: i64::MAX,
            }),
            ..Default::default()
        };
        let routine = notification_input();
        assert!(!focus.allows_notification(routine.focus_priority(), 0));
        for context in [
            flow_like_types::bot_notify::BotNotificationContext {
                bot_id: "bot_1".into(),
                approval_id: Some("approval_1".into()),
                ..Default::default()
            },
            flow_like_types::bot_notify::BotNotificationContext {
                bot_id: "bot_1".into(),
                review_only: true,
                ..Default::default()
            },
        ] {
            let mut input = notification_input();
            input.bot_context = Some(context);
            assert_eq!(input.focus_priority(), NotificationPriority::Mention);
            assert!(focus.allows_notification(input.focus_priority(), 0));
        }
        let mut reply = notification_input();
        reply.bot_context = Some(flow_like_types::bot_notify::BotNotificationContext {
            bot_id: "bot_1".into(),
            ..Default::default()
        });
        assert!(!focus.allows_notification(reply.focus_priority(), 0));
    }

    #[test]
    fn native_bot_actions_keep_account_and_approval_context_on_both_platforms() {
        let mut input = notification_input();
        input.bot_context = Some(flow_like_types::bot_notify::BotNotificationContext {
            bot_id: "bot_1".into(),
            turn_id: Some("turn_1".into()),
            approval_id: Some("approval_1".into()),
            conversation_id: Some("conversation_1".into()),
            expires_at: Some("2026-11-11T00:00:00Z".into()),
            ..Default::default()
        });
        let mut android_target = target(PushNotificationTargetPlatform::Android);
        android_target.metadata = Some(serde_json::json!({"native_scope": "profile-a"}));
        let android = fcm_message_body(
            &push_config(),
            &android_target,
            "token",
            "notification",
            &input,
            None,
        )
        .unwrap();
        assert!(android["message"].get("notification").is_none());
        assert_eq!(android["message"]["android"]["priority"], "HIGH");
        let data = &android["message"]["data"];
        assert_eq!(data["notification_priority"], "routine");
        assert_eq!(data["user_id"], input.user_id);
        assert_eq!(data["native_scope"], "profile-a");
        assert_eq!(data["approval_id"], "approval_1");
        let ios = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Ios),
            "token",
            "notification",
            &input,
            None,
        )
        .unwrap();
        assert_eq!(
            ios["message"]["apns"]["payload"]["aps"]["category"],
            "flow_like_bot_approval"
        );
        assert_eq!(ios["message"]["apns"]["payload"]["turn_id"], "turn_1");
        assert_eq!(
            ios["message"]["apns"]["payload"]["aps"]["content-available"],
            1
        );
        let native = apns_payload(&input, HashMap::new(), None).unwrap();
        assert_eq!(native["aps"]["content-available"], 1);
        assert_eq!(native["aps"]["category"], "flow_like_bot_approval");
    }

    #[test]
    fn clients_cannot_replace_activity_tokens_through_push_metadata() {
        let key = crate::routes::bots::live_activities::METADATA_KEY;
        let previous = serde_json::json!({ key: [{"token_encrypted": "secret"}] });
        let client = serde_json::json!({ key: [{"token_encrypted": "forged"}], "device": "phone" });
        let registered = registration_metadata(Some(client.clone()), Some(&previous)).unwrap();
        assert_eq!(registered[key], previous[key]);
        assert!(
            registration_metadata(Some(client), None)
                .unwrap()
                .get(key)
                .is_none()
        );
    }

    #[test]
    fn switching_native_scope_discards_previous_activity_subscriptions() {
        let key = crate::routes::bots::live_activities::METADATA_KEY;
        let previous =
            serde_json::json!({"native_scope": "profile-a", key: [{"token_encrypted": "old"}]});
        let next = registration_metadata(
            Some(serde_json::json!({"native_scope": "profile-b"})),
            Some(&previous),
        )
        .unwrap();
        assert!(next.get(key).is_none());
        let same = registration_metadata(
            Some(serde_json::json!({"native_scope": "profile-a"})),
            Some(&previous),
        )
        .unwrap();
        assert_eq!(same[key], previous[key]);
    }

    #[test]
    fn fcm_android_body_includes_android_notification_options() {
        let body = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Android),
            "fcm-token",
            "notification-id",
            &notification_input(),
            None,
        )
        .unwrap();

        let message = message_object(&body);
        let android = message.get("android").expect("android options are present");
        assert_eq!(message.get("token"), Some(&serde_json::json!("fcm-token")));
        assert_eq!(android["notification"]["channel_id"], "target-channel");
        assert_eq!(
            android["notification"]["image"],
            "https://cdn.example.com/image.png"
        );
    }

    #[test]
    fn fcm_ios_body_omits_android_options() {
        let body = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Ios),
            "fcm-token",
            "notification-id",
            &notification_input(),
            None,
        )
        .unwrap();

        let message = message_object(&body);
        assert!(!message.contains_key("android"));
        assert!(message.contains_key("apns"));
        assert!(!message.contains_key("data"));
        assert_eq!(
            message["apns"]["payload"]["link"],
            "flow-like://notification/target-id"
        );
        assert_eq!(message["apns"]["payload"]["app_id"], "app-id");
    }

    #[test]
    fn fcm_desktop_body_omits_mobile_platform_options() {
        let body = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Desktop),
            "fcm-token",
            "notification-id",
            &notification_input(),
            None,
        )
        .unwrap();

        let message = message_object(&body);
        assert!(!message.contains_key("android"));
        assert!(!message.contains_key("apns"));
    }

    #[test]
    fn invalid_argument_payload_errors_do_not_disable_devices() {
        let response = serde_json::json!({"error": {
            "message": "Android message is too big",
            "details": [{"errorCode": "INVALID_ARGUMENT"}],
        }})
        .to_string();
        let FcmOutcome::Permanent(reason) = classify_fcm_error(400, response) else {
            panic!("a payload error must not invalidate a registration");
        };
        assert!(!should_invalidate_target(&reason));
        assert!(matches!(
            classify_fcm_error(
                404,
                r#"{"error":{"details":[{"errorCode":"UNREGISTERED"}]}}"#.to_string()
            ),
            FcmOutcome::InvalidateTarget(_)
        ));
        assert!(should_invalidate_target(
            "[invalid-push-target] FCM error UNREGISTERED"
        ));
    }

    #[test]
    fn image_urls_must_be_public_https_addresses() {
        for rejected in [
            "data:image/png;base64,aaaa",
            "asset://localhost/tmp/test.png",
            "http://asset.localhost/test.png",
            "https://localhost/test.png",
            "https://asset.localhost/test.png",
            "https://device.local/test.png",
            "https://127.0.0.1/test.png",
            "https://10.0.0.1/test.png",
            "https://[::1]/test.png",
            "https://[::ffff:127.0.0.1]/test.png",
            "https://name:password@example.com/test.png",
        ] {
            assert!(!is_push_image_url(rejected), "must reject {rejected}");
        }
        assert!(is_push_image_url(
            "https://cdn.example.com/image.png?signature=abc"
        ));
        assert!(!is_push_image_url(&format!(
            "https://cdn.example.com/{}.png",
            "a".repeat(2048)
        )));
    }

    #[test]
    fn inline_images_never_enter_push_payloads() {
        let mut input = notification_input();
        input.image = None;
        input.icon = Some(format!("data:image/png;base64,{}", "a".repeat(50_000)));
        let target = target(PushNotificationTargetPlatform::Ios);
        let body = fcm_message_body(&push_config(), &target, "token", "id", &input, None).unwrap();
        let encoded = serde_json::to_string(&body).unwrap();
        assert!(!encoded.contains("base64"));
        assert!(body["message"]["data"].get("icon").is_none());
        assert!(body["message"]["apns"].get("fcm_options").is_none());
    }

    #[test]
    fn fcm_ios_image_uses_one_media_url_and_mutable_content() {
        let mut input = notification_input();
        input.icon = input.image.take();
        let body = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Ios),
            "token",
            "id",
            &input,
            None,
        )
        .unwrap();
        assert_eq!(
            body["message"]["apns"]["payload"]["aps"]["mutable-content"],
            1
        );
        assert_eq!(
            body["message"]["apns"]["fcm_options"]["image"],
            "https://cdn.example.com/image.png"
        );
        assert!(body["message"]["notification"].get("image").is_none());
        assert_eq!(
            serde_json::to_string(&body)
                .unwrap()
                .matches("https://cdn.example.com/image.png")
                .count(),
            1
        );
    }

    #[test]
    fn large_optional_content_cannot_exceed_push_limit() {
        let mut input = notification_input();
        input.title = "é".repeat(1000);
        input.description = Some("a".repeat(10_000));
        input.image = Some(format!("https://cdn.example.com/{}.png", "a".repeat(1800)));
        input.link = Some(format!("/{}", "a".repeat(1000)));
        for platform in [
            PushNotificationTargetPlatform::Ios,
            PushNotificationTargetPlatform::Android,
        ] {
            let body = fcm_message_body(
                &push_config(),
                &target(platform),
                "token",
                "id",
                &input,
                None,
            )
            .unwrap();
            assert!(serde_json::to_vec(&body).unwrap().len() <= MAX_PUSH_PAYLOAD_BYTES);
            assert!(
                !body["message"]["notification"]["title"]
                    .as_str()
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(
            fcm_message_body(
                &push_config(),
                &target(PushNotificationTargetPlatform::Ios),
                &"a".repeat(5000),
                "id",
                &input,
                None
            )
            .is_err()
        );
    }

    #[test]
    fn long_routes_are_preserved_or_rejected_explicitly() {
        let mut input = notification_input();
        input.description = Some("preview ".repeat(500));
        input.link = Some(format!(
            "/use?id=app-id&route=/config&value={}",
            "a".repeat(2600)
        ));
        for platform in [
            PushNotificationTargetPlatform::Ios,
            PushNotificationTargetPlatform::Android,
        ] {
            let target = target(platform.clone());
            let body =
                fcm_message_body(&push_config(), &target, "token", "id", &input, None).unwrap();
            let data = if platform == PushNotificationTargetPlatform::Ios {
                &body["message"]["apns"]["payload"]
            } else {
                &body["message"]["data"]
            };
            assert_eq!(data["link"].as_str(), input.link.as_deref());
            assert_eq!(data["app_id"], "app-id");
            assert_eq!(data["source_run_id"], "run-id");
            assert!(serde_json::to_vec(&body).unwrap().len() <= MAX_PUSH_PAYLOAD_BYTES);
        }
        input.link = Some(format!("/use?value={}", "a".repeat(5000)));
        assert!(
            fcm_message_body(
                &push_config(),
                &target(PushNotificationTargetPlatform::Ios),
                "token",
                "id",
                &input,
                None
            )
            .is_err()
        );
        assert!(
            apns_payload(
                &input,
                notification_string_data(
                    "id",
                    &target(PushNotificationTargetPlatform::Ios),
                    &input
                ),
                None
            )
            .is_err()
        );
    }

    #[test]
    fn apns_payload_includes_image_for_native_providers() {
        let input = notification_input();
        let payload = apns_payload(&input, HashMap::new(), None).unwrap();
        assert_eq!(payload["aps"]["mutable-content"], 1);
        assert_eq!(payload["image"], "https://cdn.example.com/image.png");
        assert!(serde_json::to_vec(&payload).unwrap().len() <= MAX_PUSH_PAYLOAD_BYTES);
    }

    fn sender() -> PushSender {
        PushSender {
            name: "Momo".to_string(),
            icon: Some("https://cdn.example.com/app-icon.webp?signature=abc".to_string()),
            thread_id: "app-id".to_string(),
        }
    }

    #[test]
    fn bot_notifications_stack_under_the_bot_on_ios() {
        let mut input = notification_input();
        input.app_id = None;
        input.title = "Researcher".to_string();
        input.link = Some(flow_like_types::bot_notify::chat_link("bot_1"));
        let sender = PushSender {
            name: input.title.clone(),
            icon: None,
            thread_id: flow_like_types::bot_notify::group_key("bot_1"),
        };
        let payload = apns_payload(&input, HashMap::new(), Some(&sender)).unwrap();
        assert_eq!(payload["aps"]["thread-id"], "bot:bot_1");
        assert_eq!(payload["app_name"], "Researcher");
    }

    #[test]
    fn bot_notifications_stack_under_the_bot_on_android() {
        let mut input = notification_input();
        input.app_id = None;
        input.link = Some(flow_like_types::bot_notify::chat_link("bot_1"));
        input.bot_context = Some(flow_like_types::bot_notify::BotNotificationContext {
            bot_id: "bot_1".into(),
            ..Default::default()
        });
        let sender = PushSender {
            name: "Joerg".to_string(),
            icon: Some("https://cdn.example.com/bots/bot_1/look.png?signature=abc".to_string()),
            thread_id: flow_like_types::bot_notify::group_key("bot_1"),
        };
        let android = target(PushNotificationTargetPlatform::Android);
        assert!(presents_sender(&input, &android));
        let body = fcm_message_body(
            &push_config(),
            &android,
            "token",
            "notification",
            &input,
            Some(&sender),
        )
        .unwrap();
        let data = &body["message"]["data"];
        assert_eq!(data["thread_id"], "bot:bot_1");
        assert_eq!(data["app_name"], "Joerg");
        assert_eq!(data["app_icon"], sender.icon.clone().unwrap());

        input.bot_context = None;
        assert!(!presents_sender(&input, &android));
        let system = fcm_message_body(
            &push_config(),
            &android,
            "token",
            "notification",
            &input,
            Some(&sender),
        )
        .unwrap();
        assert!(system["message"]["data"].get("app_name").is_none());
        assert!(presents_sender(
            &input,
            &target(PushNotificationTargetPlatform::Ios)
        ));
    }

    #[test]
    fn app_notifications_name_the_app_as_sender_on_ios() {
        let mut input = notification_input();
        input.image = None;
        let body = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Ios),
            "token",
            "id",
            &input,
            Some(&sender()),
        )
        .unwrap();
        let payload = &body["message"]["apns"]["payload"];
        assert_eq!(payload["app_name"], "Momo");
        assert_eq!(
            payload["app_icon"],
            "https://cdn.example.com/app-icon.webp?signature=abc"
        );
        assert_eq!(payload["aps"]["thread-id"], "app-id");
        assert_eq!(payload["aps"]["mutable-content"], 1);
        assert_eq!(body["message"]["notification"]["title"], "Build finished");

        let native = apns_payload(&input, HashMap::new(), Some(&sender())).unwrap();
        assert_eq!(native["app_name"], "Momo");
        assert_eq!(native["aps"]["thread-id"], "app-id");
    }

    #[test]
    fn notifications_without_a_sender_stay_under_flow_like() {
        let mut input = notification_input();
        input.image = None;
        let body = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Ios),
            "token",
            "id",
            &input,
            None,
        )
        .unwrap();
        let payload = &body["message"]["apns"]["payload"];
        assert!(payload.get("app_name").is_none());
        assert!(payload["aps"].get("thread-id").is_none());
        assert!(payload["aps"].get("mutable-content").is_none());

        input.app_id = None;
        let payload = apns_payload(&input, HashMap::new(), None).unwrap();
        assert!(payload.get("app_name").is_none());

        let android = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Android),
            "token",
            "id",
            &notification_input(),
            Some(&sender()),
        )
        .unwrap();
        assert!(!serde_json::to_string(&android).unwrap().contains("Momo"));
    }

    #[test]
    fn oversized_payloads_drop_media_but_keep_the_sender() {
        let mut input = notification_input();
        input.title = "é".repeat(1000);
        input.description = Some("a".repeat(10_000));
        input.image = Some(format!("https://cdn.example.com/{}.png", "a".repeat(1800)));
        input.link = Some(format!("/{}", "a".repeat(1500)));
        let mut sender = sender();
        sender.name = "名".repeat(200);
        let body = fcm_message_body(
            &push_config(),
            &target(PushNotificationTargetPlatform::Ios),
            "token",
            "id",
            &input,
            Some(&sender),
        )
        .unwrap();
        let payload = &body["message"]["apns"]["payload"];
        assert!(serde_json::to_vec(&body).unwrap().len() <= MAX_PUSH_PAYLOAD_BYTES);
        assert!(payload.get("app_icon").is_none());
        assert!(body["message"]["apns"].get("fcm_options").is_none());
        assert_eq!(payload["aps"]["mutable-content"], 1);
        let name = payload["app_name"].as_str().unwrap();
        assert!(!name.is_empty() && name.len() <= MAX_PUSH_SENDER_NAME_BYTES);
    }

    #[cfg(feature = "aws")]
    #[test]
    fn sns_apple_payloads_include_mutable_image_attachment() {
        let input = notification_input();
        let target = target(PushNotificationTargetPlatform::Ios);
        let payload: serde_json::Value = serde_json::from_str(
            &aws_sns_payload(
                &target,
                &input,
                notification_string_data("id", &target, &input),
                None,
            )
            .unwrap(),
        )
        .unwrap();
        for platform in ["APNS", "APNS_SANDBOX"] {
            let apns: serde_json::Value =
                serde_json::from_str(payload[platform].as_str().unwrap()).unwrap();
            assert_eq!(apns["aps"]["mutable-content"], 1);
            assert_eq!(apns["image"], "https://cdn.example.com/image.png");
        }
    }

    #[cfg(feature = "azure")]
    #[test]
    fn azure_apple_payload_includes_mutable_image_attachment() {
        let payload: serde_json::Value = serde_json::from_str(
            &azure_message_payload(
                &target(PushNotificationTargetPlatform::Ios),
                "id",
                &notification_input(),
                None,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(payload["aps"]["mutable-content"], 1);
        assert_eq!(payload["image"], "https://cdn.example.com/image.png");
    }

    #[test]
    fn delivery_summary_distinguishes_partial_failure_and_no_targets() {
        assert_eq!(
            PushDispatchStatus::from_counts(0, 0),
            PushDispatchStatus::NoTargets
        );
        assert_eq!(
            PushDispatchStatus::from_counts(2, 0),
            PushDispatchStatus::Accepted
        );
        assert_eq!(
            PushDispatchStatus::from_counts(0, 2),
            PushDispatchStatus::Failed
        );
        assert_eq!(
            PushDispatchStatus::from_counts(1, 1),
            PushDispatchStatus::Partial
        );
        assert!(!PushDispatchStatus::Partial.is_success());
        assert!(!PushDispatchStatus::Failed.is_success());
        assert!(!PushDispatchStatus::Deduplicated.is_success());
        assert!(PushDispatchStatus::Disabled.is_success());
        assert!(PushDispatchStatus::NoTargets.is_success());
    }
}
