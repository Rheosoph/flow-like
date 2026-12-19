//! When a person last used an app, and the schedules that pause when nobody does.
//!
//! [`touch`] records activity at most once per app per replica per [`TOUCH_THROTTLE`]. On plans
//! with `pause_dormant_schedules`, the daily [`sweep`] warns the admins of an app whose hub
//! schedules nobody used for [`WARN_AFTER_DAYS`] and pauses them after [`PAUSE_AFTER_DAYS`]. A
//! paused schedule keeps its run-as user and credentials; turning it on again clears the pause
//! and counts as activity.

use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        OnceLock,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration as StdDuration,
};

use chrono::{DateTime, Duration, FixedOffset, Utc};
use flow_like_types::tokio::{self, task::JoinHandle};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    sea_query::Condition,
};

use crate::{
    entity::{app, event_sink},
    error::ApiError,
    middleware::jwt::AppUser,
    push_notifications::{DispatchNotificationInput, dispatch_notification_idempotent},
    routes::sink::service::{disable_external_schedule, sink_types},
    state::AppState,
};

pub const TOUCH_THROTTLE: StdDuration = StdDuration::from_secs(6 * 3600);
pub const DORMANT_REASON: &str = "dormant";
const WARN_AFTER_DAYS: i64 = 23;
const PAUSE_AFTER_DAYS: i64 = 30;
const SWEEP_LEASE: StdDuration = StdDuration::from_secs(24 * 3600);
const SWEEP_PROCESS_GAP_MS: i64 = 3_600_000;
const SWEEP_PAGE: u64 = 500;
const SWEEP_MAX_PAGES: usize = 200;
const SPAWN_INTERVAL: StdDuration = StdDuration::from_secs(6 * 3600);
const DISABLED_ENV: &str = "DORMANT_SCHEDULE_SWEEP_DISABLED";
const AUDIT_ACTOR: &str = "dormant-schedules";

static LAST_SWEEP_MS: AtomicI64 = AtomicI64::new(0);

pub(crate) struct TouchThrottle {
    seen: moka::sync::Cache<String, ()>,
}

impl TouchThrottle {
    pub(crate) fn new(window: StdDuration) -> Self {
        Self {
            seen: moka::sync::Cache::builder()
                .max_capacity(100_000)
                .time_to_live(window)
                .build(),
        }
    }

    /// Whether `app_id` has not been admitted within the window; admits it.
    pub(crate) fn admit(&self, app_id: &str) -> bool {
        self.seen.entry(app_id.to_owned()).or_insert(()).is_fresh()
    }

    fn forget(&self, app_id: &str) {
        self.seen.invalidate(app_id);
    }
}

fn throttle() -> &'static TouchThrottle {
    static THROTTLE: OnceLock<TouchThrottle> = OnceLock::new();
    THROTTLE.get_or_init(|| TouchThrottle::new(TOUCH_THROTTLE))
}

/// Records that a person used `app_id`. Never fails the caller; the write runs in the
/// background and skips apps this replica already recorded within the throttle window.
pub fn touch(state: &AppState, app_id: &str) {
    if !throttle().admit(app_id) {
        return;
    }
    let state = state.clone();
    let app_id = app_id.to_owned();
    tokio::spawn(async move {
        if let Err(error) = write_touch(&state, &app_id, Utc::now().fixed_offset()).await {
            throttle().forget(&app_id);
            tracing::warn!(%error, %app_id, "Failed to record app activity");
        }
    });
}

/// Whether a fire of a `sink_type` sink shows that someone used the app. Schedules and table and
/// folder triggers fire on their own (a run writing rows or files fires them), so they count
/// only when a person fired them.
pub(crate) fn sink_fire_is_activity(sink_type: &str, by_person: bool) -> bool {
    by_person
        || !matches!(
            sink_type,
            sink_types::CRON
                | crate::push_trigger::TABLE_ROWS_ADDED
                | crate::push_trigger::FILES_ADDED
        )
}

/// [`touch`] for calls a person makes: not for bots, executors, connected apps or visitors.
pub fn touch_for_person(state: &AppState, user: &AppUser, app_id: &str) {
    if matches!(user, AppUser::OpenID(_) | AppUser::PAT(_)) {
        touch(state, app_id);
    }
}

async fn write_touch(
    state: &AppState,
    app_id: &str,
    now: DateTime<FixedOffset>,
) -> Result<(), sea_orm::DbErr> {
    let stale_before = now - Duration::from_std(TOUCH_THROTTLE).unwrap_or_default();
    app::Entity::update_many()
        .set(app::ActiveModel {
            last_active_at: Set(Some(now)),
            ..Default::default()
        })
        .filter(app::Column::Id.eq(app_id))
        .filter(
            Condition::any()
                .add(app::Column::LastActiveAt.is_null())
                .add(app::Column::LastActiveAt.lt(stale_before)),
        )
        .exec(&state.db)
        .await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Dormancy {
    Active,
    Backfill,
    Warn,
    Pause,
}

pub(crate) fn dormancy(last_active: Option<DateTime<FixedOffset>>, now: DateTime<Utc>) -> Dormancy {
    let Some(last_active) = last_active else {
        return Dormancy::Backfill;
    };
    let idle = now - last_active.with_timezone(&Utc);
    if idle >= Duration::days(PAUSE_AFTER_DAYS) {
        Dormancy::Pause
    } else if idle >= Duration::days(WARN_AFTER_DAYS) {
        Dormancy::Warn
    } else {
        Dormancy::Active
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ScheduleRef {
    pub id: String,
    pub app_id: String,
    pub event_id: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct AppPlan {
    pub app_id: String,
    pub action: Dormancy,
    pub sink_ids: Vec<String>,
}

/// What to do per app: only active hub schedules count, and a schedule a device holds is
/// left alone. An app whose every schedule a device holds needs nothing.
pub(crate) fn plan(
    schedules: Vec<ScheduleRef>,
    last_active: &BTreeMap<String, Option<DateTime<FixedOffset>>>,
    device_held: &HashSet<(String, String)>,
    now: DateTime<Utc>,
) -> Vec<AppPlan> {
    let mut by_app: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for schedule in schedules {
        if device_held.contains(&(schedule.app_id.clone(), schedule.event_id)) {
            continue;
        }
        by_app.entry(schedule.app_id).or_default().push(schedule.id);
    }
    by_app
        .into_iter()
        .filter_map(|(app_id, sink_ids)| {
            let action = dormancy(last_active.get(&app_id).copied().flatten(), now);
            (action != Dormancy::Active).then_some(AppPlan {
                app_id,
                action,
                sink_ids,
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DormancyPass {
    pub backfilled: u64,
    pub warned: u64,
    pub paused: u64,
}

/// Runs once a day across replicas: [`run_pass`] behind an interval lease.
pub async fn sweep(state: &AppState) -> Result<DormancyPass, ApiError> {
    let now_ms = Utc::now().timestamp_millis();
    let last = LAST_SWEEP_MS.load(Ordering::Relaxed);
    if now_ms - last < SWEEP_PROCESS_GAP_MS
        || LAST_SWEEP_MS
            .compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return Ok(DormancyPass::default());
    }
    if !crate::interval_lease::claim(state, "dormant-schedule-sweep", SWEEP_LEASE).await {
        return Ok(DormancyPass::default());
    }
    run_pass(state, Utc::now()).await
}

async fn run_pass(state: &AppState, now: DateTime<Utc>) -> Result<DormancyPass, ApiError> {
    let mut pass = DormancyPass::default();
    let mut after: Option<String> = None;
    for _ in 0..SWEEP_MAX_PAGES {
        let mut query = event_sink::Entity::find()
            .filter(event_sink::Column::SinkType.eq(sink_types::CRON))
            .filter(event_sink::Column::Active.eq(true))
            .order_by_asc(event_sink::Column::Id)
            .limit(SWEEP_PAGE);
        if let Some(after) = after.as_deref() {
            query = query.filter(event_sink::Column::Id.gt(after));
        }
        let page = query.all(&state.db).await?;
        let full = page.len() as u64 >= SWEEP_PAGE;
        after = page.last().map(|sink| sink.id.clone());
        if !page.is_empty() {
            let page_pass = sweep_page(state, page, now).await?;
            pass.backfilled += page_pass.backfilled;
            pass.warned += page_pass.warned;
            pass.paused += page_pass.paused;
        }
        if !full {
            return Ok(pass);
        }
    }
    tracing::warn!(
        pages = SWEEP_MAX_PAGES,
        "Dormant schedule sweep reached its page limit; later schedules wait for the next pass"
    );
    Ok(pass)
}

async fn sweep_page(
    state: &AppState,
    sinks: Vec<event_sink::Model>,
    now: DateTime<Utc>,
) -> Result<DormancyPass, ApiError> {
    let app_ids: Vec<String> = sinks
        .iter()
        .map(|sink| sink.app_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let last_active: BTreeMap<String, Option<DateTime<FixedOffset>>> = app::Entity::find()
        .select_only()
        .column(app::Column::Id)
        .column(app::Column::LastActiveAt)
        .filter(app::Column::Id.is_in(app_ids))
        .into_tuple::<(String, Option<DateTime<FixedOffset>>)>()
        .all(&state.db)
        .await?
        .into_iter()
        .collect();
    let pairs: Vec<(String, String)> = sinks
        .iter()
        .map(|sink| (sink.app_id.clone(), sink.event_id.clone()))
        .collect();
    let device_held =
        crate::instances::schedules::claimed_events(&state.db, &pairs, now.timestamp()).await?;
    let schedules = sinks
        .iter()
        .map(|sink| ScheduleRef {
            id: sink.id.clone(),
            app_id: sink.app_id.clone(),
            event_id: sink.event_id.clone(),
        })
        .collect();
    let plans = plan(schedules, &last_active, &device_held, now);

    let mut pass = DormancyPass::default();
    let backfill: Vec<String> = plans
        .iter()
        .filter(|plan| plan.action == Dormancy::Backfill)
        .map(|plan| plan.app_id.clone())
        .collect();
    if !backfill.is_empty() {
        pass.backfilled = backfill.len() as u64;
        app::Entity::update_many()
            .set(app::ActiveModel {
                last_active_at: Set(Some(now.fixed_offset())),
                ..Default::default()
            })
            .filter(app::Column::Id.is_in(backfill))
            .filter(app::Column::LastActiveAt.is_null())
            .exec(&state.db)
            .await?;
    }
    for plan in plans {
        let idle_since = last_active.get(&plan.app_id).copied().flatten();
        if matches!(plan.action, Dormancy::Warn | Dormancy::Pause)
            && !plan_pauses_dormant_schedules(state, &plan.app_id).await
        {
            continue;
        }
        match (plan.action, idle_since) {
            (Dormancy::Warn, Some(idle_since)) => {
                pass.warned += 1;
                warn_admins(state, &plan, idle_since).await;
            }
            (Dormancy::Pause, Some(idle_since)) => {
                let paused = pause_schedules(state, &sinks, &plan, idle_since).await;
                pass.paused += paused as u64;
            }
            _ => {}
        }
    }
    Ok(pass)
}

/// Whether the plan of the app's billing owner pauses dormant schedules. Paid plans run
/// unattended automations, so only plans that opt in do; quota shadow mode pauses nothing.
async fn plan_pauses_dormant_schedules(state: &AppState, app_id: &str) -> bool {
    if !crate::quota::enforcing() {
        return false;
    }
    let tier = async {
        let payer = crate::quota::resolve_payer(state, None, Some(app_id)).await?;
        crate::quota::payer_plan(state, &payer).await
    };
    match tier.await {
        Ok((_, tier)) => tier.pause_dormant_schedules,
        Err(error) => {
            tracing::warn!(%error, %app_id, "Failed to read the plan of a dormant app; leaving its schedules on");
            false
        }
    }
}

fn notice_id(kind: &str, app_id: &str, user_id: &str, idle_since: DateTime<FixedOffset>) -> String {
    let encoded = serde_json::to_vec(&(kind, app_id, user_id, idle_since.timestamp()))
        .expect("serializable notice identity");
    format!("dormant-schedules:{}", blake3::hash(&encoded).to_hex())
}

fn plural_schedules(count: usize) -> String {
    if count == 1 {
        "1 scheduled event".to_owned()
    } else {
        format!("{count} scheduled events")
    }
}

async fn notify_admins(
    state: &AppState,
    app_id: &str,
    kind: &str,
    idle_since: DateTime<FixedOffset>,
    title: String,
    description: String,
) {
    let admins = match crate::routes::app::connection::admin_user_ids(state, app_id).await {
        Ok(admins) => admins,
        Err(error) => {
            tracing::warn!(%error, %app_id, "Failed to resolve admins for a dormancy notice");
            return;
        }
    };
    for user_id in admins {
        let id = notice_id(kind, app_id, &user_id, idle_since);
        if let Err(error) = dispatch_notification_idempotent(
            state,
            &id,
            DispatchNotificationInput {
                notification_priority: Default::default(),
                bot_context: None,
                user_id,
                app_id: Some(app_id.to_owned()),
                title: title.clone(),
                description: Some(description.clone()),
                icon: Some("pause".to_owned()),
                link: Some(format!("/library/config/events?id={app_id}")),
                image: None,
                notification_type: crate::entity::sea_orm_active_enums::NotificationType::System,
                source_run_id: None,
                source_node_id: None,
            },
        )
        .await
        {
            tracing::warn!(%error, %app_id, "Failed to send a dormancy notice");
        }
    }
}

async fn warn_admins(state: &AppState, plan: &AppPlan, idle_since: DateTime<FixedOffset>) {
    let count = plural_schedules(plan.sink_ids.len());
    notify_admins(
        state,
        &plan.app_id,
        "warn",
        idle_since,
        format!("{count} will pause soon"),
        format!(
            "Nobody has opened this project for {WARN_AFTER_DAYS} days. Its schedules pause in {} days unless someone opens it.",
            PAUSE_AFTER_DAYS - WARN_AFTER_DAYS
        ),
    )
    .await;
}

/// Pauses the planned schedules that are still on, keeping their run-as user and credentials.
/// Returns how many it paused.
async fn pause_schedules(
    state: &AppState,
    sinks: &[event_sink::Model],
    plan: &AppPlan,
    idle_since: DateTime<FixedOffset>,
) -> usize {
    let mut paused = Vec::new();
    for sink in sinks.iter().filter(|sink| plan.sink_ids.contains(&sink.id)) {
        match pause_dormant_sink(state, sink).await {
            Ok(true) => paused.push(sink),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, event_id = %sink.event_id, "Failed to pause a dormant schedule")
            }
        }
    }
    for sink in &paused {
        if let Err(error) = disable_external_schedule(state, &sink.event_id).await {
            tracing::warn!(event_id = %sink.event_id, %error, "Failed to disable the schedule of a dormant sink");
        }
        crate::audit::record_entry(
            state,
            crate::audit::AuditRecordInput::system(
                AUDIT_ACTOR,
                "sink.dormant_pause",
                "sink",
                &sink.event_id,
            )
            .on_scope(&sink.app_id)
            .with_details(serde_json::json!({
                "reason": DORMANT_REASON,
                "last_active_at": idle_since.to_rfc3339(),
            })),
        )
        .await;
    }
    if !paused.is_empty() {
        notify_admins(
            state,
            &plan.app_id,
            "pause",
            idle_since,
            format!("{} paused", plural_schedules(paused.len())),
            format!(
                "Nobody has opened this project for {PAUSE_AFTER_DAYS} days, so its schedules were paused to save resources. Open the project's events and resume them when you need them."
            ),
        )
        .await;
    }
    paused.len()
}

async fn pause_dormant_sink(
    state: &AppState,
    sink: &event_sink::Model,
) -> Result<bool, sea_orm::DbErr> {
    let updated = event_sink::Entity::update_many()
        .set(event_sink::ActiveModel {
            active: Set(false),
            paused_reason: Set(Some(DORMANT_REASON.to_owned())),
            updated_at: Set(Utc::now().fixed_offset()),
            ..Default::default()
        })
        .filter(event_sink::Column::Id.eq(&sink.id))
        .filter(event_sink::Column::Active.eq(true))
        .exec(&state.db)
        .await?;
    Ok(updated.rows_affected == 1)
}

/// Runs [`sweep`] every six hours for deployments without a scheduler; the lease keeps it to
/// one pass a day across replicas.
pub fn spawn_sweeper(state: AppState) -> Option<JoinHandle<()>> {
    if std::env::var(DISABLED_ENV)
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        tracing::info!("Dormant schedule sweep disabled via {DISABLED_ENV}");
        return None;
    }
    Some(tokio::spawn(async move {
        let mut ticker = tokio::time::interval(SPAWN_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if let Err(error) = sweep(&state).await {
                tracing::error!(%error, "Dormant schedule sweep failed");
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-19T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn idle_days(days: i64) -> Option<DateTime<FixedOffset>> {
        Some((now() - Duration::days(days)).fixed_offset())
    }

    fn schedule(id: &str, app: &str) -> ScheduleRef {
        ScheduleRef {
            id: id.into(),
            app_id: app.into(),
            event_id: format!("event-{id}"),
        }
    }

    #[test]
    fn dormancy_follows_the_idle_time() {
        assert_eq!(dormancy(None, now()), Dormancy::Backfill);
        assert_eq!(dormancy(idle_days(0), now()), Dormancy::Active);
        assert_eq!(dormancy(idle_days(22), now()), Dormancy::Active);
        assert_eq!(dormancy(idle_days(23), now()), Dormancy::Warn);
        assert_eq!(dormancy(idle_days(29), now()), Dormancy::Warn);
        assert_eq!(dormancy(idle_days(30), now()), Dormancy::Pause);
        assert_eq!(dormancy(idle_days(400), now()), Dormancy::Pause);
    }

    #[test]
    fn plan_backfills_warns_and_pauses_per_app() {
        let last_active = BTreeMap::from([
            ("new".to_owned(), None),
            ("fresh".to_owned(), idle_days(1)),
            ("warn".to_owned(), idle_days(25)),
            ("old".to_owned(), idle_days(31)),
        ]);
        let schedules = vec![
            schedule("1", "new"),
            schedule("2", "fresh"),
            schedule("3", "warn"),
            schedule("4", "old"),
            schedule("5", "old"),
        ];
        let plans = plan(schedules, &last_active, &HashSet::new(), now());
        let summary: Vec<_> = plans
            .iter()
            .map(|plan| (plan.app_id.as_str(), plan.action, plan.sink_ids.len()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("new", Dormancy::Backfill, 1),
                ("old", Dormancy::Pause, 2),
                ("warn", Dormancy::Warn, 1),
            ]
        );
    }

    #[test]
    fn plan_skips_schedules_a_device_holds() {
        let last_active = BTreeMap::from([("old".to_owned(), idle_days(40))]);
        let held = HashSet::from([("old".to_owned(), "event-1".to_owned())]);
        let plans = plan(
            vec![schedule("1", "old"), schedule("2", "old")],
            &last_active,
            &held,
            now(),
        );
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].sink_ids, vec!["2".to_owned()]);

        let all_held = HashSet::from([
            ("old".to_owned(), "event-1".to_owned()),
            ("old".to_owned(), "event-2".to_owned()),
        ]);
        let plans = plan(
            vec![schedule("1", "old"), schedule("2", "old")],
            &last_active,
            &all_held,
            now(),
        );
        assert!(plans.is_empty());
    }

    #[test]
    fn an_app_without_active_schedules_has_no_plan() {
        let last_active = BTreeMap::from([("old".to_owned(), idle_days(90))]);
        assert!(plan(Vec::new(), &last_active, &HashSet::new(), now()).is_empty());
    }

    #[test]
    fn only_fires_from_outside_or_by_a_person_are_activity() {
        assert!(sink_fire_is_activity("http", false));
        assert!(sink_fire_is_activity("telegram", false));
        assert!(!sink_fire_is_activity(sink_types::CRON, false));
        assert!(!sink_fire_is_activity(
            crate::push_trigger::TABLE_ROWS_ADDED,
            false
        ));
        assert!(!sink_fire_is_activity(
            crate::push_trigger::FILES_ADDED,
            false
        ));
        assert!(sink_fire_is_activity(sink_types::CRON, true));
    }

    #[test]
    fn touch_is_admitted_once_per_app_per_window() {
        let throttle = TouchThrottle::new(StdDuration::from_secs(3600));
        assert!(throttle.admit("a"));
        assert!(!throttle.admit("a"));
        assert!(throttle.admit("b"));
        throttle.forget("a");
        assert!(throttle.admit("a"));
    }

    #[test]
    fn touch_is_admitted_again_after_the_window() {
        let throttle = TouchThrottle::new(StdDuration::from_millis(40));
        assert!(throttle.admit("a"));
        std::thread::sleep(StdDuration::from_millis(120));
        assert!(throttle.admit("a"));
    }

    #[test]
    fn notices_are_one_per_app_person_kind_and_idle_period() {
        let since = idle_days(31).unwrap();
        let first = notice_id("pause", "app", "ada", since);
        assert_eq!(first, notice_id("pause", "app", "ada", since));
        for other in [
            notice_id("warn", "app", "ada", since),
            notice_id("pause", "app2", "ada", since),
            notice_id("pause", "app", "bob", since),
            notice_id("pause", "app", "ada", idle_days(40).unwrap()),
        ] {
            assert_ne!(first, other);
        }
    }
}
