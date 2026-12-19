use crate::{
    audit::TxnAudit, audit_in, entity::app, error::ApiError, middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission,
    routes::app::interface_approval::InterfaceApproval, state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};

pub(super) const AUDIT_ACTION: &str = "admin.interface.approval";

async fn store(db: &impl ConnectionTrait, app_id: &str, approved: bool) -> Result<(), ApiError> {
    let update = app::Entity::update_many()
        .filter(app::Column::Id.eq(app_id))
        .set(app::ActiveModel {
            interface_approved: Set(Some(approved)),
            updated_at: Set(chrono::Utc::now().fixed_offset()),
            ..Default::default()
        })
        .exec(db)
        .await?;
    if update.rows_affected == 0 {
        return Err(ApiError::NOT_FOUND);
    }
    Ok(())
}

#[utoipa::path(
    put,
    path = "/admin/governance/projects/{app_id}/interface-approval",
    tag = "admin",
    description = "Approve or revoke this app's interface permission requests for all users. Only platform admins can change this setting.",
    params(("app_id" = String, Path, description = "Application ID")),
    request_body = InterfaceApproval,
    responses(
        (status = 200, description = "Saved interface approval", body = InterfaceApproval),
        (status = 401, description = "Sign in to change the approval"),
        (status = 403, description = "Platform admin access required"),
        (status = 404, description = "Application not found")
    ),
    security(("bearer_auth" = []), ("pat" = []))
)]
#[tracing::instrument(
    name = "PUT /admin/governance/projects/{app_id}/interface-approval",
    skip(state, user)
)]
pub async fn set_interface_approval(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Json(body): Json<InterfaceApproval>,
) -> Result<Json<InterfaceApproval>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::Admin)
        .await?;
    let audit = TxnAudit::resolve(&state, &user).await;
    state
        .transaction(|txn| {
            let app_id = app_id.clone();
            let approved = body.approved;
            let audit = audit.clone();
            Box::pin(async move {
                store(txn, &app_id, approved).await?;
                audit_in!(
                    txn,
                    audit,
                    AUDIT_ACTION,
                    "App",
                    app_id,
                    serde_json::json!({ "app_id": app_id, "approved": approved })
                )?;
                Ok::<_, ApiError>(())
            })
        })
        .await?;
    super::register::invalidate(&state).await;
    Ok(Json(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes::app::interface_approval::load;
    use axum::http::StatusCode;
    use sea_orm::{ConnectOptions, Database};

    #[tokio::test]
    async fn interface_approval_is_opt_in_app_scoped_and_revocable() {
        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        for statement in [
            "ATTACH DATABASE ':memory:' AS public",
            r#"CREATE TABLE public."App" ("id" TEXT PRIMARY KEY, "updatedAt" TEXT, "interfaceApproved" BOOLEAN)"#,
            r#"INSERT INTO public."App" ("id") VALUES ('first'), ('second')"#,
        ] {
            db.execute_unprepared(statement).await.unwrap();
        }

        assert!(!load(&db, "first").await.unwrap());
        store(&db, "first", true).await.unwrap();
        assert!(load(&db, "first").await.unwrap());
        assert!(!load(&db, "second").await.unwrap());
        store(&db, "first", false).await.unwrap();
        assert!(!load(&db, "first").await.unwrap());
        assert_eq!(
            store(&db, "missing", true).await.unwrap_err().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            load(&db, "missing").await.unwrap_err().status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn interface_approval_requires_an_explicit_boolean() {
        for invalid in [r#"{}"#, r#"{"approved":null}"#, r#"{"approved":"true"}"#] {
            assert!(serde_json::from_str::<InterfaceApproval>(invalid).is_err());
        }
    }
}
