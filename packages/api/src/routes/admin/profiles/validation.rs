use crate::error::ApiError;
use flow_like::profile::{Profile, TemplateBot};
use flow_like_types::{
    bot::{BotCapability, BotLocation, BotModelPolicy},
    create_id,
    data_classification::DataSensitivity,
};
use serde_json::Value;
use std::collections::HashSet;

const MAX_THEME_BYTES: usize = 32 * 1024;
const MAX_TEMPLATE_BOTS: usize = 20;
const MAX_BOT_APPEARANCE_BYTES: usize = 16 * 1024;
const MAX_BOT_APPS: usize = 200;

pub(super) fn validate_template_id(id: &str) -> Result<(), ApiError> {
    if id.is_empty()
        || id.len() > 200
        || matches!(id, "main" | "media")
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    {
        return Err(ApiError::bad_request(
            "Template IDs must contain 1 to 200 letters, numbers, dots, underscores or hyphens; main and media are reserved.",
        ));
    }
    Ok(())
}

fn validate_text(
    value: &str,
    label: &str,
    limit: usize,
    allow_empty: bool,
) -> Result<(), ApiError> {
    if (!allow_empty && value.trim().is_empty())
        || value.chars().count() > limit
        || value.contains('\0')
    {
        return Err(ApiError::bad_request(format!(
            "{label} must {}contain at most {limit} characters.",
            if allow_empty { "" } else { "be nonempty and " },
        )));
    }
    Ok(())
}

fn normalize_media(value: &mut Option<String>, label: &str) -> Result<(), ApiError> {
    let Some(text) = value else {
        return Ok(());
    };
    *text = text.trim().to_string();
    if text.is_empty() {
        *value = None;
        return Ok(());
    }
    validate_text(text, label, 2048, false)?;
    let valid = reqwest::Url::parse(text).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    });
    if !valid || text.chars().any(char::is_control) {
        return Err(ApiError::bad_request(format!(
            "{label} must be an HTTP or HTTPS image URL without credentials."
        )));
    }
    Ok(())
}

fn normalize_list(
    values: &mut Vec<String>,
    label: &str,
    count: usize,
    length: usize,
) -> Result<(), ApiError> {
    if values.len() > count {
        return Err(ApiError::bad_request(format!(
            "{label} can contain at most {count} items."
        )));
    }
    let mut seen = HashSet::new();
    for value in values.iter_mut() {
        *value = value.trim().to_string();
        validate_text(value, label, length, false)?;
    }
    values.retain(|value| seen.insert(value.clone()));
    Ok(())
}

pub(super) fn prepare_template(profile_id: &str, profile: &mut Profile) -> Result<(), ApiError> {
    validate_template_id(profile_id)?;
    if serde_json::to_vec(profile)?.len() > 256 * 1024 {
        return Err(ApiError::bad_request(
            "A profile template must be at most 256 KiB.",
        ));
    }
    profile.id = profile_id.to_string();
    profile.name = profile.name.trim().to_string();
    validate_text(&profile.name, "Template name", 120, false)?;
    if let Some(description) = &profile.description {
        validate_text(description, "Description", 10_000, true)?;
    }
    normalize_media(&mut profile.icon, "Icon")?;
    normalize_media(&mut profile.thumbnail, "Cover image")?;
    profile.hub = profile.hub.trim().to_string();
    validate_text(&profile.hub, "Hub", 2048, true)?;
    normalize_list(&mut profile.hubs, "Additional hubs", 50, 2048)?;
    normalize_list(&mut profile.bits, "Model references", 500, 2048)?;
    normalize_list(&mut profile.tags, "Tags", 50, 120)?;
    normalize_list(&mut profile.interests, "Interests", 50, 120)?;
    if let Some(apps) = &mut profile.apps {
        if apps.len() > 500 {
            return Err(ApiError::bad_request(
                "A template can contain at most 500 apps.",
            ));
        }
        for app in apps.iter_mut() {
            app.app_id = app.app_id.trim().to_string();
            validate_text(&app.app_id, "App ID", 200, false)?;
        }
        let mut seen = HashSet::new();
        apps.retain(|app| seen.insert(app.app_id.clone()));
    }
    if let Some(theme) = &profile.theme {
        if !theme.is_object() {
            return Err(ApiError::bad_request("Theme must be a JSON object."));
        }
        if serde_json::to_vec(theme)?.len() > MAX_THEME_BYTES {
            return Err(ApiError::bad_request("Theme must be at most 32 KiB."));
        }
    }
    let template_app_ids: Option<HashSet<String>> = profile
        .apps
        .as_ref()
        .map(|apps| apps.iter().map(|app| app.app_id.clone()).collect());
    normalize_template_bots(&mut profile.template_bots, template_app_ids.as_ref())?;
    if profile.home_layout.is_some() {
        return Err(ApiError::bad_request(
            "Publish a template's home layout through the Home defaults editor.",
        ));
    }
    profile.home_default_id = Some(profile_id.to_string());
    Ok(())
}

fn normalize_optional_text(
    value: &mut Option<String>,
    label: &str,
    limit: usize,
) -> Result<(), ApiError> {
    let Some(text) = value else {
        return Ok(());
    };
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        *value = None;
        return Ok(());
    }
    validate_text(&trimmed, label, limit, false)?;
    *text = trimmed;
    Ok(())
}

fn normalize_template_bots(
    bots: &mut [TemplateBot],
    template_app_ids: Option<&HashSet<String>>,
) -> Result<(), ApiError> {
    if bots.len() > MAX_TEMPLATE_BOTS {
        return Err(ApiError::bad_request(format!(
            "A profile template can include at most {MAX_TEMPLATE_BOTS} bots."
        )));
    }
    let mut seen_ids = HashSet::new();
    for bot in bots.iter_mut() {
        bot.id = bot.id.trim().to_string();
        if bot.id.is_empty() || !seen_ids.insert(bot.id.clone()) {
            let mut next = create_id();
            while !seen_ids.insert(next.clone()) {
                next = create_id();
            }
            bot.id = next;
        }
        validate_text(&bot.id, "Bot ID", 128, false)?;
        bot.name = bot.name.trim().to_string();
        validate_text(&bot.name, "Bot name", 64, false)?;
        normalize_optional_text(&mut bot.description, "Bot description", 2_000)?;
        normalize_optional_text(&mut bot.instructions, "Bot instructions", 8_000)?;
        normalize_optional_text(&mut bot.preset_id, "Bot preset ID", 128)?;
        normalize_optional_text(&mut bot.embedding_model, "Bot embedding model", 256)?;
        normalize_optional_text(&mut bot.stt_model, "Bot speech-to-text model", 256)?;
        normalize_optional_text(&mut bot.tts_model, "Bot text-to-speech model", 256)?;
        normalize_optional_text(&mut bot.image_model, "Bot image model", 256)?;
        normalize_optional_text(&mut bot.vision_model, "Bot vision model", 256)?;
        normalize_optional_text(&mut bot.subtask_model, "Bot sub-task model", 256)?;

        if !bot.appearance.is_object()
            || bot
                .appearance
                .get("kind")
                .and_then(Value::as_str)
                .is_none_or(|kind| kind.trim().is_empty())
        {
            return Err(ApiError::bad_request(
                "Bot appearance must be an object with a non-empty 'kind'.",
            ));
        }
        if serde_json::to_vec(&bot.appearance)?.len() > MAX_BOT_APPEARANCE_BYTES {
            return Err(ApiError::bad_request(
                "Bot appearance must be at most 16 KiB.",
            ));
        }

        if let Some(model) = &bot.model {
            let policy: BotModelPolicy = serde_json::from_value(model.clone())
                .map_err(|_| ApiError::bad_request("Bot model policy is invalid."))?;
            if let Some(primary) = &policy.primary {
                validate_text(primary, "Bot primary model", 256, false)?;
            }
            if policy.fallbacks.len() > 3 {
                return Err(ApiError::bad_request(
                    "Bot model policy can have at most 3 fallbacks.",
                ));
            }
            for fallback in &policy.fallbacks {
                validate_text(fallback, "Bot fallback model", 256, false)?;
            }
        }

        if let Some(classification) = &bot.classification {
            let _: DataSensitivity = serde_json::from_value(classification.clone())
                .map_err(|_| ApiError::bad_request("Bot classification is invalid."))?;
        }

        let location = match bot
            .location
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None | Some("server") => {
                bot.location = Some("server".to_string());
                BotLocation::Server
            }
            Some("desktop") => {
                bot.location = Some("desktop".to_string());
                BotLocation::Desktop
            }
            Some("device") => {
                return Err(ApiError::bad_request(
                    "Starter profile bots cannot target a specific managed device.",
                ));
            }
            Some(_) => {
                return Err(ApiError::bad_request(
                    "Starter profile bot location must be 'server' or 'desktop'.",
                ));
            }
        };

        let mut normalized_caps = Vec::new();
        let mut seen_caps = HashSet::new();
        for raw_cap in &bot.capabilities {
            let cap = BotCapability::parse(raw_cap).ok_or_else(|| {
                ApiError::bad_request(format!("Unknown bot capability '{raw_cap}'."))
            })?;
            if cap.is_fixed() {
                return Err(ApiError::bad_request(format!(
                    "Starter profile bots cannot include fixed capability '{}'.",
                    cap.as_str()
                )));
            }
            if location == BotLocation::Server && cap.requires_local_host() {
                return Err(ApiError::bad_request(format!(
                    "Server starter bot '{}' cannot include desktop-only capability '{}'.",
                    bot.name,
                    cap.as_str()
                )));
            }
            let canonical = cap.as_str().to_string();
            if seen_caps.insert(canonical.clone()) {
                normalized_caps.push(canonical);
            }
        }
        bot.capabilities = normalized_caps;

        normalize_list(&mut bot.app_ids, "Bot app IDs", MAX_BOT_APPS, 200)?;
        if let Some(template_app_ids) = template_app_ids {
            bot.app_ids
                .retain(|app_id| template_app_ids.contains(app_id));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starter() -> Profile {
        Profile {
            name: "Developer".to_string(),
            ..Profile::default()
        }
    }

    #[test]
    fn request_path_controls_new_template_id_and_default_lineage() {
        let mut profile = starter();
        profile.id = "body-id".to_string();
        profile.home_default_id = Some("another-default".to_string());
        prepare_template("requested-id", &mut profile).unwrap();
        assert_eq!(profile.id, "requested-id");
        assert_eq!(profile.home_default_id.as_deref(), Some("requested-id"));
    }

    #[test]
    fn template_fields_are_trimmed_deduplicated_and_media_can_be_cleared() {
        let mut profile = starter();
        profile.name = " Developer ".to_string();
        profile.bits = vec![
            " https://hub.example:model ".to_string(),
            "https://hub.example:model".to_string(),
        ];
        profile.icon = Some(" ".to_string());
        profile.apps = Some(vec![
            flow_like::profile::ProfileApp::new(" starter-app ".to_string()),
            flow_like::profile::ProfileApp::new("starter-app".to_string()),
        ]);
        prepare_template("starter", &mut profile).unwrap();
        assert_eq!(profile.name, "Developer");
        assert_eq!(profile.bits, vec!["https://hub.example:model"]);
        assert!(profile.icon.is_none());
        assert_eq!(profile.apps.unwrap().len(), 1);
    }

    #[test]
    fn reserved_ids_invalid_images_and_out_of_bounds_content_are_rejected() {
        for id in ["main", "media", "", "path/id", "id?query"] {
            assert!(prepare_template(id, &mut starter()).is_err());
        }
        for icon in [
            "javascript:alert(1)",
            "data:image/png;base64,abc",
            "https://user:password@host/image.webp",
        ] {
            let mut profile = starter();
            profile.icon = Some(icon.to_string());
            assert!(prepare_template("starter", &mut profile).is_err());
        }
        let mut profile = starter();
        profile.name = "x".repeat(121);
        assert!(prepare_template("starter", &mut profile).is_err());
        profile.name = "Developer".to_string();
        profile.bits = vec!["model".to_string(); 501];
        assert!(prepare_template("starter", &mut profile).is_err());
    }

    #[test]
    fn template_writes_cannot_publish_home_layouts_or_oversized_theme_json() {
        let mut profile = starter();
        profile.home_layout = Some(serde_json::json!({ "version": 1, "widgets": [] }));
        assert!(prepare_template("starter", &mut profile).is_err());
        profile.home_layout = None;
        profile.theme = Some(serde_json::json!(["not-an-object"]));
        assert!(prepare_template("starter", &mut profile).is_err());
        profile.theme = Some(serde_json::json!({ "content": "x".repeat(40 * 1024) }));
        assert!(prepare_template("starter", &mut profile).is_err());
    }

    #[test]
    fn template_bots_are_validated_and_server_bots_reject_local_only_or_fixed_capabilities() {
        use flow_like::profile::TemplateBot;

        let valid_bot = TemplateBot {
            id: " ".to_string(),
            name: " Research Bot ".to_string(),
            description: Some("  Helps team  ".to_string()),
            instructions: Some("Be concise".to_string()),
            appearance: serde_json::json!({ "kind": "pip" }),
            preset_id: None,
            model: Some(serde_json::json!({ "primary": "model-1", "fallbacks": ["model-2"] })),
            embedding_model: None,
            stt_model: None,
            tts_model: None,
            image_model: None,
            vision_model: None,
            subtask_model: None,
            classification: None,
            capabilities: vec![
                "profile_apps".to_string(),
                "internet".to_string(),
                "internet".to_string(),
            ],
            location: None,
            app_ids: vec![
                " app-1 ".to_string(),
                "app-1".to_string(),
                "not-in-template".to_string(),
            ],
            others_can_invite: false,
        };

        let mut profile = starter();
        profile.apps = Some(vec![flow_like::profile::ProfileApp::new(
            "app-1".to_string(),
        )]);
        profile.template_bots = vec![valid_bot.clone()];
        prepare_template("starter", &mut profile).unwrap();
        let normalized = &profile.template_bots[0];
        assert!(!normalized.id.is_empty());
        assert_eq!(normalized.name, "Research Bot");
        assert_eq!(normalized.description.as_deref(), Some("Helps team"));
        assert_eq!(normalized.location.as_deref(), Some("server"));
        assert_eq!(normalized.capabilities, vec!["profile_apps", "internet"]);
        assert_eq!(normalized.app_ids, vec!["app-1"]);

        // Reject fixed capability flowpilot
        let mut with_flowpilot = starter();
        let mut bad_bot = valid_bot.clone();
        bad_bot.capabilities = vec!["flowpilot".to_string()];
        with_flowpilot.template_bots = vec![bad_bot];
        assert!(prepare_template("starter", &mut with_flowpilot).is_err());

        // Reject desktop-only capability on server bot
        let mut with_computer_use = starter();
        let mut bad_bot = valid_bot.clone();
        bad_bot.capabilities = vec!["computer_use".to_string()];
        with_computer_use.template_bots = vec![bad_bot];
        assert!(prepare_template("starter", &mut with_computer_use).is_err());

        // Allow desktop-only capability when location is explicitly desktop
        let mut desktop_bot = valid_bot;
        desktop_bot.location = Some("desktop".to_string());
        desktop_bot.capabilities = vec!["computer_use".to_string()];
        let mut with_desktop = starter();
        with_desktop.template_bots = vec![desktop_bot];
        assert!(prepare_template("starter", &mut with_desktop).is_ok());
    }
}
