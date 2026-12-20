use super::*;
use crate::entity::{membership, role};
use flow_like_wasm_schema::widget_frame::{is_frame_widget_id, is_valid_package_id};
use sea_orm::{
    ColumnTrait, EntityTrait, JoinType, QueryFilter, QuerySelect, RelationTrait,
    sea_query::{Expr, ExprTrait},
};
use std::collections::HashSet;

const MAX_RECIPIENTS: usize = 128;

#[derive(Clone, Debug, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppRealtimePolicy {
    /// Return the revision from GET when saving. The first revision is empty.
    pub revision: String,
    pub resources: Vec<Resource>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = AppRealtimeKind)]
pub enum Kind {
    Channel,
    Room,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schema(as = AppRealtimeResource)]
pub struct Resource {
    pub name: String,
    pub kind: Kind,
    pub audience: Audience,
    pub widgets: Vec<WidgetBinding>,
    /// Only these live Events can publish with a workflow identity.
    #[serde(default)]
    pub publisher_events: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
#[schema(as = AppRealtimeAudience)]
pub enum Audience {
    Personal,
    Members,
    Role { id: String },
    Session { members: Vec<String> },
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[schema(as = AppRealtimeWidgetBinding)]
pub struct WidgetBinding {
    pub package_id: String,
    pub package_version: String,
    pub widget_id: String,
    #[serde(default)]
    pub publish: bool,
}

impl WidgetBinding {
    fn matches(&self, widget: &Widget) -> bool {
        self.package_id == widget.package_id
            && self.package_version == widget.package_version
            && self.widget_id == widget.widget_id
    }
}

fn bounded(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.trim() == value
        && !value.contains(char::is_control)
}

fn valid_set(ids: &[String], limit: usize) -> bool {
    ids.len() <= limit
        && ids.iter().all(|id| bounded(id))
        && ids.iter().collect::<HashSet<_>>().len() == ids.len()
}

impl AppRealtimePolicy {
    fn validate(&self) -> Result<(), ApiError> {
        if self.resources.len() > 64 {
            return Err(ApiError::bad_request(
                "An app can declare up to 64 realtime resources",
            ));
        }
        let mut names = HashSet::new();
        for r in &self.resources {
            if !(1..=64).contains(&r.name.len())
                || !r
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || !names.insert((r.kind, &r.name))
            {
                return Err(ApiError::bad_request(
                    "Use a unique channel or room name of 1–64 letters, digits, underscores or hyphens",
                ));
            }
            if let Audience::Role { id } = &r.audience
                && !bounded(id)
            {
                return Err(ApiError::bad_request("Provide a role ID"));
            }
            if let Audience::Session { members } = &r.audience
                && (members.is_empty() || !valid_set(members, MAX_RECIPIENTS))
            {
                return Err(ApiError::bad_request(
                    "A session needs 1–128 distinct member IDs",
                ));
            }
            if !valid_set(&r.publisher_events, 32)
                || (r.kind == Kind::Room && !r.publisher_events.is_empty())
            {
                return Err(ApiError::bad_request(
                    "Only channels can declare up to 32 distinct publisher Events",
                ));
            }
            let mut bindings = HashSet::new();
            if r.widgets.is_empty()
                || r.widgets.len() > 32
                || r.widgets.iter().any(|w| {
                    !bounded(&w.package_id)
                        || !is_valid_package_id(&w.package_id)
                        || !is_frame_widget_id(&w.widget_id)
                        || !bounded(&w.package_version)
                        || (w.publish && r.kind != Kind::Channel)
                        || !bindings.insert((&w.package_id, &w.widget_id, &w.package_version))
                })
            {
                return Err(ApiError::bad_request(
                    "Declare 1–32 distinct package widgets with exact versions. Only channels accept publish permission",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn find(&self, kind: Kind, name: &str) -> Result<&Resource, ApiError> {
        self.resources
            .iter()
            .find(|r| r.kind == kind && r.name == name)
            .ok_or(ApiError::FORBIDDEN)
    }
}

impl Resource {
    pub(super) fn admit(
        &self,
        widget: &Widget,
        sub: &str,
        role: &str,
        publishing: bool,
    ) -> Result<(), ApiError> {
        let visible = match &self.audience {
            Audience::Personal | Audience::Members => true,
            Audience::Role { id } => id == role,
            Audience::Session { members } => members.iter().any(|member| member == sub),
        };
        if !visible
            || !self
                .widgets
                .iter()
                .any(|binding| binding.matches(widget) && (!publishing || binding.publish))
        {
            return Err(ApiError::FORBIDDEN);
        }
        Ok(())
    }

    /// The caller has already checked membership. Personal rooms are private to the account.
    pub(super) fn scope(&self, key: &[u8; 32], app: &str, revision: &str, sub: &str) -> String {
        let audience = if matches!(self.audience, Audience::Personal) {
            sub
        } else {
            ""
        };
        let kind = match self.kind {
            Kind::Channel => "channel",
            Kind::Room => "room",
        };
        digest(
            key,
            &["resource", app, revision, kind, &self.name, audience],
        )
    }

    pub(super) async fn recipients(
        &self,
        db: &impl ConnectionTrait,
        app: &str,
        target: Option<&str>,
    ) -> Result<Vec<String>, ApiError> {
        // A later promotion must not release messages sent before the member could subscribe.
        let eligible =
            RolePermissions::ExecuteEvents | RolePermissions::Admin | RolePermissions::Owner;
        let permissions = || Expr::col((role::Entity, role::Column::Permissions));
        let mut query = membership::Entity::find()
            .join(JoinType::InnerJoin, membership::Relation::Role.def())
            .filter(membership::Column::AppId.eq(app))
            .filter(permissions().bit_and(eligible.bits()).ne(0))
            .filter(permissions().bit_and(!RolePermissions::all().bits()).eq(0));
        query = match (&self.audience, target) {
            (Audience::Personal, Some(id)) => query.filter(membership::Column::UserId.eq(id)),
            (Audience::Members, None) => query,
            (Audience::Role { id }, None) => query.filter(membership::Column::RoleId.eq(id)),
            (Audience::Session { members }, None) => {
                query.filter(membership::Column::UserId.is_in(members.iter().cloned()))
            }
            _ => return Err(ApiError::FORBIDDEN),
        };
        let users = query
            .select_only()
            .column(membership::Column::UserId)
            .limit((MAX_RECIPIENTS + 1) as u64)
            .into_tuple::<String>()
            .all(db)
            .await?;
        if users.is_empty() {
            return Err(ApiError::FORBIDDEN);
        }
        if users.len() > MAX_RECIPIENTS {
            return Err(ApiError::bad_request(
                "This channel reaches more than 128 members. Choose a smaller audience",
            ));
        }
        Ok(users)
    }
}

pub(super) fn digest(key: &[u8; 32], parts: &[&str]) -> String {
    let mut hash = blake3::Hasher::new_keyed(key);
    hash.update(b"flow-like.app-realtime/v1");
    for part in parts {
        hash.update(&(part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize().to_hex()[..32].to_owned()
}

pub(super) async fn load(
    db: &impl ConnectionTrait,
    app: &str,
) -> Result<AppRealtimePolicy, ApiError> {
    let Some(row) = db
        .query_one_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            r#"SELECT "revision","policy" FROM "AppRealtimePolicy" WHERE "appId"=$1"#,
            [app.into()],
        ))
        .await?
    else {
        return Ok(AppRealtimePolicy::default());
    };
    let encoded: String = row.try_get("", "policy")?;
    let policy = AppRealtimePolicy {
        revision: row.try_get("", "revision")?,
        resources: serde_json::from_str(&encoded)
            .map_err(|_| ApiError::internal("Invalid stored realtime policy"))?,
    };
    policy.validate()?;
    Ok(policy)
}

async fn save(
    db: &impl ConnectionTrait,
    app: &str,
    mut policy: AppRealtimePolicy,
) -> Result<AppRealtimePolicy, ApiError> {
    policy.validate()?;
    let encoded = serde_json::to_string(&policy.resources)
        .map_err(|_| ApiError::internal("Could not encode realtime policy"))?;
    // A replacement invalidates the previous grants and isolates retained traffic from new audiences.
    let next = create_id();
    let (sql, args): (_, Vec<sea_orm::Value>) = if policy.revision.is_empty() {
        (
            r#"INSERT INTO "AppRealtimePolicy" ("appId","revision","policy") VALUES ($1,$2,$3)
           ON CONFLICT ("appId") DO NOTHING"#,
            vec![app.into(), next.clone().into(), encoded.into()],
        )
    } else {
        (
            r#"UPDATE "AppRealtimePolicy" SET "revision"=$1,"policy"=$2 WHERE "appId"=$3 AND "revision"=$4"#,
            vec![
                next.clone().into(),
                encoded.into(),
                app.into(),
                policy.revision.into(),
            ],
        )
    };
    let changed = db
        .execute_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            sql,
            args,
        ))
        .await?;
    if changed.rows_affected() != 1 {
        return Err(ApiError::conflict(
            "Realtime settings changed. Reload the current policy before saving.",
        ));
    }
    policy.revision = next;
    Ok(policy)
}

#[utoipa::path(get, operation_id="get_app_realtime_policy", path="/apps/{app_id}/realtime/policy", tag="realtime",
    params(("app_id" = String, Path)), security(("bearer_auth" = [])),
    responses((status=200, description="App admin's realtime bindings",body=AppRealtimePolicy)))]
pub async fn get_policy(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app): Path<String>,
) -> Result<Response, ApiError> {
    viewer(&user)?;
    ensure_fresh_permission!(user, &app, &state, RolePermissions::Admin);
    Ok(no_store(load(&state.db, &app).await?))
}

#[utoipa::path(put, operation_id="put_app_realtime_policy", path="/apps/{app_id}/realtime/policy", tag="realtime",
    params(("app_id" = String, Path)), security(("bearer_auth" = [])), request_body=AppRealtimePolicy,
    responses((status=200, description="Replaced all bindings and rotated room and channel scopes",body=AppRealtimePolicy),
    (status=409, description="The supplied revision is stale")))]
pub async fn put_policy(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app): Path<String>,
    Json(policy): Json<AppRealtimePolicy>,
) -> Result<Response, ApiError> {
    viewer(&user)?;
    ensure_fresh_permission!(user, &app, &state, RolePermissions::Admin);
    Ok(no_store(save(&state.db, &app, policy).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::tokio;
    use sea_orm::{ConnectOptions, Database};

    #[tokio::test]
    async fn policy_writes_are_isolated_and_stale_edits_cannot_restore_revoked_grants() {
        let db = Database::connect(
            ConnectOptions::new("sqlite::memory:")
                .max_connections(1)
                .clone(),
        )
        .await
        .unwrap();
        for ddl in
            include_str!("../../../../prisma/migrations/20261213140000_app_realtime/migration.sql")
                .split(';')
                .filter(|ddl| !ddl.trim().is_empty())
        {
            db.execute_unprepared(ddl).await.unwrap();
        }
        let mut policy = load(&db, "a").await.unwrap();
        assert!(policy.revision.is_empty() && policy.resources.is_empty());
        policy.resources.push(
            serde_json::from_value(json!({
                "name":"orders","kind":"channel","audience":{"type":"personal"},
                "widgets":[{"packageId":"demo","packageVersion":"1","widgetId":"view"}]
            }))
            .unwrap(),
        );
        let published = save(&db, "a", policy.clone()).await.unwrap();
        assert!(!published.revision.is_empty());
        assert!(save(&db, "a", policy).await.is_err());
        assert!(save(&db, "b", published.clone()).await.is_err());
        assert!(load(&db, "b").await.unwrap().resources.is_empty());
        let mut edit = load(&db, "a").await.unwrap();
        assert!(edit.find(Kind::Channel, "orders").is_ok());
        edit.resources.clear();
        let revoked = save(&db, "a", edit).await.unwrap();
        assert_ne!(revoked.revision, published.revision);
        assert!(save(&db, "a", published).await.is_err());
        assert!(load(&db, "a").await.unwrap().resources.is_empty());
        record_usage(&db, "a", "scope", 1, 2, 3).await.unwrap();
        assert!(record_usage(&db, "a", "scope", 1, 2, 3).await.is_err());
        record_usage(&db, "b", "scope", 1, 3, 3).await.unwrap();
        record_usage(&db, "a", "scope", 2, 3, 3).await.unwrap();
        assert!(record_usage(&db, "a", "scope", 1, 1, 3).await.is_err());
    }

    #[tokio::test]
    async fn copies_are_only_stored_for_current_eligible_members_of_the_selected_app() {
        let db = Database::connect(
            ConnectOptions::new("sqlite::memory:")
                .max_connections(1)
                .clone(),
        )
        .await
        .unwrap();
        for sql in [
            "ATTACH DATABASE ':memory:' AS public",
            r#"CREATE TABLE public."Membership" ("appId" TEXT, "roleId" TEXT, "userId" TEXT)"#,
            r#"CREATE TABLE public."Role" ("id" TEXT PRIMARY KEY, "permissions" BIGINT)"#,
            r#"INSERT INTO public."Membership" VALUES ('a','viewer','alice'), ('a','read','bob'),
               ('a','admin','carol'), ('b','viewer','bob'), ('a','invalid','eve')"#,
        ] {
            db.execute_unprepared(sql).await.unwrap();
        }
        db.execute_unprepared(&format!(
            r#"INSERT INTO public."Role" VALUES ('viewer',{}),('admin',{}),('invalid',-1),('read',0)"#,
            RolePermissions::ExecuteEvents.bits(),RolePermissions::Admin.bits()
        )).await.unwrap();
        let mut resource: Resource = serde_json::from_value(json!({
            "name":"orders","kind":"channel","audience":{"type":"members"},
            "widgets":[{"packageId":"demo","packageVersion":"1","widgetId":"view"}]
        }))
        .unwrap();
        let mut shared = resource.recipients(&db, "a", None).await.unwrap();
        shared.sort();
        assert_eq!(shared, ["alice", "carol"]);
        assert!(resource.recipients(&db, "a", Some("alice")).await.is_err());
        resource.audience = Audience::Role {
            id: "viewer".into(),
        };
        assert_eq!(
            resource.recipients(&db, "a", None).await.unwrap(),
            ["alice"]
        );
        resource.audience = Audience::Session {
            members: vec!["bob".into(), "carol".into()],
        };
        assert_eq!(
            resource.recipients(&db, "a", None).await.unwrap(),
            ["carol"]
        );
        resource.audience = Audience::Personal;
        assert!(resource.recipients(&db, "a", None).await.is_err());
        assert!(resource.recipients(&db, "a", Some("bob")).await.is_err());
        assert_eq!(
            resource.recipients(&db, "b", Some("bob")).await.unwrap(),
            ["bob"]
        );
    }

    #[test]
    fn rejects_wildcards_duplicate_targets_and_channel_writes_on_rooms() {
        let mut resource: Resource = serde_json::from_value(json!({
            "name":"orders","kind":"room","audience":{"type":"members"},
            "widgets":[{"packageId":"demo","packageVersion":"1","widgetId":"view"}]
        }))
        .unwrap();
        let valid = |resources| {
            AppRealtimePolicy {
                revision: String::new(),
                resources,
            }
            .validate()
            .is_ok()
        };
        assert!(valid(vec![resource.clone()]));
        assert!(!valid(vec![resource.clone(), resource.clone()]));
        resource.widgets[0].publish = true;
        assert!(!valid(vec![resource.clone()]));
        resource.kind = Kind::Channel;
        for name in ["*", "app:orders", "../orders", ""] {
            resource.name = name.to_string();
            assert!(!valid(vec![resource.clone()]));
        }
    }
}
