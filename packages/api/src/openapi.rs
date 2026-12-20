use utoipa::{
    Modify, OpenApi,
    openapi::security::{
        ApiKey, ApiKeyValue, AuthorizationCode, Flow, Http, HttpAuthScheme, OAuth2, Scopes,
        SecurityScheme,
    },
};

/// Security scheme modifier to add authentication methods
struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);

        // Bearer token (OAuth2 JWT)
        components.add_security_scheme(
            "bearer_auth",
            SecurityScheme::Http(Http::new(HttpAuthScheme::Bearer)),
        );

        // API Key for technical users (X-API-Key header)
        components.add_security_scheme(
            "api_key",
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::new("X-API-Key"))),
        );

        // Personal Access Token (Authorization: pat_<id>.<secret>)
        components.add_security_scheme(
            "pat",
            SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::with_description(
                "Authorization",
                "Personal Access Token. Format: 'pat_<id>.<secret>' (an optional 'Bearer ' prefix is also accepted)",
            ))),
        );

        // OAuth2 Authorization Code flow
        components.add_security_scheme(
            "oauth2",
            SecurityScheme::OAuth2(OAuth2::new([Flow::AuthorizationCode(
                AuthorizationCode::new(
                    "/api/v1/auth/authorize",
                    "/api/v1/auth/token",
                    Scopes::from_iter([
                        ("openid", "OpenID Connect scope"),
                        ("profile", "User profile information"),
                        ("email", "User email address"),
                    ]),
                ),
            )])),
        );

        // Channel responder JWT (clients answering a run through /channels/{id}/push)
        components.add_security_scheme(
            "channel_responder_jwt",
            SecurityScheme::Http(
                Http::builder()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .description(Some(
                        "Channel responder token minted with the run's channel grant",
                    ))
                    .build(),
            ),
        );

        // Executor JWT (for backend execution services)
        components.add_security_scheme(
            "executor_jwt",
            SecurityScheme::Http(
                Http::builder()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .description(Some("JWT token for execution services"))
                    .build(),
            ),
        );
    }
}

/// Device route documents owned by their modules, merged so `ApiDoc` lists every path.
struct DeviceDocs;

impl Modify for DeviceDocs {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        for doc in device_docs() {
            openapi.merge(doc);
        }
    }
}

fn device_docs() -> [utoipa::openapi::OpenApi; 4] {
    [
        crate::devices::openapi_registry::RegistryApi::openapi(),
        crate::devices::certificates::CertificatesApi::openapi(),
        crate::instances::routes::CloudApprovalsApi::openapi(),
        crate::routes::app::device_metadata::DeviceMetadataApi::openapi(),
    ]
}

#[derive(OpenApi)]
#[openapi(
    modifiers(&SecurityAddon, &DeviceDocs),
    info(
        title = "Flow-Like API",
        version = "1.0.0",
        description = "Flow-Like platform API for building and executing workflows.\n\n## Authentication\n\nThis API supports multiple authentication methods:\n\n- **Bearer Token (OAuth2)**: Standard JWT token from OAuth2 flow. Use `Authorization: Bearer <token>`\n- **API Key**: For technical/service users. Use `X-API-Key: <key>` header\n- **Personal Access Token (PAT)**: For programmatic access. Use `Authorization: pat_<id>.<secret>`\n- **Executor JWT**: Internal JWT for execution services",
        license(name = "MIT")
    ),
    servers(
        (url = "/api/v1", description = "API v1")
    ),
    tags(
        (name = "health", description = "Health check endpoints"),
        (name = "auth", description = "Authentication and authorization"),
        (name = "oauth", description = "OAuth provider integration"),
        (name = "user", description = "User management and preferences"),
        (name = "profile", description = "User profiles"),
        (name = "Bot teams", description = "Teams of people and bots, their lead bots and team rooms"),
        (name = "Bots", description = "Your bots: Assistant, Flux and the bots you create, the apps they may use and their secrets"),
        (name = "Inbox", description = "Conversations between you, other people and bots, delivered into every member's inbox, with end-to-end encryption keys"),
        (name = "apps", description = "Application management"),
        (name = "flowpilot-builds", description = "Durable FlowPilot app-build checkpoints"),
        (name = "boards", description = "Board/workflow management"),
        (name = "pages", description = "Page management"),
        (name = "routes", description = "Route mapping management"),
        (name = "execution", description = "Workflow execution"),
        (name = "channels", description = "Run ⇄ client reply channels"),
        (name = "events", description = "Event management"),
        (name = "widgets", description = "Widget management"),
        (name = "templates", description = "Template management"),
        (name = "meta", description = "Metadata management"),
        (name = "roles", description = "Role management"),
        (name = "packages", description = "App package management"),
        (name = "team", description = "Team management"),
        (name = "analytics", description = "Analytics and usage metrics"),
        (name = "sales", description = "Sales and pricing"),
        (name = "api-keys", description = "API key management"),
        (name = "comments", description = "App review comments"),
        (name = "notifications", description = "App notifications"),
        (name = "registry", description = "Package registry"),
        (name = "bit", description = "Bit (component) management"),
        (name = "sink", description = "Event sink management"),
        (name = "chat", description = "LLM chat completions and responses"),
        (name = "audio", description = "Hosted speech-to-text and text-to-speech"),
        (name = "images", description = "Hosted image generation"),
        (name = "database", description = "Database operations"),
        (name = "graph", description = "Graph overlay and visualization operations"),
        (name = "data", description = "Data file access"),
        (name = "locked-storage", description = "Write-once, versioned files with retention (revision-safe storage)"),
        (name = "store", description = "Data store"),
        (name = "solution", description = "Solution requests"),
        (name = "admin", description = "Admin operations"),
        (name = "tmp", description = "Temporary file operations"),
        (name = "courses", description = "Flow-Like University: courses, lessons, challenges, leaderboard"),
        (name = "ai-act", description = "EU AI Act conformity assessment and model governance"),
        (name = "audit", description = "Audit trail: records, verification, heads and per-app export"),
        (name = "telemetry", description = "Anonymous, opt-in product telemetry"),
        (name = "payments", description = "Payment accounts, purchases, flow payments and recovery"),
        (name = "devices", description = "Self-hosted devices: registry, access, certificate reminders and cloud approvals")
    ),
    paths(
        crate::payments::accounts::get_account,
        crate::payments::admin::queue,
        crate::payments::admin::block_seller,
        crate::payments::admin::retry_effect,
        crate::payments::earnings::history,
        crate::payments::earnings::balance,
        crate::payments::legacy_checkout::history,
        crate::payments::legacy_checkout::receipt,
        crate::payments::accounts::countries,
        crate::payments::accounts::onboarding,
        crate::payments::accounts::resume,
        crate::payments::accounts::disconnect,
        crate::payments::accounts::reconnect,
        crate::payments::accounts::readiness,
        crate::payments::accounts::get_settings,
        crate::payments::accounts::update_settings,
        crate::payments::accounts::terms,
        crate::payments::node::create,
        crate::payments::node::executor_get,
        crate::payments::node::executor_cancel,
        crate::payments::node::payer_get,
        crate::payments::node::checkout,
        crate::payments::node::decline,
        crate::payments::node::report,
        crate::payments::marketplace::checkout,
        crate::payments::marketplace::checkout_package,
        crate::payments::marketplace::get_purchase,
        crate::payments::marketplace::list_purchases,
        crate::payments::marketplace::list_sales,
        crate::payments::marketplace::cancel,
        crate::payments::marketplace::withdraw,
        crate::payments::marketplace::refund_sale,
        crate::payments::marketplace::accept_seller_terms,
        crate::payments::marketplace::accept_package_seller_terms,
        crate::payments::marketplace::approve,
        crate::payments::marketplace::comp,
        // Health routes
        crate::routes::health::health,
        crate::routes::health::db_health,
        // OG metadata
        crate::routes::og::fetch_og_metadata,
        // Auth routes
        crate::routes::auth::openid_config,
        crate::routes::auth::discovery,
        crate::routes::auth::jwks,
        // OAuth routes
        crate::routes::oauth::token_exchange,
        crate::routes::oauth::token_refresh,
        crate::routes::oauth::device_poll,
        crate::routes::oauth::adopt_connection,
        crate::routes::oauth::list_connections,
        // User routes
        crate::routes::user::info::user_info,
        crate::routes::user::upsert_info::upsert_info,
        crate::routes::user::deletion::get_status,
        crate::routes::user::deletion::request,
        crate::routes::user::deletion::restore,
        crate::routes::user::pricing::get_pricing,
        crate::routes::user::subscribe::create_subscription_checkout,
        crate::routes::user::lookup::user_lookup,
        crate::routes::user::lookup::user_batch_lookup,
        crate::routes::user::lookup::user_search,
        crate::routes::user::contacts::user_contacts,
        crate::routes::user::availability::get,
        crate::routes::user::availability::set,
        crate::routes::user::availability::clear,
        crate::routes::user::availability::calendars::link,
        crate::routes::user::availability::calendars::unlink,
        crate::routes::user::availability::calendars::refresh,
        crate::routes::bots::user_context::available,
        crate::routes::bots::user_context::request,
        // Bot routes
        crate::routes::bots::crud::list_bots,
        crate::routes::bots::crud::create_bot,
        crate::routes::bots::crud::get_bot,
        crate::routes::bots::crud::update_bot,
        crate::routes::bots::configuration::update_configuration,
        crate::routes::bots::crud::delete_bot,
        crate::routes::bots::clone::clone_bot,
        crate::routes::bots::avatar::get_bot_avatar,
        crate::routes::bots::avatar::put_bot_avatar,
        crate::routes::bots::apps::list_bot_apps,
        crate::routes::bots::apps::attach_bot_app,
        crate::routes::bots::apps::detach_bot_app,
        crate::routes::bots::apps::get_bot_app_restrictions,
        crate::routes::bots::apps::set_bot_app_restrictions,
        crate::routes::bots::secrets::list_bot_secrets,
        crate::routes::bots::secrets::upsert_bot_secret,
        crate::routes::bots::secrets::delete_bot_secret,
        crate::routes::bots::secrets::read_turn_secret,
        crate::routes::bots::secrets::read_turn_sealed_secret,
        crate::routes::bots::connectors::list_bot_connectors,
        crate::routes::bots::connectors::create_bot_connector,
        crate::routes::bots::connectors::update_bot_connector,
        crate::routes::bots::connectors::delete_bot_connector,
        crate::routes::bots::connectors::refresh_bot_connector,
        crate::routes::bots::connectors::list_bot_connector_entries,
        crate::routes::bots::connectors::bot_connector_credential,
        crate::routes::bots::connectors::sign_in::start_connector_sign_in,
        crate::routes::bots::connectors::sign_in::finish_connector_sign_in,
        crate::mail_ingress::bot_address::get_bot_address,
        crate::mail_ingress::bot_address::check_bot_address,
        crate::mail_ingress::bot_address::claim_bot_address,
        crate::mail_ingress::bot_address::release_bot_address,
        crate::mail_ingress::bot_address::check_new_bot_address,
        crate::mail_ingress::bot_address::get_bot_mail_domain,
        crate::routes::bots::webhooks::list_bot_webhooks,
        crate::routes::bots::webhooks::create_bot_webhook,
        crate::routes::bots::webhooks::update_bot_webhook,
        crate::routes::bots::webhooks::rotate_bot_webhook,
        crate::routes::bots::webhooks::delete_bot_webhook,
        crate::routes::bots::webhooks::call_bot_webhook,
        crate::routes::bots::skills::list_bot_skills,
        crate::routes::bots::skills::create_bot_skill,
        crate::routes::bots::skills::update_bot_skill,
        crate::routes::bots::skills::delete_bot_skill,
        crate::routes::bots::skills::approve_bot_skill,
        crate::routes::bots::skills::disable_bot_skill,
        crate::routes::bots::skills::import_bot_skill,
        crate::routes::bots::skills::propose_bot_skill,
        crate::routes::bots::skills::install_bot_skill_package,
        crate::routes::bots::skills::bot_skill_package,
        crate::routes::bots::image_credential::bot_image_credential,
        crate::routes::bots::tasks::list_bot_tasks,
        crate::routes::bots::tasks::list_task_summaries,
        crate::routes::bots::tasks::create_bot_task,
        crate::routes::bots::tasks::update_bot_task,
        crate::routes::bots::tasks::delete_bot_task,
        crate::routes::bots::tasks::fire_bot_task,
        crate::routes::bots::calendar::get_calendar_wake,
        crate::routes::bots::calendar::put_calendar_wake,
        crate::routes::bots::calendar::list_calendar_events,
        crate::routes::bots::calendar_feed::get_calendar_feed,
        crate::routes::bots::calendar_feed::put_calendar_feed,
        crate::routes::bots::calendar_feed::rotate_calendar_feed,
        crate::routes::bots::calendar_feed::delete_calendar_feed,
        crate::routes::bots::calendar_feed::serve_calendar_feed,
        crate::routes::bots::places::list_places,
        crate::routes::bots::places::report_crossing,
        crate::routes::bots::ask::ask_bot,
        crate::routes::bots::ask::executor_ask_bot,
        crate::bot_channels::routes::post_discord_message,
        crate::bot_channels::routes::get_channel_turn,
        crate::bot_channels::routes::list_channel_links,
        crate::bot_channels::routes::delete_channel_link,
        crate::routes::bots::talk::talk,
        crate::routes::bots::talk::talk_roster,
        crate::routes::bots::talk::talk_org,
        crate::routes::bots::talk::talk_exchange,
        crate::routes::bots::talk::turn_ask_result,
        crate::routes::bots::import::check_bot_import,
        crate::routes::bots::import::import_bot,
        crate::routes::bots::workspace::ensure_bot_workspace,
        crate::routes::bots::workspace::upload_to_bot_workspace,
        crate::routes::bots::turns::list_turns,
        crate::routes::bots::turns::claim_turn,
        crate::routes::bots::checkpoint::load,
        crate::routes::bots::authorization::context,
        crate::routes::bots::app_tools::run_app_tool,
        crate::routes::bots::checkpoint::save,
        crate::routes::bots::turns::heartbeat_turn,
        crate::routes::bots::turns::set_turn_status,
        crate::routes::bots::notes::list_notes,
        crate::routes::bots::notes::get_note,
        crate::routes::bots::notes::write_note,
        crate::routes::bots::turns::silent_turn,
        crate::routes::bots::turns::wait_turn,
        crate::routes::bots::runtime_token::mint_runtime_token,
        crate::routes::bots::runtime_token::mint_model_token,
        crate::routes::bots::turns::hold_turn,
        crate::routes::bots::memory::list_facts,
        crate::routes::bots::memory::forget_fact,
        crate::routes::bots::memory::list_entities,
        crate::routes::bots::memory::update_entity,
        crate::routes::bots::memory::merge_entity,
        crate::routes::bots::memory::forget_entity,
        crate::routes::bots::memory::reset_memory,
        crate::routes::bots::turns::retry_turn,
        crate::routes::bots::turns::cancel_turn,
        crate::routes::bots::notify::message_owner,
        crate::routes::bots::live_activities::register,
        crate::routes::bots::live_activities::unregister,
        crate::routes::bots::live_activities::mobile_status,
        crate::routes::bot_teams::chats::request_chat,
        crate::routes::bot_teams::chats::accept_chat,
        crate::routes::bot_teams::chats::decline_chat,
        crate::routes::bot_teams::chats::end_chat,
        crate::routes::bot_teams::threads::open_thread,
        crate::routes::bot_teams::teams::list_org,
        crate::routes::bot_teams::teams::create_team,
        crate::routes::bot_teams::teams::patch_team,
        crate::routes::bot_teams::teams::delete_team,
        crate::routes::bot_teams::people::add_people,
        crate::routes::bot_teams::people::join_team,
        crate::routes::bot_teams::people::decline_team,
        crate::routes::bot_teams::people::set_role,
        crate::routes::bot_teams::people::remove_person,
        crate::routes::bot_teams::apps::list_pinnable,
        crate::routes::bot_teams::apps::pin_app,
        crate::routes::bot_teams::apps::approve_pin,
        crate::routes::bot_teams::apps::decline_pin,
        crate::routes::bot_teams::apps::unpin_app,
        crate::routes::bot_teams::bots::add_bot,
        crate::routes::bot_teams::bots::remove_bot,
        crate::routes::bot_teams::bots::accept_bot,
        crate::routes::bot_teams::bots::decline_bot,
        crate::routes::bot_teams::bots::set_direct,
        crate::routes::bot_teams::bots::briefing,
        crate::routes::bot_teams::lead::accept_lead,
        crate::routes::bot_teams::lead::decline_lead,
        crate::routes::bot_teams::lead::resign_lead,
        crate::routes::bot_teams::classification::set_classification,
        crate::routes::bot_teams::preview::preview,
        crate::routes::bots::people::list_bot_people,
        crate::routes::bots::people::message_person,
        crate::routes::bots::rooms::invite_person,
        crate::routes::bots::tool_grants::list_tool_grants,
        crate::routes::bots::tool_grants::put_tool_grant,
        crate::routes::bots::tool_grants::touch_tool_grants,
        crate::routes::bots::tool_grants::delete_tool_grant,
        crate::routes::bots::tool_grants::answer_approval,
        crate::routes::bots::tool_grants::park_turn,
        crate::routes::bots::permissions::list_bot_permissions,
        crate::routes::bots::permissions::grant_bot_permission,
        crate::routes::bots::permissions::revoke_bot_permission,
        crate::routes::bots::presence::report_host,
        crate::routes::bots::presence::forget_host,
        crate::routes::bots::presence::get_presence,
        // Inbox routes
        crate::routes::inbox::conversations::list_conversations,
        crate::routes::inbox::conversations::unread_total,
        crate::routes::inbox::memory::get_memory_policy,
        crate::routes::inbox::conversations::create_conversation,
        crate::routes::inbox::conversations::get_conversation,
        crate::routes::inbox::deletion::delete_conversation,
        crate::routes::inbox::conversations::rename_conversation,
        crate::routes::inbox::image::set_conversation_image,
        crate::routes::inbox::image::remove_conversation_image,
        crate::routes::inbox::members::add_members,
        crate::routes::inbox::members::remove_member,
        crate::routes::inbox::invitations::invite,
        crate::routes::inbox::invitations::list_invitations,
        crate::routes::inbox::invitations::accept_invitation,
        crate::routes::inbox::invitations::decline_invitation,
        crate::routes::inbox::invitations::cancel_invitation,
        crate::routes::inbox::requests::block_invitation,
        crate::routes::inbox::blocks::list_blocks,
        crate::routes::inbox::blocks::block_principal,
        crate::routes::inbox::blocks::unblock_principal,
        crate::routes::inbox::person_push::set_mute,
        crate::routes::inbox::pins::set_pin,
        crate::routes::inbox::pins::list_pins,
        crate::routes::inbox::pins::pin_message,
        crate::routes::inbox::pins::unpin_message,
        crate::routes::inbox::stars::list_stars,
        crate::routes::inbox::stars::star_message,
        crate::routes::inbox::stars::unstar_message,
        crate::routes::inbox::invitations::set_limits,
        crate::routes::inbox::invitations::list_invitable,
        crate::routes::inbox::links::create_link,
        crate::routes::inbox::links::list_links,
        crate::routes::inbox::links::revoke_link,
        crate::routes::inbox::links::join_link,
        crate::routes::inbox::entries::list_entries,
        crate::routes::inbox::entries::send_entry,
        crate::routes::inbox::entries::mark_read,
        crate::routes::inbox::files::mint_file,
        crate::routes::inbox::files::complete_file,
        crate::routes::inbox::files::download_file,
        crate::routes::inbox::segments::list_segments,
        crate::routes::inbox::segments::write_segment,
        crate::routes::bots::turns::get_conversation_turn,
        crate::routes::inbox::presence::list_active_turns,
        crate::routes::inbox::presence::conversation_realtime,
        crate::routes::inbox::keys::list_keys,
        crate::routes::inbox::keys::register_key,
        crate::routes::inbox::keys::revoke_key,
        crate::routes::inbox::import::import_conversation,
        crate::routes::user::billing::get_billing_session,
        crate::routes::user::notifications::get_notifications,
        crate::routes::user::notifications::list_notifications,
        crate::routes::user::notifications::mark_notification_read,
        crate::routes::user::notifications::mark_all_read,
        crate::routes::user::notifications::delete_notification,
        crate::routes::user::schedules::get_schedules,
        crate::routes::user::data_query::data_query,
        crate::routes::user::data_query::parameters::describe_data_query,
        crate::routes::user::data_query::parameters::data_query_options,
        crate::routes::user::bits::list_user_bits,
        crate::routes::user::bits::upsert_user_bit,
        crate::routes::user::bits::delete_user_bit,
        crate::routes::user::push_targets::register_push_target,
        crate::routes::user::push_targets::get_push_target_status,
        crate::routes::user::push_targets::update_push_target_status,
        crate::routes::user::push_targets::unregister_push_target,
        crate::routes::user::get_invites::get_invites,
        crate::routes::user::manage_invite::accept_invite,
        crate::routes::user::manage_invite::reject_invite,
        crate::routes::user::templates::get_templates,
        crate::routes::user::widgets::get_widgets,
        crate::routes::user::pat::get_pats::get_pats,
        crate::routes::user::pat::create_pat::create_pat,
        crate::routes::user::pat::delete_pat::delete_pat,
        // Profile routes
        crate::routes::profile::get_profiles::get_profiles,
        crate::routes::profile::instantiate_template::instantiate_template,
        crate::routes::profile::upsert_profile::upsert_profile,
        crate::routes::profile::delete_profile::delete_profile,
        crate::routes::profile::sync_profiles::sync_profiles,
        crate::routes::profile::get_profile_bits::get_profile_bits,
        // App routes
        crate::routes::app::internal::get_app::get_app,
        crate::routes::app::interface_approval::get_interface_approval,
        crate::routes::app::activity::record_activity,
        crate::routes::app::internal::get_apps::get_apps,
        crate::routes::app::internal::search_apps::search_apps,
        crate::routes::app::internal::upsert_app::upsert_app,
        crate::routes::app::internal::delete_app::delete_app,
        crate::routes::app::internal::change_visibility::change_visibility,
        crate::routes::app::internal::change_appearance::change_appearance,
        crate::routes::app::internal::change_appearance::get_appearance,
        crate::routes::app::internal::change_legal::change_legal_links,
        crate::routes::app::internal::change_legal::get_legal_links,
        crate::routes::app::internal::change_forking::change_forking,
        crate::routes::app::internal::change_forking::get_forking,
        crate::routes::app::internal::change_bot_access::change_bot_access,
        crate::routes::app::showcase::settings::get_showcase_settings,
        crate::routes::app::showcase::settings::put_showcase_settings,
        crate::routes::app::showcase::get_showcase::get_showcase,
        crate::routes::app::flowpilot_builds::read_app_build,
        crate::routes::app::flowpilot_builds::write_app_build,
        crate::routes::app::fork::preview::get_fork_preview,
        crate::routes::app::fork::begin_offline::begin_offline_fork,
        crate::routes::app::fork::begin_online::begin_online_fork,
        crate::routes::app::fork::offline_files::offline_fork_files,
        crate::routes::app::fork::upload_online::upload_urls,
        crate::routes::app::fork::upload_online::adopt_upload,
        crate::routes::app::fork::finalize_online::finalize_online_fork,
        crate::routes::app::fork::online_fork::online_fork,
        crate::routes::app::fork::upstream::merge_upstream,
        crate::routes::app::fork::upstream::download_snapshot,
        crate::routes::app::fork::jobs::get_fork_job,
        crate::routes::admin::forks::list_orphan_forks,
        crate::routes::admin::forks::delete_orphan_fork,
        crate::routes::admin::deletions::list_deletion_jobs,
        crate::routes::admin::deletions::get_deletion_job,
        crate::routes::admin::deletions::retry_deletion_job,
        crate::routes::admin::deletions::run_deletion_queue,
        crate::routes::admin::users::repair_identities::repair,
        crate::routes::admin::governance::recompute::recompute_scores,
        crate::routes::admin::governance::findings::get_project_findings,
        crate::routes::admin::governance::findings::accept_finding,
        crate::routes::admin::governance::findings::revoke_acceptance,
        crate::routes::admin::governance::assessment_policy::get_assessment_policy,
        crate::routes::admin::governance::assessment_policy::save_assessment_policy,
        crate::routes::admin::governance::overview::get_overview,
        crate::routes::admin::governance::projects::list_projects,
        crate::routes::admin::governance::project::get_project,
        crate::routes::admin::governance::interface_approval::set_interface_approval,
        crate::routes::admin::governance::reviews::list_reviews,
        crate::routes::admin::governance::reviews::get_review,
        crate::routes::admin::governance::reviews::decide,
        crate::routes::admin::governance::models::list_models,
        crate::routes::admin::governance::models::save_model,
        crate::routes::admin::governance::compliance::get_ai_act,
        crate::routes::admin::governance::rules::list_rules,
        crate::routes::admin::governance::activity::list_activity,
        crate::routes::app::publication::get_publication::get_publication_requests,
        crate::routes::app::publication::upsert_publication::request_publication,
        crate::routes::admin::publication::get_requests::get_requests,
        crate::routes::admin::publication::upsert_requests::upsert_request,
        crate::routes::admin::publication::get_app_content::get_app_content,
        crate::routes::admin::publication::get_board::get_board,
        crate::routes::admin::publication::get_page::get_page,
        // EU AI Act routes
        crate::routes::app::ai_act::get_questionnaire,
        crate::routes::app::ai_act::classify_preview,
        crate::routes::app::ai_act::get_assessment,
        crate::routes::app::ai_act::put_assessment,
        crate::routes::app::ai_act::suggest_assessment,
        crate::routes::admin::ai_act::list_inventory,
        crate::routes::admin::ai_act::get_inventory_detail,
        crate::routes::admin::ai_act::put_inventory_assessment,
        crate::routes::admin::ai_act::reconcile_models,
        crate::routes::admin::ai_act::acknowledge_model,
        crate::routes::admin::ai_act::list_models,
        crate::routes::admin::ai_act::upsert_model,
        crate::routes::admin::ai_act::assist,
        crate::routes::admin::ai_act::export_inventory,
        crate::routes::app::internal::get_nodes::get_nodes,
        // Board routes
        crate::routes::app::board::get_board::get_board,
        crate::routes::app::board::sync_board::sync_board,
        crate::routes::app::board::get_boards::get_boards,
        crate::routes::app::board::summaries::board_summaries,
        crate::routes::app::board::assessment::get_board_assessment,
        crate::routes::app::board::get_board_variables::get_board_variables,
        crate::routes::app::board::get_board_versions::get_board_versions,
        crate::routes::app::board::get_board_version_infos::get_board_version_infos,
        crate::routes::app::board::render_flowscript::render_flowscript,
        crate::routes::app::board::upsert_board::upsert_board,
        crate::routes::app::board::delete_board::delete_board,
        crate::routes::app::board::version_board::version_board,
        crate::routes::app::board::version_current::get_version_current,
        crate::routes::app::board::version_current::publish_version_current,
        crate::routes::app::board::execute_commands::execute_commands,
        crate::routes::app::board::undo_redo_board::undo_board,
        crate::routes::app::board::undo_redo_board::redo_board,
        crate::routes::app::board::invoke_board::invoke_board,
        crate::routes::app::board::invoke_board_async::invoke_board_async,
        crate::routes::app::board::prerun_board::prerun_board,
        crate::routes::app::board::query_logs::query_logs,
        crate::routes::app::board::run_logs::query_run_logs,
        crate::routes::app::board::run_logs::count_run_logs,
        crate::routes::app::board::run_logs::get_run_log_summary,
        crate::routes::app::board::get_runs::get_runs,
        crate::routes::app::board::get_run_payload::get_run_payload,
        crate::routes::app::board::report_run::report_run,
        crate::routes::app::board::upload_run_logs::upload_run_logs,
        crate::routes::app::board::get_execution_elements::get_execution_elements,
        crate::routes::app::board::element_demand::get_element_demand,
        crate::routes::app::board::flow_ir_commit::flow_ir_commit_disposition,
        crate::routes::app::board::flow_ir_commit::apply_flow_ir_commit,
        // Page routes
		crate::routes::app::page::bootstrap::bootstrap,
        crate::routes::app::page::get_page::get_page,
        crate::routes::app::page::get_pages::get_pages,
        crate::routes::app::page::get_page_by_route::get_page_by_route,
        crate::routes::app::page::upsert_page::upsert_page,
        crate::routes::app::page::delete_page::delete_page,
        // Route mapping routes
        crate::routes::app::route::get_routes::get_routes,
        crate::routes::app::route::get_route_by_path::get_route_by_path,
        crate::routes::app::route::get_default_route::get_default_route,
        crate::routes::app::route::upsert_route::create_route,
        crate::routes::app::route::upsert_route::update_route,
        crate::routes::app::route::delete_route::delete_route,
        // Widget routes
        crate::routes::app::widget::get_widgets::get_widgets,
        crate::routes::app::widget::get_widget::get_widget,
        crate::routes::app::widget::upsert_widget::upsert_widget,
        crate::routes::app::widget::delete_widget::delete_widget,
        crate::routes::app::widget::get_widget_versions::get_widget_versions,
        crate::routes::app::widget::create_widget_version::create_widget_version,
        // Template routes
        crate::routes::app::template::get_templates::get_templates,
        crate::routes::app::template::get_template::get_template,
        crate::routes::app::template::get_template_preview::get_template_preview,
        crate::routes::app::internal::search_templates::search_templates,
        crate::routes::app::template::upsert_template::upsert_template,
        crate::routes::app::template::delete_template::delete_template,
        // Meta routes
        crate::routes::app::meta::get_meta::get_meta,
        crate::routes::app::meta::upsert_meta::upsert_meta,
        crate::routes::app::meta::push_media::push_media,
        crate::routes::app::meta::push_media::complete_media,
        crate::routes::registry::metadata::complete_package_media,
        crate::routes::app::meta::remove_media::remove_media,
        // Role routes
        crate::routes::app::roles::get_roles::get_roles,
        crate::routes::app::roles::get_own_role::get_own_role,
        crate::routes::app::roles::upsert_role::upsert_role,
        crate::routes::app::roles::delete_role::delete_role,
        crate::routes::app::roles::make_role_default::make_role_default,
        crate::routes::app::roles::assign_role::assign_role,
        // Team routes
        crate::routes::app::team::get_team::get_team,
        crate::routes::app::team::create_invite_link::create_invite_link,
        crate::routes::app::team::get_invite_links::get_invite_links,
        crate::routes::app::team::remove_invite_link::remove_invite_link,
        crate::routes::app::team::join_invite_link::join_invite_link,
        crate::routes::app::team::get_join_requests::get_join_requests,
        crate::routes::app::team::request_join::request_join,
        crate::routes::app::team::manage_join_request::accept_join_request,
        crate::routes::app::team::manage_join_request::reject_join_request,
        crate::routes::app::team::invite_user::invite_user,
        crate::routes::app::team::invites::list_app_invites,
        crate::routes::app::team::invites::revoke_invite,
        crate::routes::app::team::purchase::purchase,
        crate::routes::app::team::remove_user::remove_user,
        // App connection routes (app-to-app access)
        crate::routes::app::connection::get_connections::get_connections,
        crate::routes::app::connection::add_connection::add_connection,
        crate::routes::app::connection::request_connection::request_connection,
        crate::routes::app::connection::manage_connection::accept_connection_request,
        crate::routes::app::connection::manage_connection::reject_connection_request,
        crate::routes::app::connection::update_connection::update_connection,
        crate::routes::app::connection::remove_connection::remove_connection,
        crate::routes::app::connection::get_accessible::get_accessible_apps,
        crate::routes::app::connection::remote_tables::get_remote_tables,
        crate::routes::app::connection::remote_ontologies::get_remote_ontologies,
        crate::routes::app::connection::remote_ontologies::install_remote_ontology,
        crate::routes::app::connection::remote_ontologies::uninstall_remote_ontology,
        crate::routes::app::connection::remote_events::get_remote_events,
        crate::routes::app::connection::remote_events::get_remote_event_detail,
        crate::routes::app::connection::token::create_app_connection_token,
        crate::routes::app::connection::graph::get_connection_graph,
        crate::routes::app::connection::cases::list_process_cases,
        crate::routes::app::connection::cases::get_process_case,
        crate::routes::app::connection::notes::list_notes,
        crate::routes::app::connection::notes::create_note,
        crate::routes::app::connection::notes::update_note,
        crate::routes::app::connection::notes::delete_note,
        crate::routes::app::groups::crud::create_group,
        crate::routes::app::groups::crud::list_groups,
        crate::routes::app::groups::crud::get_group,
        crate::routes::app::groups::crud::update_group,
        crate::routes::app::groups::crud::delete_group,
        crate::routes::app::groups::members::add_member,
        crate::routes::app::groups::members::remove_member,
        crate::routes::app::groups::members::leave_group,
        crate::routes::app::groups::publication::change_group_visibility,
        crate::routes::app::groups::publication::get_group_publication,
        crate::routes::admin::publication::get_group_requests::get_group_requests,
        crate::routes::app::groups::requests::list_group_requests,
        crate::routes::app::groups::requests::accept_group_request,
        crate::routes::app::groups::requests::decline_group_request,
        crate::routes::store::list_public_groups,
        crate::routes::store::get_public_group,
        crate::routes::store::explore::get_explore,
        crate::routes::store::explore::search_explore,
        crate::routes::admin::explore::get_explore_editor,
        crate::routes::admin::explore::create_explore_placement,
        crate::routes::admin::explore::update_explore_placement,
        crate::routes::admin::explore::delete_explore_placement,
        crate::routes::admin::explore::order_explore,
        crate::routes::admin::explore::publish_explore,
        crate::routes::admin::explore::discard_explore,
        crate::routes::admin::explore::preview_explore,
        crate::routes::admin::explore::sign_explore_media,
        crate::routes::user::groups::get_user_groups,
        crate::routes::admin::connections::get_global_connection_graph,
        // API key routes
        crate::routes::app::api::get_api_keys::get_api_keys,
        crate::routes::app::api::create_api_key::create_api_key,
        crate::routes::app::api::delete_api_key::delete_api_key,
        // Analytics routes
        crate::routes::app::analytics::overview::get_analytics_overview,
        crate::routes::app::analytics::overview::get_analytics_stats,
        crate::routes::app::analytics::feedback::list_feedback,
        // Sales routes
        crate::routes::app::sales::overview::get_sales_overview,
        crate::routes::app::sales::overview::get_sales_stats,
        crate::routes::app::sales::flow_payments::get_flow_payments,
        crate::routes::app::sales::purchases::list_purchases,
        crate::routes::app::sales::price::update_price,
        crate::routes::app::sales::discounts::list_discounts,
        crate::routes::app::sales::discounts::create_discount,
        crate::routes::app::sales::discounts::get_discount,
        crate::routes::app::sales::discounts::update_discount,
        crate::routes::app::sales::discounts::delete_discount,
        crate::routes::app::sales::discounts::toggle_discount,
        // Event routes
        crate::routes::app::events::get_events::get_events,
        crate::routes::app::events::get_event::get_event,
        crate::routes::app::events::upsert_event::upsert_event,
        crate::routes::app::events::delete_event::delete_event,
        crate::teams::management::get,
        crate::teams::management::setup,
        crate::teams::management::disconnect,
        crate::teams::management::rotate,
        crate::teams::management::package,
        crate::teams::management::access,
        crate::teams::bot::get_bot_teams,
        crate::teams::bot::setup_bot_teams,
        crate::teams::bot::disconnect_bot_teams,
        crate::teams::bot::bot_teams_package,
        crate::teams::bot::rotate_bot_teams,
        crate::teams::bot::bot_teams_access,
        crate::routes::app::events::get_event_versions::get_event_versions,
        crate::routes::app::events::get_event_timeline::get_event_timeline,
        crate::routes::app::events::get_event_runs::get_event_runs,
        crate::mail_ingress::address::get_address,
        crate::mail_ingress::address::update_alias,
        crate::routes::app::events::restore_event::restore_event,
        crate::routes::app::events::validate_event::validate_event,
        crate::routes::app::events::setup_event::setup_event,
        crate::routes::app::events::prerun_event::prerun_event,
        crate::routes::app::events::prerun_event::prerun_page_event,
        crate::routes::app::events::invoke_event::invoke_event,
        crate::routes::app::events::invoke_event_async::invoke_event_async,
        crate::routes::app::events::canary::explain_canary,
        crate::routes::app::events::canary::canary_stats,
        crate::routes::app::events::canary::patch_canary,
        crate::routes::app::events::canary::put_event_variants,
        crate::routes::app::events::canary::promote_canary,
        crate::routes::app::events::canary::abort_canary,
        crate::routes::app::events::canary::list_event_setups,
        crate::routes::app::events::regression::get_event_corpus,
        crate::routes::app::events::regression::get_corpus_payload,
        crate::routes::app::events::regression::promote_regression_fixture,
        crate::routes::app::events::regression::delete_regression_fixture,
        crate::routes::app::events::regression::get_regression_suite,
        crate::routes::app::events::regression::put_regression_suite,
        crate::routes::app::events::regression::run_regression_suite,
        crate::routes::app::events::regression::list_regression_runs,
        crate::routes::app::events::regression::get_regression_run,
        crate::routes::app::events::registrations::list_registrations,
        crate::routes::app::events::alias::list_aliases,
        crate::routes::app::events::alias::get_alias,
        crate::routes::app::events::alias::upsert_alias,
        crate::routes::app::events::alias::delete_alias,
        crate::routes::app::events::upsert_event_feedback::upsert_event_feedback,
        crate::routes::alias::lookup_alias,
        // Comment routes
        crate::routes::app::comments::get_comments::get_comments,
        crate::routes::app::comments::upsert_comment::upsert_comment,
        crate::routes::app::comments::remove_comment::remove_comment,
        // Notifications routes
        crate::routes::app::notifications::create_notification,
        crate::routes::app::realtime::policy::get_policy,
        crate::routes::app::realtime::policy::put_policy,
        crate::routes::app::realtime::subscribe,
        crate::routes::app::realtime::poll,
        crate::routes::app::realtime::widget_publish,
        crate::routes::app::realtime::join,
        crate::routes::app::realtime::publish,
        crate::routes::app::mail::send_mail,
        crate::routes::app::mail::reply_mail,
        // Cache routes
        crate::routes::app::cache::read_cache_entry,
        crate::routes::app::cache::cache_entry_exists,
        crate::routes::app::cache::write_cache_entry,
        crate::routes::app::cache::delete_cache_entry,
        crate::routes::app::cache::delete_cache_namespace,
        // Data routes
        crate::routes::app::data::upload_files::upload_files,
        crate::routes::app::data::upload_files::upload_user_files,
        crate::routes::app::data::download_files::download_files,
        crate::routes::app::data::download_files::download_user_files,
        crate::routes::app::data::list_files::list_files,
        crate::routes::app::data::list_files::list_user_files,
        crate::routes::app::data::delete_files::delete_files,
        crate::routes::app::data::delete_files::delete_user_files,
        crate::routes::app::data::rename_files::rename_file,
        crate::routes::app::data::rename_files::rename_user_file,
        crate::routes::app::data::presign_data_access::presign_data_access,
        crate::routes::app::data::presign_data_access::presign_user_data_access,
        // Locked storage
        crate::routes::app::locked::status,
        crate::routes::app::locked::list,
        crate::routes::app::locked::get_item,
        crate::routes::app::locked::upload,
        crate::routes::app::locked::commit,
        crate::routes::app::locked::abort,
        crate::routes::app::locked::download,
        crate::routes::app::locked::extend_retention,
        crate::routes::app::locked::set_legal_hold,
        crate::routes::app::locked::set_auto_delete,
        crate::routes::app::locked::purge,
        crate::routes::app::locked::executor_status,
        crate::routes::app::locked::executor_list,
        crate::routes::app::locked::executor_get_item,
        crate::routes::app::locked::executor_upload,
        crate::routes::app::locked::executor_commit,
        crate::routes::app::locked::executor_abort,
        crate::routes::app::locked::executor_download,
        crate::routes::app::locked::executor_extend_retention,
        crate::routes::app::locked::executor_set_legal_hold,
        crate::routes::app::locked::executor_set_auto_delete,
        crate::routes::app::locked::executor_purge,
        // Realtime board routes
        crate::routes::realtime::poll,
        crate::routes::realtime::connect,
        crate::routes::realtime::bot_screens::bot_screens,
        crate::routes::app::board::realtime::jwks,
        crate::routes::app::board::realtime::access,
        // Invoke presign
        crate::routes::app::invoke::presign::presign,
        crate::routes::app::invoke::offline_replay::offline_replay,
        crate::routes::app::invoke::offline_replay::offline_capabilities,
        crate::routes::app::invoke::context::execution_context,
        // Database routes
        crate::routes::app::db::list_tables::list_tables,
        crate::routes::app::db::db_list::list_items,
        crate::routes::app::db::create_table::create_table,
        crate::routes::app::db::db_add::add_to_table,
        crate::routes::app::db::db_delete::delete_from_table,
        crate::routes::app::db::db_update::update_table,
        crate::routes::app::db::db_query::query_table,
        crate::routes::app::db::saved_queries::list_saved_queries,
        crate::routes::app::db::saved_queries::get_saved_query,
        crate::routes::app::db::saved_queries::create_saved_query,
        crate::routes::app::db::saved_queries::update_saved_query,
        crate::routes::app::db::saved_queries::delete_saved_query,
        crate::routes::app::db::saved_queries::execute_query,
        crate::routes::app::db::query_parameters::describe_query,
        crate::routes::app::db::query_parameters::query_options,
        crate::routes::app::data_sources::handlers::list_data_sources,
        crate::routes::app::data_sources::handlers::get_data_source,
        crate::routes::app::data_sources::handlers::create_data_source,
        crate::routes::app::data_sources::handlers::update_data_source,
        crate::routes::app::data_sources::handlers::delete_data_source,
        crate::routes::app::data_sources::check::check_data_source,
        crate::routes::app::db::forecasting::forecast_query,
        crate::routes::app::db::forecasting::inspect_forecast_query,
        crate::routes::app::db::saved_forecasts::list_saved_forecasts,
        crate::routes::app::db::saved_forecasts::get_saved_forecast,
        crate::routes::app::db::saved_forecasts::create_saved_forecast,
        crate::routes::app::db::saved_forecasts::delete_saved_forecast,
        crate::routes::app::db::db_count::db_count,
        crate::routes::app::db::get_db_schema::get_db_schema,
        crate::routes::app::db::get_indices::get_db_indices,
        crate::routes::app::db::add_column::add_column,
        crate::routes::app::db::alter_column::alter_column,
        crate::routes::app::db::set_column_metadata::set_column_metadata,
        crate::routes::app::db::set_primary_key::set_primary_key,
        crate::routes::app::db::drop_columns::drop_columns,
        crate::routes::app::db::build_index::build_index,
        crate::routes::app::db::drop_index::drop_index,
        crate::routes::app::db::drop_table::drop_table,
        crate::routes::app::db::references::history,
        crate::routes::app::db::references::reference_action,
        crate::routes::app::db::references::compare,
        crate::routes::app::db::optimize::optimize_table,
        crate::routes::app::db::presign_db_access::presign_db_access,
        crate::routes::app::db::presign_db_access::presign_project_db_access,
        crate::routes::app::graph::search::search_nodes,
        crate::routes::app::graph::list_imports::list_imports,
        crate::routes::app::graph::import_read::sample_import,
        crate::routes::app::graph::import_read::query_import,
        crate::routes::app::graph::list_overlays::list_overlays,
        crate::routes::app::graph::create_overlay::create_overlay,
        crate::routes::app::graph::get_overlay::get_overlay,
        crate::routes::app::graph::update_overlay::update_overlay,
        crate::routes::app::graph::delete_overlay::delete_overlay,
        crate::routes::app::graph::schema::graph_schema,
        crate::routes::app::graph::validate::validate_overlay,
        crate::routes::app::graph::cypher::run_cypher,
        crate::routes::app::graph::sql::run_sql,
        crate::routes::app::graph::neighbors::neighbors,
        crate::routes::app::graph::children::children,
        crate::routes::app::graph::subgraph::subgraph,
        crate::routes::app::graph::paths::find_paths,
        crate::routes::app::graph::analytics::graph_analytics,
        crate::routes::app::graph::sample::sample_nodes,
        crate::routes::app::graph::upsert_nodes::upsert_nodes,
        crate::routes::app::graph::upsert_edges::upsert_edges,
        crate::routes::app::graph::update_object::update_object,
        crate::routes::app::graph::update_relationship::update_relationship,
        crate::routes::app::graph::actions::invoke_ontology_action,
        crate::routes::app::graph::actions::prerun_ontology_action,
        // App package routes
        crate::routes::app::packages::list_packages,
        crate::routes::app::packages::add_package,
        crate::routes::app::packages::remove_package,
        crate::routes::app::packages::update_package,
        crate::routes::app::packages::get_patch_info,
        crate::routes::app::packages::check_updates,
        // Execution routes
        crate::routes::execution::progress::report_progress,
        crate::routes::execution::progress::push_events,
        crate::teams::runtime::send,
        crate::teams::lookup::messages,
        crate::teams::lookup::members,
        crate::routes::app::mail::executor_send_mail,
        crate::routes::app::mail::executor_reply_mail,
        crate::routes::execution::models::chat_completions,
        crate::routes::execution::models::systemone,
        crate::routes::user::info::executor_user_info,
        crate::routes::execution::widgets::get_app_widgets,
        crate::routes::execution::widgets::get_app_package_widgets,
        crate::routes::execution::bits::get_hub,
        crate::routes::execution::bits::get_bit,
        crate::routes::execution::bits::search_bits,
        crate::routes::execution::progress::poll_status,
        crate::routes::execution::progress::get_run_status,
        crate::routes::execution::cancel::cancel_run,
        crate::routes::execution::quota::supervised,
        crate::routes::execution::tables::commit_table,
        crate::routes::execution::tables::commit_owned_table,
        crate::routes::execution::public_key::get_execution_jwks,
        // Channel routes
        crate::routes::channel::register_message,
        crate::routes::channel::poll_message,
        crate::routes::channel::remove_message,
        crate::routes::channel::drain_inbound,
        crate::routes::channel::channel_status,
        crate::routes::channel::close_channel,
        crate::routes::channel::push_channel,
        crate::routes::channel::grant_channel,
        // Registry routes
        crate::routes::registry::publish::publish,
        crate::routes::registry::search::search,
        crate::routes::registry::download::download,
        crate::routes::registry::pricing::update_price,
        crate::routes::registry::listing::update_listing,
        crate::routes::registry::widget_asset::get_widget_asset,
        crate::routes::registry::widget_sandbox::get_widget_sandbox,
        crate::routes::registry::widget_policy::describe_widget_policy,
        crate::routes::registry::widget_policy::describe_widget_runtime_policy,
        crate::routes::registry::widget_policy::mint_widget_grant,
        crate::routes::registry::widget_access::mint_widget_access,
        crate::routes::registry::widget_bundle::get_widget_bundle,
        // Bit routes
        crate::routes::bit::get_bit::get_bit,
        crate::routes::bit::get_with_dependencies::get_with_dependencies,
        crate::routes::bit::search_bits::search_bits,
        // Sink routes
        crate::routes::sink::trigger::trigger_http,
        crate::routes::sink::trigger::trigger_telegram,
        crate::routes::sink::trigger::trigger_discord,
        crate::routes::sink::geofence::trigger_geofence,
        crate::teams::runtime::incoming,
        crate::teams::management::consent,
        crate::routes::sink::trigger::trigger_service,
        crate::routes::sink::batch::trigger_batch,
        crate::routes::sink::files_added::report_files_added,
        crate::mail_ingress::recipient,
        crate::mail_ingress::ingest,
        crate::mail_ingress::dispatch,
        crate::routes::sink::trigger::get_cron_sinks,
        crate::routes::sink::trigger::get_sink_configs,
        crate::routes::sink::management::list_sinks,
        crate::routes::sink::management::list_app_sinks,
        crate::routes::sink::management::get_sink,
        crate::routes::sink::management::update_sink,
        crate::routes::sink::management::toggle_sink,
        // Chat routes
        crate::routes::chat::completions::invoke_llm,
        crate::routes::chat::responses::invoke_responses,
        crate::routes::chat::systemone::invoke_systemone,
        crate::routes::chat::hosted_worker::abandon,
        crate::routes::audio::transcribe_audio,
        crate::routes::audio::synthesize_speech,
        crate::routes::images::generate_image,
        crate::routes::chat::usage::get_llm_usage,
        // Store routes
        crate::routes::store::get_store_db,
        // Solution routes
        crate::routes::solution::get_upload_url,
        crate::routes::solution::submit_solution,
        crate::routes::solution::track_solution,
        // Tmp routes
        crate::routes::tmp::get_temporary_upload,
        crate::routes::tmp::create_temporary_uploads,
        crate::routes::tmp::multipart::create_multipart_upload,
        crate::routes::tmp::multipart::sign_multipart_parts,
        crate::routes::tmp::multipart::complete_multipart_upload,
        crate::routes::tmp::multipart::abort_multipart_upload,
        // Telemetry routes
        crate::routes::telemetry::ingest_events,
        crate::routes::telemetry::errors::ingest_errors,
        crate::routes::telemetry::sessions::ingest_sessions,
        crate::routes::telemetry::spans::ingest_spans,
        crate::routes::telemetry::performance::ingest_performance,
        crate::routes::telemetry::config::telemetry_config,
        crate::routes::admin::telemetry::telemetry_overview,
        crate::routes::admin::telemetry::telemetry_timeseries,
        crate::routes::admin::telemetry::list_telemetry_events,
        crate::routes::admin::telemetry::telemetry_engagement,
        crate::routes::admin::telemetry::telemetry_flowpilot,
        crate::routes::flowscript::report_flowscript_apply_failure,
        crate::routes::admin::telemetry::flowscript_failures::list_flowscript_failures,
        crate::routes::admin::telemetry::flowscript_failures::get_flowscript_failure,
        crate::routes::admin::telemetry::prompt_feedback::list_prompt_feedback,
        crate::routes::admin::telemetry::prompt_feedback::get_prompt_feedback,
        crate::routes::ai::global_chat::feedback::upsert_global_chat_feedback,
        crate::routes::admin::telemetry::issues::list_telemetry_issues,
        crate::routes::admin::telemetry::issues::get_telemetry_issue,
        crate::routes::admin::telemetry::issues::update_telemetry_issue,
        crate::routes::admin::telemetry::release_health::list_telemetry_releases,
        crate::routes::admin::telemetry::release_health::telemetry_release_health,
        crate::routes::admin::telemetry::sourcemaps::upload_telemetry_sourcemap,
        crate::routes::admin::telemetry::traces::list_telemetry_traces,
        crate::routes::admin::telemetry::traces::get_telemetry_trace,
        crate::routes::admin::telemetry::performance::telemetry_performance,
        crate::routes::admin::telemetry::span_stats::telemetry_span_stats,
        crate::routes::admin::telemetry::sweep::sweep_telemetry,
        crate::routes::admin::telemetry::rollup::rollup_telemetry,
        crate::routes::telemetry::llm::ingest_llm_calls,
        crate::routes::admin::telemetry::llm::telemetry_llm,
        crate::routes::admin::telemetry::alerts::list_telemetry_alert_rules,
        crate::routes::admin::telemetry::alerts::create_telemetry_alert_rule,
        crate::routes::admin::telemetry::alerts::update_telemetry_alert_rule,
        crate::routes::admin::telemetry::alerts::delete_telemetry_alert_rule,
        crate::routes::admin::telemetry::alerts::list_telemetry_alert_events,
        crate::routes::admin::telemetry::alerts::acknowledge_telemetry_alert_event,
        crate::routes::admin::telemetry::alerts::evaluate_telemetry_alerts,
        crate::routes::admin::telemetry::query::run_telemetry_query,
        crate::routes::admin::telemetry::saved_queries::list_telemetry_saved_queries,
        crate::routes::admin::telemetry::saved_queries::create_telemetry_saved_query,
        crate::routes::admin::telemetry::saved_queries::update_telemetry_saved_query,
        crate::routes::admin::telemetry::saved_queries::delete_telemetry_saved_query,
        crate::routes::admin::telemetry::dashboards::list_telemetry_dashboards,
        crate::routes::admin::telemetry::dashboards::create_telemetry_dashboard,
        crate::routes::admin::telemetry::dashboards::update_telemetry_dashboard,
        crate::routes::admin::telemetry::dashboards::delete_telemetry_dashboard,
        // Admin routes
        crate::routes::admin::solutions::list_solutions::list_solutions,
        crate::routes::admin::packages::get_stats::get_stats,
        crate::routes::admin::packages::ensure_wasm_artifacts::ensure_wasm_artifacts,
        crate::routes::admin::packages::get_packages::get_packages,
        crate::routes::admin::packages::get_package::get_package,
        crate::routes::admin::packages::delete_package::delete_package,
        crate::routes::admin::packages::review_package::review_package,
        crate::routes::admin::packages::update_package::update_package,
        crate::routes::registry::metadata::get_publication_reviews,
        crate::routes::registry::users::list_users,
        crate::routes::registry::users::invite_user,
        crate::routes::registry::users::update_user_permission,
        crate::routes::registry::users::remove_user,
        crate::routes::registry::users::accept_invitation,
        crate::routes::registry::users::reject_invitation,
        crate::routes::registry::users::list_my_invitations,
        crate::routes::registry::invitations::list_package_invitations,
        crate::routes::registry::invitations::revoke_invitation,
        crate::routes::registry::join_queue::request_access,
        crate::routes::registry::join_queue::list_access_requests,
        crate::routes::registry::join_queue::accept_access_request,
        crate::routes::registry::join_queue::reject_access_request,
        crate::routes::admin::bit::delete_bit::delete_bit,
        crate::routes::admin::sinks::list_tokens::list_tokens,
        crate::routes::admin::profiles::delete_profile_template::delete_profile_template,
        crate::routes::admin::runs::sweep_runs,
        crate::routes::admin::cache::sweep_cache,
        crate::routes::admin::resources::get_resources,
        // Audit trail
        crate::routes::audit::records::list_records,
        crate::routes::audit::verify::verify_chain,
        crate::routes::audit::verify::verify_epochs,
        crate::routes::audit::head::chain_head,
        crate::routes::audit::head::check_head,
        crate::routes::admin::logs::chain_status::chain_status,
        crate::routes::app::audit::export::export_records,
        crate::routes::app::audit::webhook::get_webhook,
        crate::routes::app::audit::webhook::put_webhook,
        crate::routes::app::audit::webhook::rotate_webhook_secret,
        crate::routes::app::audit::webhook::delete_webhook,
        // Course routes (University)
        crate::routes::course::courses::list_courses,
        crate::routes::course::courses::get_course,
        crate::routes::course::courses::get_course_structure,
        crate::routes::course::courses::upsert_course,
        crate::routes::course::courses::push_course_media,
        crate::routes::course::courses::complete_course_media,
        crate::routes::course::courses::delete_course,
        crate::routes::course::assets::list_course_assets,
        crate::routes::course::assets::create_course_asset,
        crate::routes::course::assets::update_course_asset,
        crate::routes::course::assets::delete_course_asset,
        crate::routes::course::assets::optimize_course_asset,
        crate::routes::course::modules::upsert_module,
        crate::routes::course::modules::delete_module,
        crate::routes::course::lessons::get_lesson,
        crate::routes::course::lessons::upsert_lesson,
        crate::routes::course::lessons::delete_lesson,
        crate::routes::course::challenges::upsert_challenge,
        crate::routes::course::challenges::delete_challenge,
        crate::routes::course::app_links::list_app_links,
        crate::routes::course::app_links::upsert_app_link,
        crate::routes::course::app_links::delete_app_link,
        crate::routes::course::app_refs::upsert_app_ref,
        crate::routes::course::app_refs::delete_app_ref,
        crate::routes::course::shared_app::open_shared_app,
        crate::routes::course::shared_app::sync_shared_app_packages,
        crate::routes::course::translate::translate,
        crate::routes::course::enrollment::enroll,
        crate::routes::course::enrollment::get_my_enrollments,
        crate::routes::course::progress::mark_lesson_complete,
        crate::routes::course::progress::get_my_course_progress,
        crate::routes::course::attempts::submit_attempt,
        crate::routes::course::certificates::issue_certificate,
        crate::routes::course::certificates::list_my_certificates,
        crate::routes::course::certificates::verify_certificate,
        crate::routes::course::paths::list_learning_paths,
        crate::routes::course::paths::get_learning_path,
        crate::routes::course::paths::upsert_learning_path,
        crate::routes::course::paths::delete_learning_path,
        crate::routes::course::paths::upsert_learning_path_step,
        crate::routes::course::paths::delete_learning_path_step,
        crate::routes::course::leaderboard::get_leaderboard,
        crate::routes::course::leaderboard::get_my_opt_in,
        crate::routes::course::leaderboard::update_my_opt_in,
        crate::routes::course::weekly::get_current_weekly,
        crate::routes::course::weekly::rotate_weekly,
    ),
    components(schemas(
        crate::routes::app::board::run_logs::QueryRunLogsRequest,
        crate::routes::app::board::run_logs::CountRunLogsRequest,
        crate::routes::app::board::run_logs::CountRunLogsResponse,
        flow_like::flow::execution::log_query::LogQuery,
        flow_like::flow::execution::log_query::LogFold,
        flow_like::flow::execution::log_summary::LogSummary,
        flow_like::flow::execution::log_summary::SummaryLog,
        flow_like::flow::execution::log_summary::LogGroup,
        flow_like::flow::execution::log_summary::LogSlotRange,
        crate::payments::accounts::ConnectView,
        crate::payments::admin::BlockInput,
        crate::payments::admin::RetryInput,
        crate::payments::accounts::OnboardingInput,
        crate::payments::accounts::ResumeInput,
        crate::payments::accounts::SettingsInput,
        crate::payments::node::CreatePayment,
        crate::payments::node::PaymentView,
        crate::payments::node::ReportInput,
        crate::payments::marketplace::CheckoutInput,
        crate::payments::marketplace::RefundInput,
        crate::payments::marketplace::Confirmation,
        crate::payments::marketplace::WithdrawalInput,
        // User schedule schemas
        crate::routes::user::schedules::ScheduleConfig,
        crate::routes::user::schedules::UserSchedule,
        crate::routes::user::schedules::UserSchedulesResponse,
        crate::routes::user::data_query::DataQuerySource,
        crate::routes::user::data_query::DataQueryPayload,
        crate::routes::user::data_query::DataQueryResponse,
        crate::routes::user::data_query::parameters::DataQueryDescribePayload,
        crate::routes::user::data_query::parameters::DataQueryOptionsPayload,
        // Health schemas
        crate::routes::health::HealthResponse,
        crate::routes::health::DbHealthResponse,
        // Channel schemas
        crate::routes::channel::RegisterMessageBody,
        crate::routes::channel::RegisterMessageResponse,
        crate::routes::channel::PollMessageBody,
        crate::routes::channel::DrainInboundBody,
        crate::routes::channel::ChannelStatusBody,
        crate::routes::channel::PushResponse,
        crate::routes::channel::GrantSide,
        // Cache schemas
        crate::routes::app::cache::ReadCacheResponse,
        crate::routes::app::cache::ExistsCacheResponse,
        crate::routes::app::cache::WriteCacheRequest,
        crate::routes::app::cache::WriteCacheResponse,
        crate::routes::app::cache::DeleteCacheResponse,
        crate::routes::app::cache::DeleteNamespaceResponse,
        crate::routes::app::flowpilot_builds::WriteAppBuildRequest,
        crate::routes::admin::cache::SweepCacheResponse,
        crate::routes::admin::users::repair_identities::RepairIdentitiesPage,
        crate::routes::user::handle::IdentityRepairReport,
        // Backing service status schemas
        crate::routes::admin::resources::AdminResourcesResponse,
        crate::routes::admin::resources::ResourceStatus,
        crate::routes::admin::resources::ResourceMetric,
        crate::routes::admin::resources::ResourceKind,
        crate::routes::admin::resources::ResourceHealth,
        crate::routes::admin::resources::MetricUnit,
        crate::routes::admin::resources::MetricFreshness,
        crate::routes::admin::resources::DatabaseDetail,
        crate::routes::admin::resources::TableUsage,
        crate::routes::admin::resources::ConnectionStateCount,
        crate::routes::admin::resources::DatabaseCounters,
        crate::routes::admin::resources::DatabaseRates,
        // Audit trail schemas
        crate::routes::audit::records::AuditRecordPage,
        crate::routes::audit::records::AuditRecordView,
        crate::routes::audit::records::AuditRecordCursor,
        crate::routes::audit::records::AuditRecordStatus,
        crate::routes::audit::head::AuditHead,
        crate::routes::audit::head::HeadCheckBody,
        crate::routes::audit::head::HeadCheckResponse,
        crate::audit::verify::ChainReport,
        crate::audit::verify::EpochReport,
        crate::audit::verify::HeadCheck,
        crate::audit::wire::SealLine,
        crate::audit::wire::EpochLine,
        crate::routes::admin::logs::chain_status::ChainStatusResponse,
        crate::routes::admin::logs::chain_status::LatestArchive,
        crate::routes::admin::logs::chain_status::RecentChain,
        crate::routes::app::audit::export::AuditExportClass,
        crate::routes::app::audit::webhook::AuditWebhookView,
        crate::routes::app::audit::webhook::PutAuditWebhookBody,
        crate::routes::app::audit::webhook::AuditWebhookSecret,
        // OAuth schemas
        crate::routes::oauth::TokenExchangeRequest,
        crate::routes::oauth::TokenRefreshRequest,
        crate::routes::oauth::DevicePollRequest,
        crate::routes::oauth::AdoptConnectionRequest,
        crate::routes::oauth::OAuthConnectionSummaries,
        crate::routes::oauth::OAuthConnectionSummary,
        crate::routes::oauth::TokenResponse,
        crate::routes::oauth::ErrorResponse,
        // Database schemas
        crate::routes::app::db::saved_queries::CreateSavedQueryPayload,
        crate::routes::app::db::saved_queries::UpdateSavedQueryPayload,
        crate::routes::app::db::saved_queries::ExecuteQueryPayload,
        crate::routes::app::db::query_parameters::DescribeQueryPayload,
        crate::routes::app::db::query_parameters::QueryOptionsPayload,
        crate::routes::app::data_sources::model::DataSourceDriver,
        crate::routes::app::data_sources::model::ExternalDataSource,
        crate::routes::app::data_sources::model::CreateDataSourceRequest,
        crate::routes::app::data_sources::model::UpdateDataSourceRequest,
        crate::routes::app::data_sources::model::DataSourceCheck,
        crate::routes::app::graph::import_read::ImportQueryPayload,
        crate::routes::app::db::add_column::AddColumnPayload,
        crate::routes::app::db::alter_column::AlterColumnPayload,
        crate::routes::app::db::set_column_metadata::ColumnMetadataPayload,
        crate::routes::app::db::set_primary_key::SetPrimaryKeyPayload,
        crate::routes::app::db::build_index::BuildIndexPayload,
        crate::routes::app::db::build_index::IndexType,
        crate::routes::app::db::db_delete::DeleteFromDBPayload,
        crate::routes::app::db::db_query::QueryTablePayload,
        crate::routes::app::db::db_query::VectorQueryPayload,
        crate::routes::app::db::drop_columns::DropColumnsPayload,
        crate::routes::app::db::get_indices::IndexConfigResponse,
        crate::routes::app::db::optimize::OptimizePayload,
        crate::routes::app::db::presign_db_access::PresignDbAccessRequest,
        crate::routes::app::db::presign_db_access::PresignDbAccessResponse,
        // App connection schemas
        crate::routes::app::connection::AppConnectionInfo,
        crate::routes::app::connection::get_connections::AppConnectionsResponse,
        crate::routes::app::connection::add_connection::AddConnectionRequest,
        crate::routes::app::connection::request_connection::RequestConnectionRequest,
        crate::routes::app::connection::manage_connection::AcceptConnectionRequest,
        crate::routes::app::connection::update_connection::UpdateConnectionRequest,
        crate::routes::app::connection::get_accessible::AccessibleApp,
        crate::routes::app::connection::token::CreateAppConnectionTokenRequest,
        crate::routes::app::connection::token::CreateAppConnectionTokenResponse,
        crate::routes::app::connection::graph::ProcessGraphResponse,
        crate::routes::app::connection::graph::ProcessGraphNode,
        crate::routes::app::connection::graph::ProcessGraphEdge,
        crate::routes::app::connection::graph::ProcessFlow,
        crate::routes::app::connection::graph::AppContentStats,
        crate::routes::app::connection::cases::ProcessCase,
        crate::routes::app::connection::cases::ProcessCasesResponse,
        crate::routes::app::connection::cases::ProcessCaseRun,
        crate::routes::app::connection::cases::ProcessCaseDetailResponse,
        crate::routes::app::connection::graph::ProcessNoteInfo,
        crate::routes::app::connection::notes::UpsertProcessNoteRequest,
        crate::routes::app::groups::GroupInfo,
        crate::routes::explore::model::PlacementContent,
        crate::routes::explore::model::PlacementInput,
        crate::routes::explore::model::PlacementItemDoc,
        crate::routes::explore::model::CollectionRule,
        crate::routes::explore::model::LayoutDoc,
        crate::routes::explore::model::ExploreEditorState,
        crate::routes::explore::model::ExploreOrderBody,
        crate::routes::explore::model::ItemRef,
        crate::routes::explore::model::ExploreChange,
        crate::routes::explore::model::SlotTrace,
        crate::routes::explore::resolve::ResolvedExplore,
        crate::routes::explore::resolve::ExplorePreview,
        crate::routes::store::explore::ExploreSearchResponse,
        crate::routes::store::explore::ExploreFacets,
        crate::routes::store::explore::FacetCount,
        crate::routes::store::explore::SearchPackageHit,
        crate::routes::admin::explore::CreatePlacementBody,
        crate::routes::admin::explore::UpdatePlacementBody,
        crate::routes::admin::explore::ExploreRevisionBody,
        crate::routes::admin::explore::ExploreMediaUpload,
        crate::routes::app::groups::GroupMemberInfo,
        crate::routes::app::groups::crud::CreateGroupRequest,
        crate::routes::app::groups::crud::UpdateGroupRequest,
        crate::routes::app::groups::members::AddMemberRequest,
        crate::routes::app::groups::requests::GroupMembershipRequest,
        crate::routes::app::groups::publication::ChangeGroupVisibilityRequest,
        crate::routes::app::groups::publication::ChangeGroupVisibilityResponse,
        crate::routes::app::groups::publication::GroupPublicationStatus,
        crate::routes::app::groups::publication::GroupPublicationRequestItem,
        crate::routes::app::groups::publication::GroupPublicationLogItem,
        crate::routes::app::groups::publication::MemberReadinessItem,
        crate::routes::admin::publication::get_group_requests::SuitePublicationRequestItem,
        crate::routes::admin::publication::get_group_requests::SuiteMemberItem,
        crate::routes::admin::publication::get_group_requests::ListSuitePublicationRequestsResponse,
        crate::routes::app::connection::remote_events::RemoteEvent,
        crate::routes::app::connection::remote_events::RemoteEventDetail,
        crate::routes::app::connection::remote_events::RemoteEventDetailQuery,
        crate::routes::app::connection::remote_events::RemoteRestRoute,
        crate::routes::app::connection::remote_events::RemoteRestFile,
        crate::routes::app::connection::remote_events::RemoteMcpTool,
        crate::routes::app::connection::remote_events::RemoteMcpResource,
        crate::routes::app::data::presign_data_access::PresignDataAccessRequest,
        crate::routes::app::data::presign_data_access::PresignDataAccessResponse,
        // App notifications
        crate::routes::app::notifications::CreateNotificationParams,
        crate::routes::app::realtime::policy::AppRealtimePolicy,
        crate::routes::app::realtime::AppSubscription,
        crate::routes::app::realtime::AppChannelPoll,
        crate::routes::app::realtime::AppChannelPublish,
        crate::routes::app::realtime::AppRoomJoin,
        crate::routes::app::realtime::WorkflowPublication,
        crate::routes::app::mail::SendMailRequest,
        crate::routes::app::mail::ReplyMailRequest,
        crate::routes::app::mail::MailSessionSchema,
        crate::routes::app::mail::MailMessageRefSchema,
        crate::routes::app::mail::MailAttachmentSchema,
        crate::routes::app::mail::SendMailResponse,
        crate::mail_ingress::address::AddressView,
        crate::mail_ingress::address::AliasUpdate,
        crate::mail_ingress::IngestRequest,
        crate::mail_ingress::S3Source,
        crate::mail_ingress::IngestResponse,
        crate::mail_ingress::RecipientResponse,
        crate::mail_ingress::DispatchResponse,
        crate::routes::app::notifications::CreateNotificationResponse,
        // Admin governance
        crate::routes::admin::governance::findings::GovFindingAcceptance,
        crate::routes::admin::governance::findings::GovFindingAcceptanceBody,
        crate::routes::admin::governance::findings::GovFindingsBoard,
        crate::routes::admin::governance::findings::GovProjectFindings,
        crate::routes::admin::governance::assessment_policy::GovAssessmentRule,
        crate::routes::admin::governance::assessment_policy::GovAssessmentPolicy,
        crate::routes::admin::governance::recompute::RecomputeScoresRequest,
        crate::routes::admin::governance::recompute::RecomputeScoresResponse,
        crate::routes::admin::governance::overview::Overview,
        crate::routes::admin::governance::overview::Kpis,
        crate::routes::admin::governance::overview::Badges,
        crate::routes::admin::governance::projects::ProjectRow,
        crate::routes::admin::governance::projects::ProjectView,
        crate::routes::admin::governance::projects::ProjectList,
        crate::routes::admin::governance::project::ProjectDetail,
        crate::routes::admin::governance::project::ProjectModel,
        crate::routes::admin::governance::project::ProjectBoard,
        crate::routes::admin::governance::project::ProjectDataSource,
        crate::routes::admin::governance::project::ProjectPackage,
        crate::routes::admin::governance::project::Capabilities,
        crate::routes::admin::governance::project::ProjectUses,
        crate::routes::admin::governance::project::ProjectMember,
        crate::routes::admin::governance::project::ProjectTechnicalUser,
        crate::routes::admin::governance::project::ProjectPeople,
        crate::routes::admin::governance::project::DailySpend,
        crate::routes::admin::governance::project::SpendRow,
        crate::routes::admin::governance::project::ProjectBudget,
        crate::routes::admin::governance::project::ProjectCost,
        crate::routes::admin::governance::project::HistoryKind,
        crate::routes::admin::governance::project::HistoryEntry,
        crate::routes::admin::governance::project::ProjectCompliance,
        crate::routes::admin::governance::reviews::ReviewKind,
        crate::routes::admin::governance::reviews::Requester,
        crate::routes::admin::governance::reviews::ReviewItem,
        crate::routes::admin::governance::reviews::ReviewList,
        crate::routes::admin::governance::reviews::CheckId,
        crate::routes::admin::governance::reviews::Check,
        crate::routes::admin::governance::reviews::ChangeKind,
        crate::routes::admin::governance::reviews::Change,
        crate::routes::admin::governance::reviews::ThreadEntry,
        crate::routes::admin::governance::reviews::BoardRef,
        crate::routes::admin::governance::reviews::PageRef,
        crate::routes::admin::governance::reviews::SuiteApp,
        crate::routes::admin::governance::reviews::AssessmentSummary,
        crate::routes::admin::governance::reviews::ReviewDetail,
        crate::routes::admin::governance::reviews::Outcome,
        crate::routes::admin::governance::reviews::DecisionBody,
        crate::routes::admin::governance::reviews::DecisionResponse,
        crate::routes::admin::governance::models::GovModel,
        crate::routes::admin::governance::models::GovModelList,
        crate::routes::admin::governance::models::GovModelBody,
        crate::routes::admin::governance::models::GovModelProject,
        crate::routes::admin::governance::compliance::AiActOverview,
        crate::routes::admin::governance::compliance::AiActKpis,
        crate::routes::admin::governance::compliance::AiActSystem,
        crate::routes::admin::governance::rules::Rule,
        crate::routes::admin::governance::rules::RuleList,
        crate::routes::admin::governance::rules::RuleProject,
        crate::routes::admin::governance::rules::Enforcement,
        crate::routes::admin::governance::activity::ActivityEntry,
        crate::routes::admin::governance::activity::ActivityList,
        crate::routes::admin::governance::activity::ActivityCategory,
        crate::routes::admin::governance::model::Issue,
        crate::routes::admin::governance::model::IssueKind,
        crate::routes::admin::governance::model::Severity,
        crate::routes::admin::governance::model::Risk,
        crate::routes::admin::governance::model::AssessmentState,
        crate::routes::admin::governance::model::ModelApproval,
        crate::routes::admin::governance::duties::Duty,
        crate::routes::admin::governance::duties::DutyStatus,
        crate::routes::app::board::summaries::BoardSummary,
        flow_like::flow::assessment::BoardAssessment,
        flow_like::flow::assessment::AssessmentPolicy,
        crate::routes::app::board::get_board_variables::BoardVariables,
        flow_like::flow::board::BoardVersionInfo,
        flow_like::flow::board::BoardVersionCurrent,
        flow_like::flow::board::BoardVersionPublished,
        crate::routes::app::board::render_flowscript::RenderFlowScriptRequest,
        crate::routes::app::board::get_flowscript::FlowScriptResponse,
        crate::routes::app::page::get_pages::PageInfo,
		crate::routes::app::page::bootstrap::BootstrapResponse,
        crate::routes::app::publication::get_publication::AppPublicationActor,
        crate::routes::app::publication::get_publication::AppPublicationLogItem,
        crate::routes::app::publication::get_publication::AppPublicationRequestItem,
        crate::routes::app::publication::upsert_publication::RequestPublicationBody,
        crate::routes::app::publication::upsert_publication::RequestPublicationResponse,
        crate::routes::admin::publication::get_requests::ListPublicationRequestsQuery,
        crate::routes::admin::publication::get_requests::ListPublicationRequestsResponse,
        crate::routes::admin::publication::get_requests::PublicationActor,
        crate::routes::admin::publication::get_requests::PublicationLogItem,
        crate::routes::admin::publication::get_requests::PublicationRequestItem,
        crate::routes::admin::publication::upsert_requests::ReviewPublicationBody,
        crate::routes::admin::publication::upsert_requests::ReviewPublicationResponse,
        // EU AI Act
        crate::routes::app::ai_act::QuestionnaireResponse,
        crate::routes::app::ai_act::ClassifyBody,
        crate::routes::app::ai_act::ClassifyResponse,
        crate::routes::app::ai_act::AssessmentResponse,
        crate::routes::app::ai_act::UpsertAssessmentBody,
        crate::routes::app::ai_act::SuggestBody,
        crate::routes::app::ai_act::SuggestResponse,
        crate::routes::admin::ai_act::InventoryItem,
        crate::routes::admin::ai_act::InventoryResponse,
        crate::routes::admin::ai_act::ModelObservationItem,
        crate::routes::admin::ai_act::InventoryDetailResponse,
        crate::routes::admin::ai_act::ReconcileResponse,
        crate::routes::admin::ai_act::RegistryItem,
        crate::routes::admin::ai_act::UpsertModelBody,
        crate::routes::admin::ai_act::AssistBody,
        // Widgets
        crate::routes::app::widget::get_widget::VersionQuery,
        crate::routes::app::widget::upsert_widget::WidgetUpsert,
        crate::routes::app::widget::create_widget_version::CreateWidgetVersion,
        // Templates
        crate::routes::app::template::get_template::VersionQuery,
        crate::routes::app::template::get_template_preview::TemplatePreview,
        crate::routes::app::internal::search_templates::TemplateSearchHit,
        crate::routes::app::template::upsert_template::TemplateUpsert,
        // Meta
        crate::routes::app::meta::MetaQuery,
        crate::routes::app::meta::MediaQuery,
        crate::routes::app::meta::MediaItem,
        crate::routes::app::meta::push_media::PushMediaResponse,
        // Team
        crate::routes::app::team::create_invite_link::CreateInviteLinkPayload,
        crate::routes::app::team::request_join::RequestJoinParams,
        crate::routes::app::team::invite_user::InviteUserParams,
        crate::routes::app::team::purchase::PurchaseParams,
        crate::routes::app::team::purchase::PurchaseResponse,
        // API keys
        crate::routes::app::api::ApiKeyInfo,
        crate::routes::app::api::ApiKeyInput,
        crate::routes::app::api::ApiKeyOut,
        // Analytics
        crate::compute_cost::ComputeLeg,
        crate::compute_cost::ComputeCostModel,
        crate::routes::app::analytics::overview::AnalyticsStatsQuery,
        crate::routes::app::analytics::overview::AnalyticsOverview,
        crate::routes::app::analytics::overview::DailyAnalyticsStat,
        crate::routes::app::analytics::overview::AnalyticsStats,
        crate::routes::app::analytics::feedback::FeedbackQuery,
        crate::routes::app::analytics::feedback::FeedbackItem,
        crate::routes::app::analytics::feedback::PaginatedFeedback,
        // Sales
        crate::routes::app::sales::overview::StatsQuery,
        crate::routes::app::sales::overview::SalesOverview,
        crate::routes::app::sales::overview::DailyStat,
        crate::routes::app::sales::overview::SalesStats,
        crate::routes::app::sales::flow_payments::FlowPaymentsReport,
        crate::routes::app::sales::flow_payments::FlowPaymentDay,
        crate::routes::app::sales::flow_payments::FlowPaymentItem,
        crate::routes::app::sales::price::UpdatePriceRequest,
        crate::routes::app::sales::price::PriceResponse,
        crate::routes::app::sales::discounts::ListDiscountsQuery,
        crate::routes::app::sales::discounts::DiscountResponse,
        crate::routes::app::sales::discounts::CreateDiscountRequest,
        crate::routes::app::sales::discounts::UpdateDiscountRequest,
        crate::routes::app::sales::purchases::PurchasesQuery,
        crate::routes::app::sales::purchases::PurchaseItem,
        crate::routes::app::sales::purchases::PurchasesResponse,
        // Events
        crate::routes::app::events::get_event::VersionQuery,
        crate::routes::app::events::get_event_timeline::EventTimelineResponse,
        crate::routes::app::events::get_event_timeline::EventTimelineEntry,
        crate::routes::app::events::get_event_runs::EventRunsResponse,
        crate::routes::app::events::restore_event::RestoreEventBody,
        crate::routes::app::events::restore_event::RestoreEventResponse,
        crate::routes::app::events::validate_event::VersionQuery,
        crate::routes::app::events::upsert_event::EventUpsertBody,
        crate::teams::AuthMode,
        crate::teams::TeamsPermission,
        crate::teams::TeamsMemberInfo,
        crate::teams::management::TeamsConnectionView,
        crate::teams::management::TeamsSetupRequest,
        crate::teams::management::TeamsPackage,
        crate::teams::management::TeamsAccessStatus,
        crate::teams::management::TeamsAccessView,
        crate::teams::runtime::TeamsSendRequest,
        crate::teams::runtime::TeamsSendResponse,
        crate::teams::lookup::TeamsMessagesScope,
        crate::teams::lookup::TeamsMessagesRequest,
        crate::teams::lookup::TeamsMessagesSource,
        crate::teams::lookup::TeamsFileLink,
        crate::teams::lookup::TeamsHistoryMessage,
        crate::teams::lookup::TeamsMessagesResponse,
        crate::teams::lookup::TeamsMembersRequest,
        crate::teams::lookup::TeamsMembersResponse,
        crate::routes::app::events::setup_event::SetupEventRequest,
        crate::routes::app::events::setup_event::SetupEventResponse,
        crate::routes::app::events::prerun_event::PrerunEventQuery,
        crate::routes::app::events::prerun_event::PrerunPageEventRequest,
        crate::routes::app::events::page_trigger::PageTrigger,
        crate::routes::app::events::page_trigger::PageSpecialEvent,
        crate::routes::app::prerun_shared::RuntimeVariable,
        crate::routes::app::prerun_shared::OAuthRequirement,
        crate::routes::app::prerun_shared::PrerunPayload,
        crate::routes::app::events::prerun_event::PrerunEventResponse,
        crate::routes::app::board::prerun_board::PrerunBoardResponse,
        crate::routes::app::board::prerun_board::PrerunBoardQuery,
        crate::routes::app::board::element_demand::ElementDemandQuery,
        crate::routes::app::board::element_demand::ElementDemandResponse,
        crate::routes::app::board::report_run::ReportRunRequest,
        crate::routes::app::board::report_run::ReportRunResponse,
        crate::routes::app::board::upload_run_logs::UploadRunLogsRequest,
        crate::routes::app::events::invoke_event::InvokeEventQuery,
        crate::routes::app::events::invoke_event::InvokeEventRequest,
        crate::routes::app::events::invoke_event::InvokeEventResponse,
        crate::routes::app::events::canary::CanaryExplainResponse,
        crate::routes::app::events::canary::CanaryStatsQuery,
        crate::routes::app::events::canary::EventVariantStats,
        crate::routes::app::events::canary::EventVariantStatsResponse,
        crate::routes::app::events::canary::CanarySharePatch,
        crate::routes::app::events::canary::PutVariantsBody,
        crate::routes::app::events::canary::CanaryPromoteBody,
        crate::routes::app::events::canary::CanaryPromoteResponse,
        crate::routes::app::events::canary::CanaryAbortBody,
        crate::routes::app::events::canary::CanaryAbortResponse,
        crate::routes::app::events::canary::EventSetupInfo,
        crate::routes::app::events::canary::PromotionGateSummary,
        crate::routes::app::events::regression::CorpusEntry,
        crate::routes::app::events::regression::EventCorpusResponse,
        crate::routes::app::events::regression::CorpusPayloadResponse,
        crate::routes::app::events::regression::PromoteFixtureRequest,
        crate::routes::app::events::regression::FixtureSummary,
        crate::routes::app::events::regression::RegressionSuiteResponse,
        crate::routes::app::events::regression::PutRegressionSuiteRequest,
        crate::routes::app::events::regression::RunRegressionSuiteRequest,
        crate::routes::app::events::regression::RunRegressionSuiteAccepted,
        crate::routes::app::events::regression::SuiteRunSummary,
        crate::routes::app::events::regression::SuiteCaseResultView,
        crate::routes::app::events::regression::SuiteRunDetailResponse,
        crate::routes::app::graph::actions::OntologyObjectRef,
        crate::routes::app::graph::actions::InvokeOntologyActionRequest,
        crate::routes::app::graph::actions::OntologyActionPrerunResponse,
        crate::routes::app::graph::create_overlay::CreateOverlayPayload,
        crate::routes::app::graph::update_overlay::UpdateOverlayPayload,
        crate::routes::app::graph::cypher::CypherPayload,
        crate::routes::app::graph::sql::SqlPayload,
        crate::routes::app::graph::upsert_nodes::UpsertNodesPayload,
        crate::routes::app::graph::upsert_nodes::UpsertResult,
        crate::routes::app::graph::upsert_edges::UpsertEdgesPayload,
        crate::routes::app::graph::update_object::UpdateObjectPayload,
        crate::routes::app::graph::update_object::UpdateOverlayRowResponse,
        crate::routes::app::graph::update_object::UpdateOverlayRowOutcome,
        crate::routes::app::graph::update_relationship::UpdateRelationshipPayload,
        crate::routes::app::graph::neighbors::NeighborsPayload,
        crate::routes::app::graph::children::ChildrenPayload,
        crate::routes::app::graph::subgraph::SubgraphPayload,
        crate::routes::app::graph::subgraph::SeedEntry,
        crate::routes::app::graph::paths::PathsPayload,
        crate::routes::app::graph::validate::ValidationResult,
        crate::routes::app::graph::validate::MappingValidation,
        crate::routes::app::events::invoke_event_async::InvokeEventAsyncRequest,
        crate::routes::app::events::invoke_event_async::InvokeEventAsyncResponse,
        crate::routes::app::events::registrations::ListRegistrationsQuery,
        crate::routes::app::events::registrations::AuthView,
        crate::routes::app::events::registrations::RegistrationView,
        crate::routes::app::events::registrations::ListRegistrationsResponse,
        crate::routes::app::events::alias::AliasView,
        crate::routes::app::events::alias::UpsertAliasRequest,
        crate::routes::alias::AliasLookupResponse,
        crate::routes::app::events::upsert_event_feedback::FeedbackBody,
        crate::routes::app::events::upsert_event_feedback::FeedbackResponse,
        // Comments
        crate::routes::app::comments::upsert_comment::CommentBody,
        crate::routes::app::comments::upsert_comment::CommentResponse,
        crate::routes::app::comments::get_comments::CommentsQuery,
        crate::routes::app::comments::get_comments::CommentItem,
        crate::routes::app::comments::get_comments::CommentsResponse,
        // App packages
        crate::routes::app::packages::AddPackageRequest,
        crate::routes::app::packages::UpdatePackageRequest,
        crate::routes::app::packages::AppPackageResponse,
        crate::routes::app::packages::PatchInfo,
        crate::routes::app::packages::PackageUpdateInfo,
        crate::package_license::PackageLicense,
        crate::package_license::LicenseStatus,
        crate::routes::registry::pricing::UpdatePackagePriceRequest,
        crate::routes::registry::pricing::PackagePriceResponse,
        crate::routes::registry::listing::UpdatePackageListingRequest,
        crate::routes::registry::listing::PackageListingResponse,
        crate::routes::registry::users::PackageUserResponse,
        crate::routes::registry::users::InvitationResponse,
        crate::routes::registry::users::InviteUserRequest,
        crate::routes::registry::users::UpdateUserRequest,
        crate::routes::registry::invitations::PackageInvitationEntry,
        crate::routes::registry::join_queue::AccessRequest,
        crate::routes::registry::join_queue::RequestAccessParams,
        crate::routes::registry::join_queue::RequestAccessResponse,
        // Widget policy and grants
        flow_like_wasm_schema::widget_policy::WidgetPolicyDescriptor,
        flow_like_wasm_schema::widget_policy::WidgetPolicyStatus,
        flow_like_wasm_schema::widget_policy::WidgetPolicy,
        flow_like_wasm_schema::widget_policy::WidgetCsp,
        flow_like_wasm_schema::widget_policy::CspDirective,
        flow_like_wasm_schema::widget_policy::WidgetUrlTemplate,
        flow_like_wasm_schema::widget_policy::WidgetNetworkInputSlot,
        flow_like_wasm_schema::widget_policy::PlatformStorageScope,
        flow_like_wasm_schema::widget_policy::WidgetRuntimeDescriptor,
        flow_like_wasm_schema::widget_policy::WidgetRuntimeStatus,
        flow_like_wasm_schema::widget_policy::WidgetRuntimeRejection,
        flow_like_wasm_schema::widget_policy::WidgetRuntimeSourceRequest,
        flow_like_wasm_schema::widget_policy::WidgetEngineSupport,
        flow_like_wasm_schema::widget_sources::WidgetNetwork,
        flow_like_wasm_schema::widget_sources::WidgetNetworkPurpose,
        flow_like_wasm_schema::widget_sources::WidgetNetworkSource,
        flow_like_wasm_schema::widget_sources::WidgetSourceClass,
        flow_like_wasm_schema::widget_sources::WidgetSourceKind,
        flow_like_wasm_schema::widget_sources::WidgetSourceLevel,
        flow_like_wasm_schema::widget_sources::SourceProvenance,
        crate::routes::registry::widget_policy::WidgetPolicyDescribeRequest,
        crate::routes::registry::widget_policy::WidgetGrantRequest,
        crate::routes::registry::widget_policy::WidgetGrantResponse,
        crate::routes::registry::widget_access::WidgetAccessRequest,
        crate::routes::registry::widget_access::WidgetAccessResponse,
        crate::routes::registry::widget_bundle::WidgetBundleResponse,
        // Realtime
        crate::routes::app::board::realtime::RealtimeParams,
        crate::realtime_ice::RealtimeIceServer,
        crate::routes::realtime::bot_screens::BotScreenAccess,
        crate::routes::realtime::bot_screens::BotScreenKey,
        // Data
        crate::routes::app::data::upload_files::UploadFilesPayload,
        crate::routes::app::data::download_files::DownloadFilesPayload,
        crate::routes::app::data::list_files::ListFilesPayload,
        crate::routes::app::data::delete_files::DeleteFilesPayload,
        crate::routes::app::data::rename_files::RenameFilePayload,
        // Locked storage
        crate::locked_storage::LockedProvider,
        crate::locked_storage::LockedStorageStatus,
        crate::locked_storage::LockedItem,
        crate::locked_storage::LockedItemVersion,
        crate::locked_storage::LockedItemDetail,
        crate::locked_storage::ListLockedItemsRequest,
        crate::locked_storage::ListLockedItemsResponse,
        crate::locked_storage::GetLockedItemRequest,
        crate::locked_storage::IfExists,
        crate::locked_storage::CreateLockedUploadRequest,
        crate::locked_storage::LockedUploadTarget,
        crate::locked_storage::LockedUploadTicket,
        crate::locked_storage::LockedVersionRef,
        crate::locked_storage::DownloadLockedItemRequest,
        crate::locked_storage::LockedDownload,
        crate::locked_storage::ExtendLockedRetentionRequest,
        crate::locked_storage::SetLockedLegalHoldRequest,
        crate::locked_storage::SetLockedAutoDeleteRequest,
        crate::locked_storage::PurgeLockedItemRequest,
        crate::locked_storage::LockedEmpty,
        // University
        crate::routes::user::lookup::UserLookupResponse,
        crate::routes::user::lookup::BotLookup,
        crate::routes::user::lookup::UserBatchLookupBody,
        crate::routes::user::availability::calendars::LinkCalendar,
        crate::routes::bots::model::Bot,
        crate::routes::bots::model::BotList,
        crate::routes::bots::model::CreateBotRequest,
        crate::routes::bots::model::UpdateBotRequest,
        crate::routes::bots::apps::BotApp,
        crate::routes::bots::apps::BotAppList,
        crate::routes::bots::secrets::BotSecretEncryption,
        crate::routes::bots::secrets::BotSecretInfo,
        crate::routes::bots::connectors::BotConnectorSchema,
        crate::routes::bots::connectors::BotConnectorListSchema,
        crate::routes::bots::connectors::sign_in::ConnectorSignInSchema,
        crate::routes::bots::connectors::ConnectorEntries,
        crate::routes::bots::connectors::ConnectorCredential,
        crate::mail_ingress::bot_address::BotAddressView,
        crate::mail_ingress::bot_address::BotAddressClaim,
        crate::mail_ingress::bot_address::BotAddressAvailability,
        crate::mail_ingress::bot_address::BotMailDomain,
        crate::routes::bots::webhooks::BotWebhookInfo,
        crate::routes::bots::webhooks::BotWebhookList,
        crate::routes::bots::webhooks::IssuedBotWebhook,
        crate::routes::bots::webhooks::CreateBotWebhookRequest,
        crate::routes::bots::webhooks::UpdateBotWebhookRequest,
        crate::routes::bots::skills::BotSkillInfo,
        crate::routes::bots::skills::BotSkillList,
        crate::routes::bots::skills::CreateBotSkillRequest,
        crate::routes::bots::skills::UpdateBotSkillRequest,
        crate::routes::bots::skills::ImportBotSkillRequest,
        crate::routes::bots::skills::InstallBotSkillPackageRequest,
        crate::routes::bots::skills::BotSkillPackage,
        crate::routes::bots::image_credential::ImageModelCredential,
        crate::routes::bots::calendar::CalendarWakeInfo,
        crate::routes::bots::calendar::UpdateCalendarWakeRequest,
        crate::routes::bots::calendar_feed::CalendarFeed,
        crate::routes::bots::calendar_feed::UpdateCalendarFeed,
        crate::routes::bots::tasks::BotTaskConversation,
        crate::routes::bots::tasks::BotTaskInfo,
        crate::routes::bots::tasks::BotTaskList,
        crate::routes::bots::tasks::CreateBotTaskRequest,
        crate::routes::bots::tasks::UpdateBotTaskRequest,
        crate::routes::bots::tasks::FireBotTaskResponse,
        crate::routes::bots::tasks::BotTaskPlace,
        crate::routes::bots::places::WatchedPlaceInfo,
        crate::routes::bots::places::WatchedPlacesResponse,
        crate::routes::bots::places::PlaceCrossingRequest,
        crate::routes::bots::places::PlaceCrossingResponse,
        crate::routes::bots::fire::FiredTurn,
        crate::routes::bots::fire::TurnReply,
        crate::routes::bots::ask::AskBotRequest,
        crate::routes::bots::ask::ExecutorAskBotRequest,
        crate::bot_channels::routes::DiscordMessageRequest,
        crate::bot_channels::routes::DiscordSender,
        crate::bot_channels::routes::DiscordAttachment,
        crate::bot_channels::routes::ChannelPostedView,
        crate::bot_channels::routes::ChannelLinkView,
        crate::bot_channels::routes::ChannelLinkList,
        crate::routes::bots::talk::TalkRoster,
        crate::routes::bots::talk::TalkOrg,
        crate::routes::bots::talk::TalkRequest,
        crate::routes::bots::talk::TalkExchangeRequest,
        crate::routes::bots::talk::TalkExchange,
        crate::routes::bots::talk::TalkStatus,
        crate::routes::bots::talk::TalkAnswer,
        crate::routes::bots::talk::AskResult,
        crate::routes::bots::secrets::BotSecretList,
        crate::routes::bots::secrets::BotTurnSecret,
        crate::routes::bots::secrets::BotTurnSealedSecret,
        crate::routes::bots::secrets::UpsertBotSecretRequest,
        crate::routes::bots::import::ImportBotRequest,
        crate::routes::bots::import::ImportBotCheck,
        crate::routes::bots::import::ImportIssue,
        crate::routes::bots::import::ImportIssuePart,
        crate::routes::bots::workspace::BotWorkspace,
        crate::routes::bots::workspace::WorkspaceUploadRequest,
        crate::routes::bots::workspace::WorkspaceUpload,
        crate::routes::bots::turns::BotTurn,
        crate::routes::bots::turns::BotTurnList,
        crate::routes::bots::live_activities::RegisterLiveActivity,
        crate::routes::bots::notify::MessageOwnerRequest,
        crate::routes::bots::notify::MessageOwnerResponse,
        crate::routes::bots::people::BotContact,
        crate::routes::bots::people::BotContactList,
        crate::routes::bots::people::MessagePersonRequest,
        crate::routes::bots::people::MessagePersonResponse,
        crate::routes::bot_teams::model::CreateTeamRequest,
        crate::routes::bot_teams::model::PatchTeamRequest,
        crate::routes::bot_teams::model::AddPeopleRequest,
        crate::routes::bot_teams::model::SetRoleRequest,
        crate::routes::bot_teams::model::AddBotRequest,
        crate::routes::bot_teams::model::PinAppRequest,
        crate::routes::bot_teams::model::AcceptBotRequest,
        crate::routes::bot_teams::model::DirectAgreementRequest,
        crate::routes::bot_teams::model::BriefingResponse,
        crate::routes::bot_teams::model::ChatRequestBody,
        crate::routes::bot_teams::model::AcceptChatRequest,
        crate::routes::bot_teams::model::TeamPreviewRequest,
        crate::routes::bot_teams::model::ClassificationRequest,
        crate::routes::bots::rooms::RoomInviteRequest,
        crate::routes::bots::rooms::RoomInviteResponse,
        crate::routes::bots::avatar::PutBotAvatarRequest,
        crate::routes::bots::avatar::BotAvatar,
        crate::routes::bots::turns::TurnHostRequest,
        crate::routes::bots::turns::TurnStatusRequest,
        crate::routes::bots::notes::NoteSchema,
        crate::routes::bots::notes::NoteVersionSchema,
        crate::routes::bots::notes::NoteListSchema,
        crate::routes::bots::notes::NoteWriteSchema,
        crate::routes::bots::checkpoint::SaveCheckpoint,
        crate::routes::bots::checkpoint::CheckpointResponse,
        crate::routes::bots::turns::TurnWaitRequest,
        crate::routes::bots::turns::TurnWaitResponse,
        crate::routes::bots::turns::TurnHold,
        crate::routes::bots::runtime_token::BotRuntimeTokenRequest,
        crate::routes::bots::runtime_token::BotModelTokenRequest,
        crate::routes::bots::runtime_token::BotRuntimeToken,
        crate::routes::bots::memory::BotFactList,
        crate::routes::bots::memory::BotEntityList,
        crate::routes::bots::memory::EntityPatch,
        crate::routes::bots::memory::EntityMerge,
        crate::routes::bots::memory::BotEntityForgotten,
        crate::routes::bots::permissions::BotPermission,
        crate::routes::bots::tool_grants::BotToolGrant,
        crate::routes::bots::tool_grants::BotToolGrantList,
        crate::routes::bots::tool_grants::BotToolGrantKey,
        crate::routes::bots::tool_grants::BotToolGrantTouch,
        crate::routes::bots::tool_grants::BotToolGrantRemoved,
        crate::routes::bots::tool_grants::BotApprovalAnswer,
        crate::routes::bots::tool_grants::ParkTurnRequest,
        crate::routes::bots::permissions::BotPermissionList,
        crate::routes::bots::presence::BotPresence,
        crate::routes::bots::presence::PresenceState,
        crate::routes::bots::presence::HostReport,
        crate::routes::bots::presence::HostReportResult,
        crate::routes::app::fork::begin_online::BundleSummary,
        crate::routes::app::fork::upstream::SnapshotRequest,
        flow_like::app::upstream::UpstreamRequest,
        flow_like::app::upstream::UpstreamReview,
        flow_like::app::upstream::UpstreamItem,
        crate::utils::fork::upload::UploadIdInventory,
        crate::utils::fork::transfer::SignedFile,
        crate::routes::app::fork::offline_files::OfflineFilesPage,
        crate::routes::app::fork::upload_online::UploadFileRequest,
        crate::routes::app::fork::upload_online::UploadUrlsBody,
        crate::routes::app::fork::upload_online::UploadUrlsResponse,
        crate::routes::app::fork::upload_online::AdoptUploadResponse,
        crate::routes::inbox::model::Conversation,
        crate::routes::inbox::files::MintFileRequest,
        crate::routes::inbox::files::ConversationFileUpload,
        crate::routes::inbox::files::ConversationFileReady,
        crate::routes::inbox::files::ConversationFileDownload,
        crate::routes::inbox::model::ConversationList,
        crate::routes::inbox::model::ConversationMember,
        crate::routes::inbox::model::CreateConversationRequest,
        crate::routes::inbox::model::BotMemoryPolicy,
        crate::routes::inbox::model::RenameConversationRequest,
        crate::routes::inbox::model::SetConversationImageRequest,
        crate::routes::inbox::model::AddMembersRequest,
        crate::routes::inbox::model::PendingMember,
        crate::routes::inbox::invitations::Invitation,
        crate::routes::inbox::invitations::InvitationList,
        crate::routes::inbox::invitations::InviteRequest,
        crate::routes::inbox::invitations::InviteResponse,
        crate::routes::inbox::invitations::AcceptInvitationRequest,
        crate::routes::inbox::invitations::InvitationAnswer,
        crate::routes::inbox::invitations::SetLimitsRequest,
        crate::routes::inbox::invitations::MemberLimits,
        crate::routes::inbox::invitations::InvitableEntry,
        crate::routes::inbox::invitations::InvitableList,
        crate::routes::inbox::invitations::InviteMode,
        crate::routes::inbox::links::CreateConversationLinkRequest,
        crate::routes::inbox::links::JoinConversationLinkRequest,
        crate::routes::inbox::links::ConversationLink,
        crate::routes::inbox::links::ConversationLinkList,
        crate::routes::inbox::links::JoinedConversation,
        crate::routes::inbox::person_push::SetMuteRequest,
        crate::routes::inbox::person_push::MuteState,
        crate::routes::inbox::pins::SetPinRequest,
        crate::routes::inbox::pins::ConversationPinState,
        crate::routes::inbox::pins::PinnedMessage,
        crate::routes::inbox::pins::PinnedMessageList,
        crate::routes::inbox::stars::StarredMessage,
        crate::routes::inbox::stars::StarredMessageList,
        crate::routes::inbox::requests::HeldMessage,
        crate::routes::inbox::blocks::InboxBlock,
        crate::routes::inbox::blocks::InboxBlockList,
        crate::routes::inbox::model::InboxEntry,
        crate::routes::inbox::model::InboxEntriesPage,
        crate::routes::inbox::model::SendEntryRequest,
        crate::routes::inbox::model::TurnClaim,
        crate::routes::inbox::presence::ConversationTurn,
        crate::routes::inbox::presence::ConversationTurnList,
        crate::routes::inbox::presence::ConversationRealtimeParams,
        crate::routes::inbox::model::ConversationSegment,
        crate::routes::inbox::model::ConversationSegmentList,
        crate::routes::inbox::model::WriteSegmentRequest,
        crate::routes::inbox::model::MarkReadRequest,
        crate::routes::inbox::model::MarkReadResponse,
        crate::routes::inbox::model::InboxKey,
        crate::routes::inbox::model::InboxKeyList,
        crate::routes::inbox::model::RegisterInboxKeyRequest,
        crate::routes::inbox::import::ImportConversationRequest,
        crate::routes::inbox::import::ImportConversationEntry,
        crate::routes::inbox::import::ImportedDeletion,
        crate::routes::inbox::import::ImportConversationResponse,
        crate::routes::user::contacts::UserContactsResponse,
        crate::routes::course::courses::CourseListItem,
        crate::routes::course::courses::CourseUpsertBody,
        crate::routes::course::courses::CourseDetail,
        crate::routes::course::courses::CourseStructure,
        crate::routes::course::courses::ModuleWithLessons,
        crate::routes::course::courses::LessonSummary,
        crate::routes::course::courses::ListCoursesQuery,
        crate::routes::course::courses::CourseMediaItem,
        crate::routes::course::courses::CourseMediaQuery,
        crate::routes::course::courses::PushCourseMediaResponse,
        crate::routes::course::assets::CourseAssetView,
        crate::routes::course::assets::CourseAssetKind,
        crate::routes::course::assets::CreateCourseAssetBody,
        crate::routes::course::assets::CreateCourseAssetResponse,
        crate::routes::course::assets::UpdateCourseAssetBody,
        crate::routes::course::assets::ListCourseAssetsQuery,
        crate::routes::course::assets::OptimizeCourseAssetResponse,
        crate::routes::course::modules::ModuleUpsertBody,
        crate::routes::course::lessons::LessonUpsertBody,
        crate::routes::course::lessons::LessonWithChildren,
        crate::routes::course::challenges::ChallengeUpsertBody,
        crate::routes::course::challenges::ChallengeView,
        crate::routes::course::app_links::AppLinkUpsertBody,
        crate::routes::course::app_refs::AppRefUpsertBody,
        crate::routes::course::app_refs::AppRefView,
        crate::routes::course::attempts::AttemptSubmission,
        crate::routes::course::attempts::AttemptResult,
        crate::routes::course::attempts::ChallengeAttemptView,
        crate::routes::course::progress::UserLessonProgressView,
        crate::routes::course::certificates::CertificateView,
        crate::routes::course::paths::LearningPathView,
        crate::routes::course::paths::LearningPathStepView,
        crate::routes::course::paths::LearningPathUpsertBody,
        crate::routes::course::paths::LearningPathStepUpsertBody,
        crate::routes::course::leaderboard::LeaderboardEntry,
        crate::routes::course::leaderboard::OptInBody,
        crate::routes::course::weekly::CurrentWeekly,
        crate::routes::course::shared_app::OpenSharedAppResponse,
        crate::routes::course::shared_app::OpenSharedAppQuery,
        crate::routes::course::shared_app::SharedAppPackagesResponse,
        crate::routes::course::translate::TranslateQuery,
        crate::routes::course::translate::TranslateResponse,
        // Telemetry
        crate::routes::telemetry::TelemetryIngestPayload,
        crate::routes::flowscript::ReportFlowScriptApplyFailureBody,
        crate::routes::flowscript::ReportFlowScriptApplyFailureResponse,
        crate::routes::admin::telemetry::flowscript_failures::ListFlowScriptFailuresResponse,
        crate::routes::admin::telemetry::flowscript_failures::FlowScriptFailureDetailResponse,
        crate::routes::admin::telemetry::flowscript_failures::FlowScriptFailureRecord,
        crate::routes::admin::telemetry::flowscript_failures::FlowScriptFailureSummary,
        crate::routes::admin::telemetry::flowscript_failures::FlowScriptFailureFacet,
        crate::routes::telemetry::TelemetryEventPayload,
        crate::routes::telemetry::TelemetryIngestResponse,
        crate::routes::telemetry::errors::TelemetryErrorIngestPayload,
        crate::routes::telemetry::errors::TelemetryErrorPayload,
        crate::routes::telemetry::errors::TelemetryStackFramePayload,
        crate::routes::telemetry::errors::TelemetryBreadcrumbPayload,
        crate::routes::telemetry::errors::TelemetryErrorIngestResponse,
        crate::routes::telemetry::sessions::TelemetrySessionIngestPayload,
        crate::routes::telemetry::sessions::TelemetrySessionPayload,
        crate::routes::telemetry::sessions::TelemetrySessionIngestResponse,
        crate::routes::telemetry::spans::TelemetrySpanIngestPayload,
        crate::routes::telemetry::spans::TelemetrySpanPayload,
        crate::routes::telemetry::spans::TelemetrySpanIngestResponse,
        crate::routes::telemetry::performance::TelemetryPerfIngestPayload,
        crate::routes::telemetry::performance::TelemetryPerfMetricPayload,
        crate::routes::telemetry::performance::TelemetryPerfIngestResponse,
        crate::routes::telemetry::config::TelemetryConfigResponse,
        crate::routes::telemetry::config::TelemetrySamplingConfig,
        crate::routes::admin::telemetry::TelemetryOverviewResponse,
        crate::routes::admin::telemetry::TopEventBucket,
        crate::routes::admin::telemetry::SourceBucket,
        crate::routes::admin::telemetry::PlatformBucket,
        crate::routes::admin::telemetry::VersionBucket,
        crate::routes::admin::telemetry::TelemetryTimeseriesResponse,
        crate::routes::admin::telemetry::TelemetryTimeseriesPoint,
        crate::routes::admin::telemetry::CountryBucket,
        crate::routes::admin::telemetry::TelemetryEventRecord,
        crate::routes::admin::telemetry::ListTelemetryEventsResponse,
        crate::routes::admin::telemetry::TelemetryEngagementResponse,
        crate::routes::admin::telemetry::DauPoint,
        crate::routes::admin::telemetry::RetentionCohort,
        crate::routes::admin::telemetry::DropOffPath,
        crate::routes::admin::telemetry::TelemetryFlowPilotResponse,
        crate::routes::admin::telemetry::FlowPilotTotals,
        crate::routes::admin::telemetry::FlowPilotTrendPoint,
        crate::routes::admin::telemetry::FlowPilotFailureGroup,
        crate::routes::admin::telemetry::prompt_feedback::PromptFeedbackRecord,
        crate::routes::admin::telemetry::prompt_feedback::PromptFeedbackFacetCount,
        crate::routes::admin::telemetry::prompt_feedback::PromptFeedbackTrendPoint,
        crate::routes::admin::telemetry::prompt_feedback::PromptFeedbackSummary,
        crate::routes::admin::telemetry::prompt_feedback::PromptFeedbackFilters,
        crate::routes::admin::telemetry::prompt_feedback::ListPromptFeedbackResponse,
        crate::routes::admin::telemetry::prompt_feedback::PromptFeedbackDetailResponse,
        crate::routes::ai::global_chat::feedback::FlowPilotFeedbackBody,
        crate::routes::ai::global_chat::feedback::FlowPilotFeedbackResponse,
        crate::routes::admin::telemetry::issues::TelemetryIssueRecord,
        crate::routes::admin::telemetry::issues::ListTelemetryIssuesResponse,
        crate::routes::admin::telemetry::issues::TelemetryIssueEvent,
        crate::routes::admin::telemetry::issues::TelemetryIssueDetailResponse,
        crate::routes::admin::telemetry::issues::IssueTimeseriesPoint,
        crate::routes::admin::telemetry::issues::IssueReleaseBucket,
        crate::routes::admin::telemetry::issues::UpdateTelemetryIssuePayload,
        crate::routes::admin::telemetry::symbolicate::StackFrame,
        crate::routes::admin::telemetry::release_health::TelemetryReleaseRow,
        crate::routes::admin::telemetry::release_health::ListTelemetryReleasesResponse,
        crate::routes::admin::telemetry::release_health::ReleaseHealthTrendPoint,
        crate::routes::admin::telemetry::release_health::TelemetryReleaseHealthResponse,
        crate::routes::admin::telemetry::sourcemaps::UploadSourceMapPayload,
        crate::routes::admin::telemetry::sourcemaps::UploadSourceMapResponse,
        crate::routes::admin::telemetry::traces::TelemetryTraceRow,
        crate::routes::admin::telemetry::traces::ListTelemetryTracesResponse,
        crate::routes::admin::telemetry::traces::TelemetryTraceSpan,
        crate::routes::admin::telemetry::traces::TelemetryTraceDetailResponse,
        crate::routes::admin::telemetry::performance::PerfMetricSummary,
        crate::routes::admin::telemetry::performance::PerfTrendPoint,
        crate::routes::admin::telemetry::performance::PerfPathRow,
        crate::routes::admin::telemetry::performance::TelemetryPerformanceResponse,
        crate::routes::admin::telemetry::span_stats::SpanOperationStats,
        crate::routes::admin::telemetry::span_stats::TelemetrySpanStatsResponse,
        crate::routes::admin::telemetry::sweep::TelemetrySweepResponse,
        crate::routes::admin::telemetry::rollup::TelemetryRollupResponse,
        crate::routes::telemetry::llm::TelemetryLlmIngestPayload,
        crate::routes::telemetry::llm::TelemetryLlmCallPayload,
        crate::routes::telemetry::llm::TelemetryLlmIngestResponse,
        crate::routes::admin::telemetry::llm::LlmTotals,
        crate::routes::admin::telemetry::llm::LlmModelStats,
        crate::routes::admin::telemetry::llm::LlmProviderStats,
        crate::routes::admin::telemetry::llm::LlmOperationStats,
        crate::routes::admin::telemetry::llm::LlmErrorKindStats,
        crate::routes::admin::telemetry::llm::LlmTrendPoint,
        crate::routes::admin::telemetry::llm::TelemetryLlmResponse,
        crate::routes::admin::telemetry::alerts::TelemetryAlertRuleRecord,
        crate::routes::admin::telemetry::alerts::ListTelemetryAlertRulesResponse,
        crate::routes::admin::telemetry::alerts::TelemetryAlertEventRecord,
        crate::routes::admin::telemetry::alerts::ListTelemetryAlertEventsResponse,
        crate::routes::admin::telemetry::alerts::DeleteTelemetryAlertRuleResponse,
        crate::routes::admin::telemetry::alerts::EvaluateTelemetryAlertsResponse,
        crate::routes::admin::telemetry::alerts::CreateTelemetryAlertRulePayload,
        crate::routes::admin::telemetry::alerts::UpdateTelemetryAlertRulePayload,
        crate::routes::admin::telemetry::query::TelemetryQueryDefinition,
        crate::routes::admin::telemetry::query::TelemetryQueryMetric,
        crate::routes::admin::telemetry::query::TelemetryQueryFilter,
        crate::routes::admin::telemetry::query::TelemetryQueryResponse,
        crate::routes::admin::telemetry::saved_queries::TelemetrySavedQueryRecord,
        crate::routes::admin::telemetry::saved_queries::ListTelemetrySavedQueriesResponse,
        crate::routes::admin::telemetry::saved_queries::CreateTelemetrySavedQueryPayload,
        crate::routes::admin::telemetry::saved_queries::UpdateTelemetrySavedQueryPayload,
        crate::routes::admin::telemetry::dashboards::TelemetryDashboardRecord,
        crate::routes::admin::telemetry::dashboards::ListTelemetryDashboardsResponse,
        crate::routes::admin::telemetry::dashboards::CreateTelemetryDashboardPayload,
        crate::routes::admin::telemetry::dashboards::UpdateTelemetryDashboardPayload,
        crate::utils::fork::ForkIdMap,
        crate::utils::fork::ForkPolicy,
        crate::utils::fork::ForkDatabaseMode,
        crate::utils::fork::db_schema::ForkTableSchema,
        crate::utils::fork::preview::ForkCategorySize,
        crate::utils::fork::preview::ForkSizeBreakdown,
        crate::routes::app::internal::change_appearance::AppearanceResponse,
        crate::routes::app::internal::change_legal::LegalLinksResponse,
        crate::routes::app::internal::change_forking::ForkSettingsResponse,
        crate::routes::app::internal::change_bot_access::BotAccessSettings,
        crate::routes::app::interface_approval::InterfaceApproval,
        crate::routes::app::showcase::types::ShowcaseSettings,
        crate::routes::app::showcase::types::ShowcaseToggle,
        crate::routes::app::showcase::types::ShowcaseDataSettings,
        crate::routes::app::showcase::types::ShowcaseTriggerSettings,
        crate::routes::app::showcase::types::ShowcasePageSettings,
        crate::routes::app::showcase::types::ShowcaseHoodSettings,
        crate::routes::app::showcase::types::ShowcaseActivitySettings,
        crate::routes::app::showcase::types::AppShowcase,
        crate::routes::app::showcase::types::ShowcaseSource,
        crate::routes::app::showcase::types::ShowcaseEvent,
        crate::routes::app::showcase::types::ShowcaseEventTechnical,
        crate::routes::app::showcase::types::ShowcaseFlow,
        crate::routes::app::showcase::types::ShowcaseOutlineNode,
        crate::routes::app::showcase::types::ShowcasePage,
        crate::routes::app::showcase::types::ShowcaseWidget,
        crate::routes::app::showcase::types::ShowcaseTemplate,
        crate::routes::app::showcase::types::ShowcaseModel,
        crate::routes::app::showcase::types::ShowcasePackage,
        crate::routes::app::showcase::types::ShowcaseOAuth,
        crate::routes::app::showcase::types::ShowcaseHood,
        crate::routes::app::showcase::types::ShowcaseRunDay,
        crate::routes::app::showcase::types::ShowcaseVersion,
        crate::routes::app::showcase::types::ShowcaseActivity,
        crate::routes::app::fork::preview::ForkPreviewTarget,
        crate::utils::fork::job::ForkJobView,
        // Deletion schemas
        crate::deletion::AcceptedDeletion,
        crate::deletion::QueueReport,
        crate::routes::admin::deletions::DeletionJobView,
        crate::routes::admin::deletions::DeletionJobDetail,
        crate::routes::admin::deletions::DeletionStepView,
        crate::routes::admin::deletions::ListDeletionJobsResponse,
    ))
)]
pub struct ApiDoc;

#[cfg(test)]
mod tests {
    use super::{ApiDoc, device_docs};
    use flow_like_types::Value;
    use utoipa::OpenApi;

    fn collect_refs(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, entry) in map {
                    if key == "$ref"
                        && let Some(reference) = entry.as_str()
                    {
                        out.push(reference.to_string());
                    }
                    collect_refs(entry, out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect_refs(item, out);
                }
            }
            _ => {}
        }
    }

    /// A response body or request body referencing a type that was never added to
    /// `components(schemas(...))` produces a dangling `$ref`, which breaks every
    /// generated SDK. This catches the omission at test time instead of at codegen.
    #[test]
    fn every_schema_reference_is_registered() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        let schemas = spec
            .get("components")
            .and_then(|c| c.get("schemas"))
            .and_then(|s| s.as_object())
            .expect("spec exposes component schemas");

        let mut refs = Vec::new();
        collect_refs(&spec, &mut refs);

        let dangling: Vec<&String> = refs
            .iter()
            .filter(|reference| {
                reference
                    .strip_prefix("#/components/schemas/")
                    .is_some_and(|name| !schemas.contains_key(name))
            })
            .collect();

        assert!(
            dangling.is_empty(),
            "unregistered schema references: {:?}",
            dangling
        );
    }

    #[test]
    fn page_prerun_documents_get_and_governed_post_contracts() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        let prerun = spec
            .pointer("/paths/~1apps~1{app_id}~1events~1{event_id}~1prerun")
            .and_then(Value::as_object)
            .expect("Page prerun path is documented");

        assert!(prerun.contains_key("get"), "Page prerun GET is missing");
        let post = prerun
            .get("post")
            .expect("governed Page prerun POST is missing");
        assert_eq!(
            post.pointer("/requestBody/content/application~1json/schema/$ref")
                .and_then(Value::as_str),
            Some("#/components/schemas/PrerunPageEventRequest")
        );
        assert_eq!(
            spec.pointer(
                "/components/schemas/PrerunPageEventRequest/properties/page_trigger/$ref",
            )
            .and_then(Value::as_str),
            Some("#/components/schemas/PageTrigger")
        );
    }

    #[test]
    fn widget_policy_documents_declared_and_runtime_describe_and_grants() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        let policy = spec
            .pointer(
                "/paths/~1registry~1package~1{package_id}~1widget-policy~1{version}~1{widget_id}",
            )
            .and_then(Value::as_object)
            .expect("widget policy path is documented");
        assert!(policy.contains_key("get"), "declared describe is missing");
        assert_eq!(
            policy
                .get("post")
                .and_then(|post| {
                    post.pointer("/requestBody/content/application~1json/schema/$ref")
                })
                .and_then(Value::as_str),
            Some("#/components/schemas/WidgetPolicyDescribeRequest")
        );
        for property in [
            "networkInputs",
            "platformStorage",
            "runtime",
            "engine",
            "network",
        ] {
            assert!(
                spec.pointer(&format!(
                    "/components/schemas/WidgetPolicyDescriptor/properties/{property}"
                ))
                .is_some(),
                "descriptor property {property} is missing"
            );
        }
        for property in ["appId", "runtimeSources"] {
            assert!(
                spec.pointer(&format!(
                    "/components/schemas/WidgetGrantRequest/properties/{property}"
                ))
                .is_some(),
                "grant request property {property} is missing"
            );
        }
        assert!(
            spec.pointer("/components/schemas/WidgetGrantResponse/properties/runtime")
                .is_some()
        );
    }

    #[test]
    fn hosted_media_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        for (path, tag) in [
            ("/audio/transcriptions", "audio"),
            ("/audio/speech", "audio"),
            ("/images/generations", "images"),
        ] {
            let operation = &spec["paths"][path]["post"];
            assert_eq!(operation["tags"][0], tag, "missing media route {path}");
            assert!(operation["requestBody"]["content"]["application/json"].is_object());
            assert!(operation["responses"]["200"].is_object());
        }
    }

    #[test]
    fn telemetry_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        let paths = spec
            .get("paths")
            .and_then(|p| p.as_object())
            .expect("spec exposes paths");

        for path in [
            "/telemetry/events",
            "/telemetry/errors",
            "/telemetry/sessions",
            "/telemetry/spans",
            "/telemetry/performance",
            "/telemetry/config",
            "/admin/telemetry/prompt-feedback",
            "/admin/telemetry/prompt-feedback/{feedback_id}",
            "/admin/telemetry/issues",
            "/admin/telemetry/issues/{issue_id}",
            "/admin/telemetry/releases",
            "/admin/telemetry/release-health",
            "/admin/telemetry/sourcemaps",
            "/admin/telemetry/traces",
            "/admin/telemetry/traces/{trace_id}",
            "/admin/telemetry/performance",
            "/admin/telemetry/span-stats",
            "/admin/telemetry/sweep",
            "/admin/telemetry/rollup",
            "/telemetry/llm",
            "/admin/telemetry/llm",
            "/admin/telemetry/alerts",
            "/admin/telemetry/alerts/events",
            "/admin/telemetry/alerts/evaluate",
            "/admin/telemetry/alerts/{rule_id}",
            "/admin/telemetry/alerts/{event_id}/ack",
            "/admin/telemetry/query",
            "/admin/telemetry/saved-queries",
            "/admin/telemetry/saved-queries/{query_id}",
            "/admin/telemetry/dashboards",
            "/admin/telemetry/dashboards/{dashboard_id}",
        ] {
            assert!(paths.contains_key(path), "missing OpenAPI path '{}'", path);
        }
    }

    /// Nine `202` bodies tell callers to follow the job on these endpoints; an
    /// endpoint missing here is missing from every generated SDK.
    #[test]
    fn deletion_and_fork_job_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        let paths = spec
            .get("paths")
            .and_then(|p| p.as_object())
            .expect("spec exposes paths");

        for (path, method) in [
            ("/admin/deletions", "get"),
            ("/admin/deletions/run", "post"),
            ("/admin/deletions/{job_id}", "get"),
            ("/admin/deletions/{job_id}/retry", "post"),
            ("/apps/fork/jobs/{job_id}", "get"),
        ] {
            let entry = paths
                .get(path)
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("missing OpenAPI path '{path}'"));
            assert!(
                entry.contains_key(method),
                "OpenAPI path '{path}' has no '{method}' operation"
            );
        }
    }

    #[test]
    fn teams_bot_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        for (path, method, operation) in [
            (
                "/apps/{app_id}/events/{event_id}/teams",
                "get",
                "get_teams_bot",
            ),
            (
                "/apps/{app_id}/events/{event_id}/teams",
                "put",
                "setup_teams_bot",
            ),
            (
                "/apps/{app_id}/events/{event_id}/teams",
                "delete",
                "disconnect_teams_bot",
            ),
            (
                "/apps/{app_id}/events/{event_id}/teams/rotate",
                "post",
                "rotate_teams_bot_secret",
            ),
            (
                "/apps/{app_id}/events/{event_id}/teams/package",
                "get",
                "download_teams_app_package",
            ),
            (
                "/apps/{app_id}/events/{event_id}/teams/access",
                "get",
                "check_teams_bot_access",
            ),
            (
                "/sink/trigger/teams/{connection_id}",
                "post",
                "receive_teams_activity",
            ),
            (
                "/sink/trigger/teams/{connection_id}/consent",
                "get",
                "teams_admin_consent_result",
            ),
            (
                "/execution/apps/{app_id}/teams/send",
                "post",
                "send_teams_message",
            ),
            (
                "/execution/apps/{app_id}/teams/messages",
                "post",
                "get_teams_messages",
            ),
            (
                "/execution/apps/{app_id}/teams/members",
                "post",
                "get_teams_members",
            ),
        ] {
            assert_eq!(
                spec.pointer(&format!(
                    "/paths/{}/{method}/operationId",
                    path.replace('/', "~1")
                ))
                .and_then(Value::as_str),
                Some(operation),
                "{method} {path}"
            );
        }
    }

    #[test]
    fn mail_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        for (path, method) in [
            ("/apps/{app_id}/events/{event_id}/email-address", "get"),
            ("/apps/{app_id}/events/{event_id}/email-address", "put"),
            ("/apps/{app_id}/mail/send", "post"),
            ("/apps/{app_id}/mail/reply", "post"),
            ("/execution/apps/{app_id}/mail/send", "post"),
            ("/execution/apps/{app_id}/mail/reply", "post"),
            ("/sink/mail/recipients/{address}", "get"),
            ("/sink/mail/ingest", "post"),
            ("/sink/mail/dispatch", "post"),
        ] {
            assert!(
                spec.pointer(&format!("/paths/{}/{method}", path.replace('/', "~1")))
                    .is_some(),
                "missing OpenAPI operation {method} {path}"
            );
        }
        for path in [
            "/apps/{app_id}/mail/send",
            "/execution/apps/{app_id}/mail/reply",
        ] {
            assert!(
                spec.pointer(&format!(
                    "/paths/{}/post/responses/429/headers/Retry-After",
                    path.replace('/', "~1")
                ))
                .is_some(),
                "{path} documents no Retry-After header"
            );
        }
    }

    #[test]
    fn executor_model_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        for path in [
            "/execution/apps/{app_id}/models/chat/completions",
            "/execution/apps/{app_id}/models/systemone",
            "/sink/trigger/geofence/{event_id}",
        ] {
            assert!(
                spec.pointer(&format!("/paths/{}/post", path.replace('/', "~1")))
                    .is_some(),
                "missing OpenAPI operation post {path}"
            );
        }
    }

    /// Shadow and regression runs get 403 SHADOW_SIDE_EFFECT_REFUSED from these routes.
    #[test]
    fn shadow_refusing_routes_document_forbidden() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        let locked = [
            "upload",
            "commit",
            "abort",
            "retention",
            "legal-hold",
            "auto-delete",
            "purge",
        ]
        .map(|operation| {
            (
                format!("/execution/apps/{{app_id}}/locked/{operation}"),
                "post",
            )
        });
        for (path, method) in [
            ("/apps/{app_id}/cache".to_string(), "put"),
            ("/apps/{app_id}/cache".to_string(), "delete"),
            ("/apps/{app_id}/cache/namespace".to_string(), "delete"),
            ("/apps/{app_id}/notifications/create".to_string(), "post"),
            (
                "/apps/{app_id}/connections/{target_app_id}/token".to_string(),
                "post",
            ),
            ("/oauth/refresh/{provider_id}".to_string(), "post"),
        ]
        .into_iter()
        .chain(locked)
        {
            assert!(
                spec.pointer(&format!(
                    "/paths/{}/{method}/responses/403",
                    path.replace('/', "~1")
                ))
                .is_some(),
                "{method} {path} documents no 403"
            );
        }
    }

    #[test]
    fn executor_widget_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        for path in [
            "/execution/apps/{app_id}/widgets",
            "/execution/apps/{app_id}/package-widgets",
            "/execution/apps/{app_id}/user",
        ] {
            assert!(
                spec.pointer(&format!("/paths/{}/get", path.replace('/', "~1")))
                    .is_some(),
                "missing OpenAPI operation get {path}"
            );
        }
    }

    #[test]
    fn executor_bit_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        for (method, path) in [
            ("get", "/execution/apps/{app_id}/hub"),
            ("get", "/execution/apps/{app_id}/bits/{bit_id}"),
            ("post", "/execution/apps/{app_id}/bits"),
        ] {
            assert!(
                spec.pointer(&format!("/paths/{}/{method}", path.replace('/', "~1")))
                    .is_some(),
                "missing OpenAPI operation {method} {path}"
            );
        }
    }

    /// The admin dashboard, the app audit page and the SDKs read these shapes.
    #[test]
    fn audit_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        let paths = spec
            .get("paths")
            .and_then(|p| p.as_object())
            .expect("spec exposes paths");

        for (path, method) in [
            ("/audit/records", "get"),
            ("/audit/verify", "get"),
            ("/audit/verify/epochs", "get"),
            ("/audit/head", "get"),
            ("/audit/head/check", "post"),
            ("/admin/logs/chain-status", "get"),
            ("/apps/{app_id}/audit/export", "get"),
            ("/apps/{app_id}/audit/webhook", "get"),
            ("/apps/{app_id}/audit/webhook", "put"),
            ("/apps/{app_id}/audit/webhook", "delete"),
            ("/apps/{app_id}/audit/webhook/rotate", "post"),
        ] {
            let entry = paths
                .get(path)
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("missing OpenAPI path '{path}'"));
            assert!(
                entry.contains_key(method),
                "OpenAPI path '{path}' has no '{method}' operation"
            );
        }
    }
    /// The storefront, the admin editor and the SDKs read these shapes. utoipa 5.4 ignores
    /// `rename_all_fields`, so the placement variants must spell their camelCase fields themselves.
    #[test]
    fn explore_paths_are_documented() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        let paths = spec
            .get("paths")
            .and_then(|p| p.as_object())
            .expect("spec exposes paths");

        for (path, method) in [
            ("/store/explore", "get"),
            ("/store/explore/search", "get"),
            ("/admin/explore", "get"),
            ("/admin/explore/placements", "post"),
            ("/admin/explore/placements/{id}", "put"),
            ("/admin/explore/placements/{id}", "delete"),
            ("/admin/explore/order", "put"),
            ("/admin/explore/publish", "post"),
            ("/admin/explore/discard", "post"),
            ("/admin/explore/preview", "get"),
            ("/admin/explore/media", "get"),
        ] {
            let entry = paths
                .get(path)
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("missing OpenAPI path '{path}'"));
            assert!(
                entry.contains_key(method),
                "OpenAPI path '{path}' has no '{method}' operation"
            );
        }

        let content = serde_json::to_string(
            spec.pointer("/components/schemas/PlacementContent")
                .expect("PlacementContent is registered"),
        )
        .unwrap();
        for field in [
            "ctaLabel",
            "ctaHref",
            "imageUrl",
            "rotationSeconds",
            "autoFill",
        ] {
            assert!(
                content.contains(&format!("\"{field}\"")),
                "PlacementContent does not expose {field}"
            );
        }
        assert!(!content.contains("cta_label") && !content.contains("rotation_seconds"));
        assert!(
            spec.pointer("/paths/~1store~1explore~1search/get/parameters")
                .and_then(Value::as_array)
                .is_some_and(|parameters| parameters
                    .iter()
                    .any(|parameter| parameter.get("name") == Some(&Value::from("type"))))
        );
        for (path, name) in [
            ("/store/explore", "dev"),
            ("/store/explore/search", "dev"),
            ("/store/explore/search", "verified"),
            ("/admin/explore/preview", "dev"),
            ("/admin/explore/preview", "signed_in"),
        ] {
            let schema = spec
                .pointer(&format!(
                    "/paths/{}/get/parameters",
                    path.replace('/', "~1")
                ))
                .and_then(Value::as_array)
                .and_then(|parameters| {
                    parameters
                        .iter()
                        .find(|parameter| parameter.get("name") == Some(&Value::from(name)))
                })
                .and_then(|parameter| parameter.get("schema"))
                .map(Value::to_string)
                .unwrap_or_else(|| panic!("{path} documents no '{name}' parameter"));
            assert!(
                schema.contains("\"boolean\"") && !schema.contains("\"string\""),
                "{path} documents '{name}' as {schema}"
            );
        }
    }

    #[test]
    fn device_docs_are_merged_into_api_doc() {
        let spec: Value = serde_json::to_value(ApiDoc::openapi()).expect("spec serializes");
        assert!(
            spec.pointer("/tags")
                .and_then(Value::as_array)
                .is_some_and(|tags| tags
                    .iter()
                    .any(|tag| tag.get("name") == Some(&Value::from("devices")))),
            "the devices tag is missing"
        );
        for doc in device_docs() {
            let doc: Value = serde_json::to_value(doc).expect("device doc serializes");
            assert_eq!(
                shadowed(&spec, &doc),
                Vec::<String>::new(),
                "device operations or schemas are missing from ApiDoc or clash with another name"
            );
        }
    }

    /// Operations and schemas of `doc` that `spec` lacks or documents differently. `merge`
    /// keeps the first operation and schema of a name, so a clash documents the wrong body.
    fn shadowed(spec: &Value, doc: &Value) -> Vec<String> {
        const METHODS: [&str; 8] = [
            "get", "put", "post", "delete", "patch", "head", "options", "trace",
        ];
        let entries = |pointer: &str| doc.pointer(pointer).and_then(Value::as_object);
        let operations = entries("/paths")
            .into_iter()
            .flatten()
            .flat_map(|(path, item)| {
                item.as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(method, _)| METHODS.contains(&method.as_str()))
                    .map(move |(method, operation)| {
                        (
                            format!("/paths/{}/{method}", path.replace('/', "~1")),
                            format!("{method} {path}"),
                            operation,
                        )
                    })
            });
        let schemas = entries("/components/schemas")
            .into_iter()
            .flatten()
            .map(|(name, schema)| {
                (
                    format!("/components/schemas/{name}"),
                    format!("schema {name}"),
                    schema,
                )
            });
        operations
            .chain(schemas)
            .filter(|(pointer, _, expected)| spec.pointer(pointer) != Some(*expected))
            .map(|(_, label, _)| label)
            .collect()
    }

    #[test]
    fn a_device_doc_that_clashes_with_an_earlier_one_is_detected() {
        use utoipa::openapi::{
            ComponentsBuilder, HttpMethod, ObjectBuilder, OpenApiBuilder, PathItem, PathsBuilder,
            path::OperationBuilder,
        };
        let doc = |text: &str| {
            OpenApiBuilder::new()
                .paths(PathsBuilder::new().path(
                    "/devices/usage",
                    PathItem::new(
                        HttpMethod::Get,
                        OperationBuilder::new().description(Some(text)),
                    ),
                ))
                .components(Some(
                    ComponentsBuilder::new()
                        .schema("Usage", ObjectBuilder::new().description(Some(text)))
                        .build(),
                ))
                .build()
        };
        let value = |doc| serde_json::to_value(doc).expect("doc serializes");
        let mut merged = doc("first");
        merged.merge(doc("second"));
        let merged = value(merged);
        assert_eq!(
            shadowed(&merged, &value(doc("first"))),
            Vec::<String>::new()
        );
        assert_eq!(
            shadowed(&merged, &value(doc("second"))),
            ["get /devices/usage", "schema Usage"]
        );
    }
}
