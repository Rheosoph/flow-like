//! One authenticated read for the `/use` surface.
//!
//! A route is an Event selection. When the Event has a custom page, it pins both the board and
//! optionally a board version that own it. Keeping those reads together prevents a client from
//! accidentally combining a fresh Event with a page from a different board snapshot.
//!
//! A page Event with Live variants is canaried here (WP6b): the served target is resolved once,
//! before any artifact is derived, and the sealed `page_execution` claims minted from it pin the
//! viewer's session to that target for every later action.

use crate::{
    ensure_fresh_permission,
    error::ApiError,
    execution::variant::{self, ResolvedTarget, SplitKey},
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    routes::app::{
        events::current_inputs::event_with_current_inputs,
        events::db::{
            filter_event_list_execution, filter_event_secrets, get_event_from_db_opt,
            get_event_with_fallback_opt, get_events_for_app, get_events_with_fallback,
            is_listed_event_type, is_user_facing_event, redact_page_event_board_metadata,
        },
        events::page_trigger::{ResolvedPageContract, resolve_page_contract_for_bootstrap},
        events::prerun_event::{PrerunEventResponse, page_prerun_response},
        page::get_page::{if_none_match_matches, page_etag},
    },
    state::AppState,
};
use axum::{
    Extension,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use flow_like::a2ui::ElementDemand;
use flow_like::a2ui::widget::Page;
use flow_like::app::App;
use flow_like::flow::compiled::prerun::{decorate_page_actions, redact_page_execution_routes};
use flow_like::flow::event::Event;
use flow_like_types::anyhow;
use serde::{Deserialize, Serialize};
use tracing::Instrument;
use utoipa::{IntoParams, ToSchema};

const BOOTSTRAP_CACHE: &str = "private, no-cache";

#[derive(Debug, Deserialize, IntoParams, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapQuery {
    /// A `/use` route path. When present, it takes precedence over `eventId`.
    pub route: Option<String>,
    /// Direct Event target for links that do not name a route.
    #[serde(alias = "event_id")]
    pub event_id: Option<String>,
    /// Pin a page Event to `stable` or a named live variant instead of the weighted split.
    #[serde(default, rename = "__variant")]
    pub variant: Option<String>,
    /// How many cloud executors to start for the runs this page open is about to send (its
    /// onLoad and widget startup actions). Sent by web clients; capped server-side.
    #[serde(default)]
    pub warm: Option<usize>,
}

/// Upper bound for `BootstrapQuery::warm`: one page open's onLoad plus its first widget runs.
const MAX_WARM_EXECUTORS: usize = 4;

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapResponse {
    /// The resolved route after `/use`-compatible normalization. Direct Event targets without a
    /// route leave this empty rather than pretending they are the app default.
    pub canonical_route: Option<String>,
    /// True when a non-root requested route was not mapped and the default route was selected.
    pub route_miss: bool,
    #[schema(value_type = Object)]
    pub event: Event,
    /// The exact Event-bound custom page. Runnable Events without a custom page return `null`.
    #[schema(value_type = Object)]
    pub page: Option<Page>,
    /// BLAKE3 of the encoded page payload, or `null` when the Event has no custom page. This is
    /// for a surface cache that is independent of Event metadata and HTTP freshness.
    pub revision: Option<String>,
    /// Revision of the Page execution authority map. Clients return this with
    /// lifecycle and static action invocations.
    pub execution_revision: Option<String>,
    /// Page elements the Event's board reads (`selectors`) and whether it also resolves
    /// element references at run time (`dynamic`). Page runs send the matching elements
    /// with the invocation; anything else is requested from the live page.
    #[schema(value_type = Option<Object>)]
    pub element_demand: Option<ElementDemand>,
    /// The app-wide stylesheet, injected above every page surface and scoped to
    /// the app root. Delivered here rather than read from the owner-gated
    /// appearance route, because an ordinary viewer holds only `ExecuteEvents`.
    pub app_custom_css: Option<String>,
    /// The live variant this bootstrap was served from, or `null` for the primary.
    /// Informational: the server pins this session's page triggers itself — lifecycle and
    /// static actions through the `execution_revision` they echo back, dynamic actions
    /// through the sealed page-execution claims in their capability.
    pub served_variant: Option<String>,
    /// What `POST …/events/{event_id}/prerun` answers for this page's onLoad at
    /// `execution_revision`, so the page can start its onLoad without that round trip.
    /// `null` when the page has no onLoad or the caller could not run it.
    #[schema(value_type = Option<Object>)]
    pub on_load_prerun: Option<PrerunEventResponse>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RouteResolution {
    event_index: Option<usize>,
    route_miss: bool,
}

/// This is deliberately the same canonical form as the `/use` client resolver. Case remains
/// significant, while links may omit a leading slash, contain a query/fragment, or retain a
/// trailing slash from an older saved route.
pub(crate) fn normalize_route_path(path: &str) -> String {
    let raw = path.trim();
    if raw.is_empty() {
        return "/".to_string();
    }
    let without_fragment = raw.split('#').next().unwrap_or_default();
    let without_query = without_fragment.split('?').next().unwrap_or_default();
    let with_leading_slash = if without_query.starts_with('/') {
        without_query.to_string()
    } else {
        format!("/{without_query}")
    };
    let without_trailing_slashes = with_leading_slash.trim_end_matches('/');
    if without_trailing_slashes.is_empty() {
        "/".to_string()
    } else {
        without_trailing_slashes.to_string()
    }
}

/// The route an Event answers: its own mapping, or `/` for the app default without one.
pub(crate) fn canonical_route(route: Option<&str>, is_default: bool) -> Option<String> {
    route
        .filter(|route| !route.trim().is_empty())
        .map(normalize_route_path)
        .or_else(|| is_default.then(|| "/".to_string()))
}

fn canonical_event_route(event: &Event) -> Option<String> {
    canonical_route(event.route.as_deref(), event.is_default)
}

/// Preserve the client resolver's precedence rules: an explicit root mapping wins over a
/// synthesized default mapping, and the first Event wins when legacy data contains duplicates.
fn resolve_route(events: &[Event], requested_route: &str) -> RouteResolution {
    let requested_route = normalize_route_path(requested_route);
    let default = events
        .iter()
        .position(|event| {
            event
                .route
                .as_deref()
                .is_some_and(|route| normalize_route_path(route) == "/")
        })
        .or_else(|| {
            events.iter().position(|event| {
                event.is_default
                    && event
                        .route
                        .as_deref()
                        .is_none_or(|route| route.trim().is_empty())
            })
        });

    if requested_route == "/" {
        return RouteResolution {
            event_index: default,
            route_miss: false,
        };
    }

    let matched = events.iter().position(|event| {
        event
            .route
            .as_deref()
            .is_some_and(|route| normalize_route_path(route) == requested_route)
    });

    RouteResolution {
        event_index: matched.or(default),
        route_miss: matched.is_none(),
    }
}

/// Resolve which page target this viewer is served (WP6b). An explicit pin wins; otherwise the
/// caller subject is the split key so one user keeps seeing the same variant across bootstraps,
/// with a fresh per-request draw only for principals that have no subject. Non-page Events are
/// untouched here — their canary is resolved at dispatch.
fn resolve_served_target(
    event: &Event,
    pin: Option<&str>,
    caller_subject: Option<&str>,
) -> Result<ResolvedTarget, ApiError> {
    if event.default_page_id.is_none() {
        // Chat/form bootstraps never resolve variants, but a supplied pin must
        // still be a real Live variant (or `stable`) so a stale or garbage pin
        // fails loudly here exactly as it does on every invoke path.
        if let Some(pin) = pin.map(str::trim).filter(|pin| !pin.is_empty())
            && pin != variant::STABLE_VARIANT
        {
            variant::explicit_selection(event, Some(pin), None).map_err(ApiError::bad_request)?;
        }
        return Ok(ResolvedTarget::primary(event));
    }
    let split_key = match caller_subject.filter(|subject| !subject.trim().is_empty()) {
        Some(subject) => SplitKey {
            source: variant::SPLIT_SOURCE_SUBJECT,
            value: subject.to_string(),
        },
        None => SplitKey {
            source: variant::SPLIT_SOURCE_RUN_ID,
            value: flow_like_types::create_id(),
        },
    };
    variant::resolve_page_target(event, pin, &split_key).map_err(ApiError::bad_request)
}

/// The Event projection every bootstrap serves: no secrets, execution targets, or server-side
/// case-key mappings. The mappings are a `HashMap` the client never reads, and their per-instance
/// iteration order would otherwise change the response body, and so its ETag, on every request.
pub(crate) fn bootstrap_event(event: Event) -> Event {
    let mut event = filter_event_list_execution(filter_event_secrets(event));
    event.correlation_mappings = None;
    event
}

#[allow(clippy::too_many_arguments)]
fn bootstrap_response(
    event: Event,
    page: Option<Page>,
    app_custom_css: Option<String>,
    execution_revision: Option<String>,
    element_demand: Option<ElementDemand>,
    on_load_prerun: Option<PrerunEventResponse>,
    served_variant: Option<String>,
    canonical_route: Option<String>,
    route_miss: bool,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let revision = page
        .as_ref()
        .map(|page| {
            flow_like_types::json::to_vec(page)
                .map(|page_bytes| blake3::hash(&page_bytes).to_hex().to_string())
                .map_err(|error| {
                    ApiError::internal_error(anyhow!("failed to encode page: {error}"))
                })
        })
        .transpose()?;
    let body = flow_like_types::json::to_vec(&BootstrapResponse {
        canonical_route,
        route_miss,
        event,
        page,
        revision,
        app_custom_css,
        execution_revision,
        element_demand,
        served_variant,
        on_load_prerun,
    })
    .map_err(|error| ApiError::internal_error(anyhow!("failed to encode bootstrap: {error}")))?;
    // The HTTP validator covers the entire sanitized document. A permission-safe Event change,
    // route correction, or page rewrite can therefore never receive a stale 304 response.
    let etag = page_etag(&body);

    if if_none_match_matches(headers, &etag) {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag.as_str()),
                (header::CACHE_CONTROL, BOOTSTRAP_CACHE),
                (header::VARY, header::AUTHORIZATION.as_str()),
            ],
        )
            .into_response());
    }

    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::ETAG, etag.as_str()),
            (header::CACHE_CONTROL, BOOTSTRAP_CACHE),
            (header::VARY, header::AUTHORIZATION.as_str()),
        ],
        body,
    )
        .into_response())
}

#[utoipa::path(
    get,
    path = "/apps/{app_id}/pages/bootstrap",
    tag = "pages",
    security(("bearer_auth" = []), ("api_key" = []), ("pat" = [])),
    description = "Resolve a /use route or direct Event and return its active, sanitized Event and optional exact bound custom page. A page Event with live variants is served from the variant the caller is assigned to.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        BootstrapQuery,
        ("x-flow-like-variant" = Option<String>, Header, description = "Pin a page Event to `stable` or a named live variant")
    ),
    responses(
        (status = 200, description = "Resolved Event bootstrap, with a page when the Event owns one", body = BootstrapResponse),
        (status = 304, description = "The cached bootstrap document is still current"),
        (status = 400, description = "The requested variant pin is not `stable` or a live variant of the Event"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "No active route or Event was found")
    )
)]
#[tracing::instrument(
    name = "GET /apps/{app_id}/pages/bootstrap",
    skip(state, user, params, headers)
)]
pub async fn bootstrap(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Query(params): Query<BootstrapQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let permission =
        ensure_fresh_permission!(user, &app_id, &state, RolePermissions::ExecuteEvents);
    let can_read_events = permission.has_permission(RolePermissions::ReadEvents);
    let principal_id = permission.identifier();
    let is_visible_runtime_event = |event: &Event| {
        event.active
            && is_listed_event_type(&event.event_type)
            && (can_read_events || is_user_facing_event(event))
    };
    let context = ServeContext {
        state: &state,
        app_id: &app_id,
        pin: variant::pin_from_request(&headers, params.variant.clone()),
        caller_subject: permission.effective_user_id().ok(),
        can_use_direct_board: permission.has_permission(RolePermissions::ReadBoards)
            && permission.has_permission(RolePermissions::ExecuteBoards),
        can_prerun_page: permission.person_user_id().is_ok(),
    };

    // The app manifest only feeds the stylesheet and the bucket fallback of an absent event
    // mirror, so its read overlaps the mirrored lookup and the page contract.
    let load_app =
        state
            .master_app(&principal_id, &app_id, &state)
            .instrument(tracing::info_span!(
                target: "flow_like::observability",
                "bootstrap.app.load"
            ));
    let serve_mirrored = async {
        match mirrored_event(&state, &app_id, &params, &is_visible_runtime_event).await? {
            Some((event, route_miss)) => Ok(Some((context.serve(event).await?, route_miss))),
            None => Ok::<_, ApiError>(None),
        }
    };
    // The page's runs follow this response within a second; executors started now are past
    // their cold start by then. Runs dispatch under the same user, so the same tenant.
    let warm = async {
        if let Some(count) = params.warm.filter(|count| *count > 0)
            && let Ok(user_id) = permission.run_user_id()
        {
            state
                .dispatcher
                .warm_executors(&user_id, count.min(MAX_WARM_EXECUTORS))
                .await;
        }
    };
    let (app, served, ()) = flow_like_types::tokio::join!(load_app, serve_mirrored, warm);
    let app = app?;
    let (served, route_miss) = match served? {
        Some(served) => served,
        None => {
            let (event, route_miss) =
                bucket_event(&state, &app, &params, &is_visible_runtime_event).await?;
            (context.serve(event).await?, route_miss)
        }
    };

    bootstrap_response(
        served.event,
        served.page,
        app.frontend
            .as_ref()
            .and_then(|frontend| frontend.custom_css.clone()),
        served.execution_revision,
        served.element_demand,
        served.on_load_prerun,
        served.served_variant,
        served.canonical_route,
        route_miss,
        &headers,
    )
}

/// The bootstrap Event from the database mirror, or `None` when only the bucket can answer:
/// the mirror holds no Events for the app, or not the requested one. A mirrored Event the
/// caller may not see stays a 404 rather than falling through to the bucket.
async fn mirrored_event(
    state: &AppState,
    app_id: &str,
    params: &BootstrapQuery,
    is_visible: &impl Fn(&Event) -> bool,
) -> Result<Option<(Event, bool)>, ApiError> {
    if let Some(event_id) = direct_event_id(params) {
        return match get_event_from_db_opt(&state.db, event_id, app_id).await? {
            Some(event) if is_visible(&event) => Ok(Some((event, false))),
            Some(_) => Err(ApiError::NOT_FOUND),
            None => Ok(None),
        };
    }
    let events = get_events_for_app(&state.db, app_id).await?;
    if events.is_empty() {
        return Ok(None);
    }
    route_event(events, params, is_visible).map(Some)
}

/// The bootstrap Event when the mirror could not answer. The mirror's only bucket fallback
/// occurs when the entire mirror is absent, never by scanning boards or unrelated pages.
async fn bucket_event(
    state: &AppState,
    app: &App,
    params: &BootstrapQuery,
    is_visible: &impl Fn(&Event) -> bool,
) -> Result<(Event, bool), ApiError> {
    if let Some(event_id) = direct_event_id(params) {
        let event = get_event_with_fallback_opt(&state.db, app, event_id)
            .await?
            .filter(|event| is_visible(event))
            .ok_or(ApiError::NOT_FOUND)?;
        return Ok((event, false));
    }
    let events = get_events_with_fallback(&state.db, state.db_dialect, app).await?;
    route_event(events, params, is_visible)
}

/// A route takes precedence over `eventId`; neither selects the app default.
fn direct_event_id(params: &BootstrapQuery) -> Option<&str> {
    if params.route.is_some() {
        return None;
    }
    params
        .event_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
}

fn route_event(
    mut events: Vec<Event>,
    params: &BootstrapQuery,
    is_visible: &impl Fn(&Event) -> bool,
) -> Result<(Event, bool), ApiError> {
    events.retain(|event| is_visible(event));
    let resolution = resolve_route(&events, params.route.as_deref().unwrap_or("/"));
    let event = resolution
        .event_index
        .and_then(|index| events.into_iter().nth(index))
        .ok_or(ApiError::NOT_FOUND)?;
    Ok((event, resolution.route_miss))
}

struct ServeContext<'a> {
    state: &'a AppState,
    app_id: &'a str,
    pin: Option<String>,
    caller_subject: Option<String>,
    can_use_direct_board: bool,
    /// The page prerun route answers only callers linked to a person.
    can_prerun_page: bool,
}

struct ServedEvent {
    event: Event,
    page: Option<Page>,
    execution_revision: Option<String>,
    element_demand: Option<ElementDemand>,
    on_load_prerun: Option<PrerunEventResponse>,
    served_variant: Option<String>,
    canonical_route: Option<String>,
}

impl ServeContext<'_> {
    /// The contract's Page with governed action ids, without execution routes for a viewer
    /// that may not run the board directly.
    fn project_page(&self, contract: &ResolvedPageContract) -> Result<Page, ApiError> {
        let page = decorate_page_actions(
            &contract.page,
            &contract.page_execution,
            &contract.manifest_revision,
        )
        .map_err(|error| {
            ApiError::internal_error(anyhow!("failed to project governed Page actions: {error}"))
        })?;
        if self.can_use_direct_board {
            return Ok(page);
        }
        redact_page_execution_routes(&page).map_err(ApiError::internal_error)
    }

    async fn serve(&self, event: Event) -> Result<ServedEvent, ApiError> {
        let event = event_with_current_inputs(self.state, self.app_id, event).await;
        let canonical_route = canonical_event_route(&event);
        // Resolve the served variant before any artifact is derived from the Event value: the
        // page, its execution map and the response projection all describe the same target.
        let target =
            resolve_served_target(&event, self.pin.as_deref(), self.caller_subject.as_deref())?;
        let served_variant = target.variant_name.clone();
        let event = variant::apply_target(event, &target);
        // An Event without `default_page_id` is still a valid bootstrap target for generic forms,
        // chats, and other runnable surfaces. When it declares a custom page, however, that page
        // is part of the contract and a missing version-bound artifact remains a uniform 404.
        let (page, execution_revision, element_demand, on_load_prerun) =
            if event.default_page_id.is_some() {
                let contract =
                    resolve_page_contract_for_bootstrap(self.state, self.app_id, &event).await?;
                let on_load_prerun = self.on_load_prerun(&event, &contract);
                (
                    Some(self.project_page(&contract)?),
                    Some(contract.manifest_revision),
                    Some(contract.element_demand),
                    on_load_prerun,
                )
            } else {
                (None, None, None, None)
            };
        let mut event = bootstrap_event(event);
        if !self.can_use_direct_board && event.default_page_id.is_some() {
            event = redact_page_event_board_metadata(event);
        }
        Ok(ServedEvent {
            event,
            page,
            execution_revision,
            element_demand,
            on_load_prerun,
            served_variant,
            canonical_route,
        })
    }

    /// The prerun the page requests right before its onLoad, answered from the contract this
    /// bootstrap already resolved. `None` when the page has no onLoad or the route would refuse.
    fn on_load_prerun(
        &self,
        event: &Event,
        contract: &ResolvedPageContract,
    ) -> Option<PrerunEventResponse> {
        if !self.can_prerun_page
            || contract.page_execution.special_events.load.is_none()
            || crate::routes::app::events::ensure_source_execution_allowed(event).is_err()
        {
            return None;
        }
        Some(page_prerun_response(
            event.board_id.clone(),
            contract.prerun.clone(),
            event.execution_mode,
            self.can_use_direct_board,
            contract.page.id.clone(),
            contract.manifest_revision.clone(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like::a2ui::BoundValue;
    use flow_like::a2ui::widget::{ActionBinding, PageContent, Widget, WidgetInstance};
    use flow_like::flow::compiled::prerun::PrerunPageExecution;
    use flow_like::flow::event::{EventVariant, EventVariantMode};
    use flow_like::flow::pin::ValueType;
    use flow_like::flow::variable::{Variable, VariableType};
    use std::collections::HashMap;

    fn event(id: &str, route: Option<&str>, is_default: bool) -> Event {
        Event {
            id: id.to_string(),
            name: id.to_string(),
            description: String::new(),
            board_id: "board".to_string(),
            board_version: None,
            node_id: "node".to_string(),
            variables: HashMap::new(),
            config: Vec::new(),
            active: true,
            canary: None,
            variants: Vec::new(),
            priority: 0,
            event_type: "generic_form".to_string(),
            notes: None,
            event_version: (1, 0, 0),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            updated_at: std::time::SystemTime::UNIX_EPOCH,
            default_page_id: Some("page".to_string()),
            inputs: Vec::new(),
            route: route.map(ToString::to_string),
            is_default,
            execution_mode: Default::default(),
            exposure: Default::default(),
            correlation_mappings: None,
            keep_full_logs: false,
            execution_tier: None,
        }
    }

    #[test]
    fn route_resolution_matches_use_normalization_and_reports_a_miss() {
        let events = vec![
            event("settings", Some("/settings/"), false),
            event("home", Some("/"), true),
        ];
        assert_eq!(normalize_route_path("settings/?tab=api#keys"), "/settings");
        assert_eq!(
            resolve_route(&events, "settings/?tab=api#keys"),
            RouteResolution {
                event_index: Some(0),
                route_miss: false
            }
        );
        assert_eq!(
            resolve_route(&events, "/missing"),
            RouteResolution {
                event_index: Some(1),
                route_miss: true
            }
        );
    }

    fn query(route: Option<&str>, event_id: Option<&str>) -> BootstrapQuery {
        BootstrapQuery {
            route: route.map(ToString::to_string),
            event_id: event_id.map(ToString::to_string),
            variant: None,
            warm: None,
        }
    }

    #[test]
    fn a_route_takes_precedence_over_an_event_id_and_blank_ids_select_the_default() {
        assert_eq!(direct_event_id(&query(None, Some("event"))), Some("event"));
        assert_eq!(direct_event_id(&query(Some("/x"), Some("event"))), None);
        assert_eq!(direct_event_id(&query(None, Some("  "))), None);
        assert_eq!(direct_event_id(&query(None, None)), None);
    }

    #[test]
    fn route_events_hide_invisible_events_before_resolving() {
        let events = || {
            vec![
                event("hidden-home", Some("/"), true),
                event("settings", Some("/settings"), false),
            ]
        };
        let visible = |event: &Event| event.id != "hidden-home";

        let (event, route_miss) =
            route_event(events(), &query(Some("/settings"), None), &visible).unwrap();
        assert_eq!(event.id, "settings");
        assert!(!route_miss);

        let refused = route_event(events(), &query(None, None), &visible).unwrap_err();
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn explicit_root_beats_a_synthesized_default_route() {
        let events = vec![
            event("root", Some("/"), false),
            event("default", None, true),
        ];
        assert_eq!(
            resolve_route(&events, "/"),
            RouteResolution {
                event_index: Some(0),
                route_miss: false
            }
        );
    }

    #[test]
    fn runtime_only_page_event_omits_direct_board_metadata() {
        let mut event = event("page-event", Some("/"), true);
        event.board_version = Some((1, 2, 3));

        event = redact_page_event_board_metadata(event);

        assert!(event.board_id.is_empty());
        assert!(event.board_version.is_none());
        assert!(event.node_id.is_empty());
        assert_eq!(event.default_page_id.as_deref(), Some("page"));
    }

    #[test]
    fn bootstrap_etag_covers_event_metadata_but_revision_only_covers_page_content() {
        let page = Page::new("page", "Page", "/");
        let headers = HeaderMap::new();
        let response = bootstrap_response(
            event("event", Some("/"), true),
            Some(page.clone()),
            None,
            Some("per1_test".to_string()),
            None,
            None,
            None,
            Some("/".to_string()),
            false,
            &headers,
        )
        .unwrap();
        let etag = response.headers()[header::ETAG]
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(response.headers()[header::CACHE_CONTROL], BOOTSTRAP_CACHE);
        assert_eq!(
            response.headers()[header::VARY],
            header::AUTHORIZATION.as_str()
        );

        let mut conditional = HeaderMap::new();
        conditional.insert(header::IF_NONE_MATCH, etag.parse().unwrap());
        let unchanged = bootstrap_response(
            event("event", Some("/"), true),
            Some(page.clone()),
            None,
            Some("per1_test".to_string()),
            None,
            None,
            None,
            Some("/".to_string()),
            false,
            &conditional,
        )
        .unwrap();
        assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);

        let not_modified = bootstrap_response(
            event("renamed", Some("/"), true),
            Some(page),
            None,
            Some("per1_test".to_string()),
            None,
            None,
            None,
            Some("/".to_string()),
            false,
            &conditional,
        )
        .unwrap();
        assert_eq!(not_modified.status(), StatusCode::OK);
    }

    #[test]
    fn bootstrap_etag_survives_rebuilt_hash_maps() {
        let mut source = event("page-event", Some("/"), true);
        source.correlation_mappings = Some(
            (0..16)
                .map(|index| (format!("key-{index}"), format!("order.field_{index}")))
                .collect(),
        );
        source.variables = (0..16)
            .map(|index| {
                let variable = Variable::new(
                    &format!("variable-{index}"),
                    VariableType::String,
                    ValueType::Normal,
                );
                (variable.id.clone(), variable)
            })
            .collect();

        let mut instance = WidgetInstance::new("widget-0", "instance-0");
        let mut page = Page::new("page", "Page", "/");
        for index in 0..8 {
            instance
                .customization_values
                .insert(format!("custom-{index}"), vec![index]);
            instance.action_bindings.insert(
                format!("action-{index}"),
                ActionBinding::CustomAction {
                    action_name: format!("custom-{index}"),
                    context_mapping: (0..8)
                        .map(|key| {
                            (
                                format!("field-{key}"),
                                BoundValue::path(format!("/data/{index}/{key}")),
                            )
                        })
                        .collect(),
                },
            );
            page.widget_refs.insert(
                format!("instance-{index}"),
                Widget::new(format!("widget-{index}"), "Widget", "root"),
            );
        }
        page = page.with_content(PageContent::Widget(instance));

        let event_value = flow_like_types::json::to_value(&source).unwrap();
        let page_value = flow_like_types::json::to_value(&page).unwrap();
        let execution = PrerunPageExecution {
            page_id: "page".to_string(),
            action_events: Vec::new(),
            special_events: Default::default(),
        };
        let respond = |headers: &HeaderMap| {
            let event: Event = flow_like_types::json::from_value(event_value.clone()).unwrap();
            let page: Page = flow_like_types::json::from_value(page_value.clone()).unwrap();
            let page = decorate_page_actions(&page, &execution, "per1_test").unwrap();
            let page = redact_page_execution_routes(&page).unwrap();
            bootstrap_response(
                redact_page_event_board_metadata(bootstrap_event(event)),
                Some(page),
                Some(".app { color: red; }".to_string()),
                Some("per1_test".to_string()),
                Some(ElementDemand {
                    selectors: vec!["page/title".to_string(), "type:switch".to_string()],
                    dynamic: true,
                }),
                None,
                None,
                Some("/".to_string()),
                false,
                headers,
            )
            .unwrap()
        };

        let first = respond(&HeaderMap::new());
        assert_eq!(first.status(), StatusCode::OK);
        let etag = first.headers()[header::ETAG].clone();
        let mut conditional = HeaderMap::new();
        conditional.insert(header::IF_NONE_MATCH, etag.clone());
        for _ in 0..16 {
            assert_eq!(respond(&HeaderMap::new()).headers()[header::ETAG], etag);
            assert_eq!(respond(&conditional).status(), StatusCode::NOT_MODIFIED);
        }
    }

    fn page_variant(name: &str) -> EventVariant {
        EventVariant {
            name: name.to_string(),
            board_id: "board-canary".to_string(),
            board_version: Some((2, 0, 0)),
            node_id: "node-canary".to_string(),
            variables: HashMap::new(),
            default_page_id: Some("page-canary".to_string()),
            mode: EventVariantMode::Live { weight: 0.5 },
            created_at: std::time::SystemTime::UNIX_EPOCH,
            updated_at: std::time::SystemTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn variant_pinned_bootstrap_resolves_the_variants_page() {
        let mut event = event("page-event", Some("/"), true);
        event.variants = vec![page_variant("canary")];

        let target = resolve_served_target(&event, Some("canary"), Some("user-1")).unwrap();
        assert_eq!(target.variant_name.as_deref(), Some("canary"));
        let served = variant::apply_target(event.clone(), &target);
        assert_eq!(served.default_page_id.as_deref(), Some("page-canary"));
        assert_eq!(served.board_id, "board-canary");
        assert_eq!(served.board_version, Some((2, 0, 0)));
        assert_eq!(served.id, "page-event");

        let stable = resolve_served_target(&event, Some("stable"), Some("user-1")).unwrap();
        assert_eq!(stable.variant_name, None);
        let served = variant::apply_target(event.clone(), &stable);
        assert_eq!(served.default_page_id.as_deref(), Some("page"));
        assert_eq!(served.board_id, "board");

        // The redaction that follows applies to the substituted value.
        let redacted = redact_page_event_board_metadata(variant::apply_target(event, &target));
        assert!(redacted.board_id.is_empty());
        assert_eq!(redacted.default_page_id.as_deref(), Some("page-canary"));
    }

    #[test]
    fn unpinned_bootstrap_is_sticky_per_caller_subject() {
        let mut event = event("page-event", Some("/"), true);
        event.variants = vec![page_variant("canary")];

        let first = resolve_served_target(&event, None, Some("user-42")).unwrap();
        for _ in 0..50 {
            let again = resolve_served_target(&event, None, Some("user-42")).unwrap();
            assert_eq!(again.variant_name, first.variant_name);
        }
        let mut seen_variant = false;
        let mut seen_primary = false;
        for i in 0..200 {
            let target = resolve_served_target(&event, None, Some(&format!("user-{i}"))).unwrap();
            seen_variant |= target.variant_name.is_some();
            seen_primary |= target.variant_name.is_none();
        }
        assert!(seen_variant && seen_primary);

        let mut chat = event.clone();
        chat.default_page_id = None;
        assert_eq!(
            resolve_served_target(&chat, None, Some("user-42"))
                .unwrap()
                .variant_name,
            None
        );
    }

    #[test]
    fn unknown_variant_pin_is_a_bad_request() {
        let mut event = event("page-event", Some("/"), true);
        event.variants = vec![page_variant("canary")];

        let refused = resolve_served_target(&event, Some("nope"), Some("user-1")).unwrap_err();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

        let mut shadow = page_variant("mirror");
        shadow.mode = EventVariantMode::Shadow { sample_rate: 1.0 };
        event.variants.push(shadow);
        let refused = resolve_served_target(&event, Some("mirror"), Some("user-1")).unwrap_err();
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn non_page_events_keep_their_event_bootstrap_without_a_surface_revision() {
        let response = BootstrapResponse {
            canonical_route: Some("/chat".to_string()),
            route_miss: false,
            event: event("chat", Some("/chat"), false),
            page: None,
            revision: None,
            app_custom_css: None,
            execution_revision: None,
            element_demand: None,
            served_variant: None,
            on_load_prerun: None,
        };
        let value = flow_like_types::json::to_value(response).unwrap();
        assert!(value["event"].is_object());
        assert!(value["page"].is_null());
        assert!(value["revision"].is_null());
        assert!(value["served_variant"].is_null());
    }
}
