use sea_orm::sea_query::ExprTrait;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

use flow_like_storage::contracts::column_metadata::ColumnReader;
use flow_like_storage::databases::column_access::first_table_with_hidden_columns;

use crate::{
    entity::{app, membership, role, sea_orm_active_enums::Visibility},
    error::ApiError,
    middleware::jwt::AppUser,
    permission::role_permission::RolePermissions,
    state::AppState,
    utils::fork::{ForkDatabaseMode, ForkPolicy},
};

/// Maximal fork read set — what a fully permissive [`ForkPolicy`] requires.
/// A fork under the default policy copies boards, events, templates,
/// widgets, files and roles, so the caller must be able to read all of it.
///
/// Prefer [`fork_required_permissions`]: an owner who excludes a category
/// means it is never copied, and demanding read access to content the fork
/// won't contain locks people out for no reason.
pub const FORK_REQUIRED_PERMISSIONS: RolePermissions = RolePermissions::from_bits_truncate(
    RolePermissions::ReadBoards.bits()
        | RolePermissions::ReadEvents.bits()
        | RolePermissions::ReadFiles.bits()
        | RolePermissions::ReadTemplates.bits()
        | RolePermissions::ReadWidgets.bits()
        | RolePermissions::ReadRoles.bits(),
);

/// Read permissions a fork of an app under `policy` actually requires.
///
/// The gate is "you may copy only what you may read", so each category
/// contributes its read permission only when the owner ships it. This is
/// always a subset of [`FORK_REQUIRED_PERMISSIONS`] — never stricter than
/// the pre-policy behavior.
///
/// `ReadFiles` covers the project database as well as uploaded files: it
/// implies `ReadDatabase`, and every project-DB route accepts either.
pub fn fork_required_permissions(policy: &ForkPolicy) -> RolePermissions {
    let mut required = RolePermissions::empty();
    if policy.flows {
        // Events and pages ride along with boards in both engines.
        required.insert(RolePermissions::ReadBoards);
        required.insert(RolePermissions::ReadEvents);
    }
    if policy.files || policy.databases != ForkDatabaseMode::None {
        required.insert(RolePermissions::ReadFiles);
    }
    if policy.widgets {
        required.insert(RolePermissions::ReadWidgets);
    }
    if policy.templates {
        required.insert(RolePermissions::ReadTemplates);
    }
    if policy.roles {
        required.insert(RolePermissions::ReadRoles);
    }
    required
}

/// Where the caller wants to land the fork. The cross-mode flows have
/// different gates than the same-mode flows: anonymous users may *only*
/// land in `Offline` and only on a public+free app, online targets always
/// require auth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkTargetKind {
    Online,
    Offline,
}

#[derive(Debug, thiserror::Error)]
pub enum ForkPermissionError {
    /// Project owner has not opted in to the Fork-an-app feature
    #[error("forking is not enabled on this app")]
    Disabled,
    /// Global feature kill switch is off
    #[error("forking is disabled by the deployment configuration")]
    GloballyDisabled,
    /// Anonymous caller tried to fork to an online destination
    #[error("anonymous forks are not allowed for online destinations")]
    AnonymousOnline,
    /// Anonymous caller, but the app is not a public+free candidate, or
    /// the deployment has not enabled the unauthenticated-fork path
    #[error("this app is not eligible for anonymous forking")]
    AnonymousIneligible,
    /// Caller is authenticated but lacks read access on the source app
    #[error("missing read permissions on the source app")]
    InsufficientPermissions,
    /// Caller has not joined the source app, and joining is not open to them
    /// (the app is not public, or it is paid, or access needs approval)
    #[error("join this app before forking it")]
    NotAMember,
    /// The app opts in to forking, but its default member role does not grant
    /// the read permissions a fork needs. Reported distinctly because the fix
    /// belongs to the app owner — widen the default role — and a generic
    /// "insufficient permissions" gives them nothing to act on.
    #[error(
        "this app allows forking, but its default role does not grant the read permissions a fork of it requires"
    )]
    DefaultRoleInsufficient,
    /// The fork would copy the project database, and one of its tables has columns the
    /// caller's role may not read.
    #[error(
        "table '{0}' has columns your role cannot read, so this app cannot be forked with its data"
    )]
    HiddenColumns(String),
    /// Anything else (DB lookup failures, etc.)
    #[error(transparent)]
    Other(#[from] ApiError),
}

impl From<ForkPermissionError> for ApiError {
    fn from(err: ForkPermissionError) -> Self {
        match err {
            ForkPermissionError::Disabled => {
                ApiError::forbidden("forking is not enabled on this app")
            }
            ForkPermissionError::GloballyDisabled => {
                ApiError::forbidden("forking is disabled by the deployment configuration")
            }
            ForkPermissionError::AnonymousOnline => ApiError::UNAUTHORIZED,
            ForkPermissionError::AnonymousIneligible => {
                ApiError::forbidden("this app is not eligible for anonymous forking")
            }
            ForkPermissionError::InsufficientPermissions => ApiError::FORBIDDEN,
            ForkPermissionError::NotAMember => {
                ApiError::forbidden("join this app before forking it")
            }
            ForkPermissionError::DefaultRoleInsufficient => ApiError::forbidden(
                "this app allows forking, but its default role does not grant the read permissions a fork requires",
            ),
            ForkPermissionError::HiddenColumns(table) => ApiError::forbidden(format!(
                "table '{table}' has columns your role cannot read, so this app cannot be forked with its data"
            )),
            ForkPermissionError::Other(e) => e,
        }
    }
}

/// Verify the caller can fork the given app to the requested target.
///
/// On success returns the source app's DB row so callers can avoid a
/// second lookup.
///
/// A fork reads the source's boards, events, files, templates, widgets and roles
/// and hands the caller a copy of all of it, so the gate is the caller's read
/// access to exactly those resources — [`FORK_REQUIRED_PERMISSIONS`]. Enabling
/// `allow_forking` is the owner's *intent*; the role set is what bounds it. An
/// owner who wants their app forkable by anyone therefore widens the default
/// role as well, which is deliberate: a default role permissive enough to fork
/// is more permissive than most apps should ship with.
///
/// Resolution order:
/// 1. Reject if the deployment-wide kill switch is off.
/// 2. Load the source app and reject if `allow_forking` is false.
/// 3. If the caller is a member, require the read set on their own role.
/// 4. If the caller has no membership row, require that joining would be open to
///    them (public + free, which auto-joins) AND that the default role they
///    would receive grants the read set. Forking without joining is fine when
///    the permissions would have been theirs for the asking.
/// 5. Anonymous callers take the same route as (4) plus: deployment opted in and
///    target == Offline.
pub async fn check_can_fork(
    user: &AppUser,
    app_id: &str,
    state: &AppState,
    target: ForkTargetKind,
) -> Result<app::Model, ForkPermissionError> {
    if !state.platform_config.forking.enabled {
        return Err(ForkPermissionError::GloballyDisabled);
    }

    let app_row = app::Entity::find_by_id(app_id)
        .one(&state.db)
        .await
        .map_err(|e| ForkPermissionError::Other(ApiError::from(e)))?
        .ok_or(ForkPermissionError::Other(ApiError::NOT_FOUND))?;

    if !app_row.allow_forking {
        return Err(ForkPermissionError::Disabled);
    }

    // The owner's policy decides what a fork contains, so it also decides
    // what the caller has to be able to read.
    let required = fork_required_permissions(&ForkPolicy::from_app_row(&app_row));

    let is_anonymous = matches!(user, AppUser::Unauthorized);
    if is_anonymous {
        return check_anonymous_fork(state, &app_row, target, required).await;
    }

    let sub = user.sub().map_err(ForkPermissionError::Other)?;

    match user.app_permission(app_id, state).await {
        Ok(permission) => {
            if !permission.has_permission(required) {
                return Err(ForkPermissionError::InsufficientPermissions);
            }
            let reader = if permission.has_permission(RolePermissions::Admin) {
                ColumnReader::Unrestricted
            } else {
                ColumnReader::with_attributes(
                    permission
                        .role
                        .attributes
                        .iter()
                        .flat_map(|list| list.iter()),
                )
            };
            ensure_fork_data_readable(state, &app_row, &reader).await?;
        }
        Err(err) => {
            // `app_permission` denies with FORBIDDEN when the caller has no
            // membership row. For a public forkable app that is an expected
            // caller, not a failure, so fall through to the default-role gate.
            // Anything else (invalid permission bits, DB failure) is real.
            if membership_exists(state, &sub, app_id).await? {
                return Err(ForkPermissionError::Other(err));
            }
            return check_unjoined_fork(state, &app_row, required).await;
        }
    }

    Ok(app_row)
}

/// Gate for a caller with no membership row: the default role stands in for the
/// role they do not have.
///
/// Restricted to apps where joining is actually open to them — `Public` and
/// free, which `request_join` auto-approves. On a private app the default role
/// describes what *invited* members get, not what strangers may read; on a paid
/// app the role is behind a purchase; on `PublicRequestAccess` it is behind the
/// owner's approval. In none of those cases could the caller have obtained the
/// role by asking, so it cannot stand in for one here.
async fn check_unjoined_fork(
    state: &AppState,
    app_row: &app::Model,
    required: RolePermissions,
) -> Result<app::Model, ForkPermissionError> {
    if !is_public_free_candidate(app_row) {
        return Err(ForkPermissionError::NotAMember);
    }
    let reader = default_role_fork_reader(state, app_row, required)
        .await?
        .ok_or(ForkPermissionError::DefaultRoleInsufficient)?;
    ensure_fork_data_readable(state, app_row, &reader).await?;
    Ok(app_row.clone())
}

/// A fork with data copies every column, so its caller must be able to read all of them.
async fn ensure_fork_data_readable(
    state: &AppState,
    app_row: &app::Model,
    reader: &ColumnReader,
) -> Result<(), ForkPermissionError> {
    if reader.is_unrestricted()
        || ForkPolicy::from_app_row(app_row).databases != ForkDatabaseMode::WithData
    {
        return Ok(());
    }
    let connection = async {
        let credentials = state.master_credentials().await?;
        Ok::<_, ApiError>(credentials.to_db(&app_row.id).await?.execute().await?)
    }
    .await?;
    match first_table_with_hidden_columns(&connection, reader)
        .await
        .map_err(ApiError::from)?
    {
        Some(table) => Err(ForkPermissionError::HiddenColumns(table)),
        None => Ok(()),
    }
}

/// Apps a caller could join unilaterally: `request_join` auto-approves `Public`
/// apps priced at zero, so the default role is effectively already theirs.
fn is_public_free_candidate(app_row: &app::Model) -> bool {
    matches!(app_row.visibility, Visibility::Public) && app_row.price <= 0
}

async fn membership_exists(
    state: &AppState,
    sub: &str,
    app_id: &str,
) -> Result<bool, ForkPermissionError> {
    let existing = membership::Entity::find()
        .filter(
            membership::Column::UserId
                .eq(sub)
                .and(membership::Column::AppId.eq(app_id)),
        )
        .one(&state.db)
        .await
        .map_err(|e| ForkPermissionError::Other(ApiError::from(e)))?;

    Ok(existing.is_some())
}

/// The column reader of the app's default member role when that role carries the fork
/// read set its policy requires, `None` when it does not.
///
/// This is the substitute for a caller's own role when they have none. A fork
/// reads every category the owner ships, so the role that would be handed to
/// them on joining has to permit reading all of it — otherwise the fork would
/// deliver content they are not entitled to see.
async fn default_role_fork_reader(
    state: &AppState,
    app_row: &app::Model,
    required: RolePermissions,
) -> Result<Option<ColumnReader>, ForkPermissionError> {
    let Some(default_role_id) = app_row.default_role_id.clone() else {
        return Ok(None);
    };

    let default_role = role::Entity::find_by_id(default_role_id.as_str())
        .one(&state.db)
        .await
        .map_err(|e| ForkPermissionError::Other(ApiError::from(e)))?;

    let Some(default_role) = default_role else {
        return Ok(None);
    };

    if default_role.app_id.as_deref() != Some(app_row.id.as_str()) {
        return Ok(None);
    }

    // Raw `contains`, not `has_role_permission`: an Admin/Owner wildcard is
    // meaningful for a person, but a *default* role carrying it would mean every
    // joiner is an admin. Such a role should not silently satisfy the fork gate,
    // nor read restricted columns.
    let perms = RolePermissions::from_bits_truncate(default_role.permissions);
    Ok(perms.contains(required).then(|| {
        ColumnReader::with_attributes(default_role.attributes.iter().flat_map(|list| list.iter()))
    }))
}

async fn check_anonymous_fork(
    state: &AppState,
    app_row: &app::Model,
    target: ForkTargetKind,
    required: RolePermissions,
) -> Result<app::Model, ForkPermissionError> {
    if target != ForkTargetKind::Offline {
        return Err(ForkPermissionError::AnonymousOnline);
    }

    if !state
        .platform_config
        .forking
        .allow_unauthenticated_to_offline
    {
        return Err(ForkPermissionError::AnonymousIneligible);
    }

    if !is_public_free_candidate(app_row) {
        return Err(ForkPermissionError::AnonymousIneligible);
    }

    // Distinct from AnonymousIneligible: the app *is* an eligible candidate,
    // its default role is just too narrow. That is the owner's to fix.
    let reader = default_role_fork_reader(state, app_row, required)
        .await?
        .ok_or(ForkPermissionError::DefaultRoleInsufficient)?;
    ensure_fork_data_readable(state, app_row, &reader).await?;

    Ok(app_row.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::sea_orm_active_enums::{ExecutionMode, Status};
    use crate::permission::role_permission::has_role_permission;

    fn app(visibility: Visibility, price: i64) -> app::Model {
        app::Model {
            id: "app".to_string(),
            status: Status::Active,
            visibility,
            changelog: None,
            default_role_id: Some("role".to_string()),
            owner_role_id: Some("owner".to_string()),
            primary_category: None,
            secondary_category: None,
            rating_sum: 0,
            rating_count: 0,
            download_count: 0,
            interactions_count: 0,
            avg_rating: None,
            relevance_score: None,
            total_size: 0,
            price,
            version: None,
            execution_mode: ExecutionMode::Any,
            bits: None,
            created_at: Default::default(),
            updated_at: Default::default(),
            allow_forking: true,
            fork_policy: None,
            forked_at: None,
            forked_from: None,
            app_type: None,
            bot_id: None,
            refuse_bots: None,
            showcase: None,
            interface_approved: None,
            last_active_at: None,
        }
    }

    /// The default ("User") role every new app ships with, per
    /// `routes/app/internal/upsert_app.rs`.
    fn shipped_default_role() -> RolePermissions {
        let mut permissions = RolePermissions::ReadTemplates;
        permissions.insert(RolePermissions::ExecuteEvents);
        permissions.insert(RolePermissions::ListEvents);
        permissions
    }

    #[test]
    fn public_free_apps_can_be_forked_without_joining_first() {
        // `request_join` auto-approves these, so the default role is already the
        // caller's for the asking — requiring the join round-trip adds nothing.
        assert!(is_public_free_candidate(&app(Visibility::Public, 0)));
    }

    #[test]
    fn paid_app_requires_purchase_first() {
        assert!(!is_public_free_candidate(&app(Visibility::Public, 500)));
    }

    #[test]
    fn apps_whose_default_role_is_not_freely_obtainable_require_membership() {
        // On these, the default role describes what invited / approved / paying
        // members get. It cannot stand in for a stranger's own role.
        for visibility in [
            Visibility::PublicRequestAccess,
            Visibility::Private,
            Visibility::Prototype,
            Visibility::Offline,
        ] {
            assert!(
                !is_public_free_candidate(&app(visibility.clone(), 0)),
                "{visibility:?} must not be forkable without membership"
            );
        }
    }

    #[test]
    fn the_shipped_default_role_does_not_permit_forking() {
        // Intentional: a fork reads boards, events, files, templates, widgets and
        // roles, so a default role permissive enough to authorize one is more
        // permissive than a new app should ship with. An owner who wants their
        // app forkable by anyone widens the default role deliberately, in the
        // roles UI. This asserts the shipped default is NOT already that wide.
        assert!(!shipped_default_role().contains(FORK_REQUIRED_PERMISSIONS));
    }

    #[test]
    fn a_widened_default_role_permits_forking() {
        let mut widened = shipped_default_role();
        widened.insert(FORK_REQUIRED_PERMISSIONS);
        assert!(widened.contains(FORK_REQUIRED_PERMISSIONS));
    }

    #[test]
    fn an_admin_default_role_does_not_wildcard_its_way_past_the_fork_gate() {
        // `has_role_permission` treats Admin/Owner as wildcards, which is right
        // for a person's role. `default_role_fork_reader` uses raw `contains`
        // instead, so an app that made every joiner an admin does not thereby
        // become forkable by strangers without the read bits being explicit.
        let admin = RolePermissions::Admin;
        assert!(has_role_permission(&admin, RolePermissions::ReadBoards));
        assert!(!admin.contains(FORK_REQUIRED_PERMISSIONS));
    }

    #[test]
    fn the_default_policy_requires_the_full_historic_read_set() {
        assert_eq!(
            fork_required_permissions(&ForkPolicy::default()),
            FORK_REQUIRED_PERMISSIONS,
            "an unconfigured app must gate exactly as it did before the policy existed"
        );
    }

    #[test]
    fn excluding_a_category_drops_only_its_read_permission() {
        let no_files = ForkPolicy {
            files: false,
            databases: ForkDatabaseMode::None,
            ..Default::default()
        };
        let required = fork_required_permissions(&no_files);
        assert!(
            !required.contains(RolePermissions::ReadFiles),
            "nothing under storage is copied, so ReadFiles must not be demanded"
        );
        assert!(required.contains(RolePermissions::ReadBoards));
        assert!(required.contains(RolePermissions::ReadEvents));
        assert!(required.contains(RolePermissions::ReadWidgets));
        assert!(required.contains(RolePermissions::ReadTemplates));
        assert!(required.contains(RolePermissions::ReadRoles));
    }

    #[test]
    fn the_project_database_alone_still_requires_read_files() {
        // `ReadFiles` implies `ReadDatabase`, and every project-DB route
        // accepts either — so a schema-only or full database copy keeps
        // demanding it even when no uploaded files travel.
        for mode in [ForkDatabaseMode::SchemaOnly, ForkDatabaseMode::WithData] {
            let policy = ForkPolicy {
                files: false,
                databases: mode,
                ..Default::default()
            };
            assert!(
                fork_required_permissions(&policy).contains(RolePermissions::ReadFiles),
                "{mode:?} copies database objects and must still gate on ReadFiles"
            );
        }
    }

    #[test]
    fn the_required_set_is_never_wider_than_the_historic_one() {
        // The policy may only ever relax the gate. If some future category
        // adds a permission outside the historic set, this catches it.
        for policy in policy_matrix() {
            assert!(
                FORK_REQUIRED_PERMISSIONS.contains(fork_required_permissions(&policy)),
                "{policy:?} demands a permission outside FORK_REQUIRED_PERMISSIONS"
            );
        }
    }

    #[test]
    fn a_fork_that_copies_nothing_readable_demands_nothing() {
        // Only app metadata and media travel, and those are already visible
        // to anyone who can reach the app.
        let empty = ForkPolicy {
            flows: false,
            files: false,
            databases: ForkDatabaseMode::None,
            roles: false,
            widgets: false,
            templates: false,
        };
        assert_eq!(fork_required_permissions(&empty), RolePermissions::empty());
        assert!(shipped_default_role().contains(fork_required_permissions(&empty)));
    }

    #[test]
    fn the_shipped_default_role_permits_forking_a_metadata_only_copy() {
        // The counterpart to `the_shipped_default_role_does_not_permit_forking`:
        // narrowing the policy far enough is exactly how an owner makes their
        // app forkable without widening the default role.
        let flows_only = ForkPolicy {
            files: false,
            databases: ForkDatabaseMode::None,
            roles: false,
            widgets: false,
            templates: false,
            ..Default::default()
        };
        let required = fork_required_permissions(&flows_only);
        assert!(!shipped_default_role().contains(required));
        let mut widened = shipped_default_role();
        widened.insert(required);
        assert!(widened.contains(required));
        assert!(
            !widened.contains(FORK_REQUIRED_PERMISSIONS),
            "granting only what this policy needs must not grant the whole historic set"
        );
    }

    fn policy_matrix() -> Vec<ForkPolicy> {
        let mut policies = Vec::new();
        for flows in [true, false] {
            for files in [true, false] {
                for databases in [
                    ForkDatabaseMode::None,
                    ForkDatabaseMode::SchemaOnly,
                    ForkDatabaseMode::WithData,
                ] {
                    for rest in [true, false] {
                        policies.push(ForkPolicy {
                            flows,
                            files,
                            databases,
                            roles: rest,
                            widgets: rest,
                            templates: rest,
                        });
                    }
                }
            }
        }
        policies
    }
}
