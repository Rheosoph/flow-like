use crate::entity::profile;
use flow_like_types::{Value, create_id};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ConnectionTrait, DbErr};
use serde_json::json;

/// Inserts a new account's starter profile, pointed at this hub (`domain`, as the
/// platform config names it).
pub async fn create_default_profile<C: ConnectionTrait>(
    db: &C,
    user_id: &str,
    domain: &str,
) -> Result<profile::Model, DbErr> {
    let default_hub = if domain.is_empty() {
        "api.flow-like.com".to_string()
    } else {
        domain.to_string()
    };

    let new_profile = profile::ActiveModel {
        id: Set(create_id()),
        user_id: Set(user_id.to_string()),
        name: Set("Default Profile".to_string()),
        description: Set(Some("Your default profile".to_string())),
        interests: Set(Some(Default::default())),
        tags: Set(Some(Default::default())),
        theme: Set(None),
        bit_ids: Set(Some(Default::default())),
        apps: Set(Some(Value::Array(vec![]))),
        settings: Set(Some(json!({
            "connection_mode": "simplebezier"
        }))),
        hub: Set(default_hub.clone()),
        hubs: Set(Some(vec![default_hub].into())),
        created_at: Set(chrono::Utc::now().fixed_offset()),
        updated_at: Set(chrono::Utc::now().fixed_offset()),
        ..Default::default()
    };

    new_profile.insert(db).await
}
