use crate::{
    audit::TxnAudit, audit_in, entity::pat, error::ApiError, middleware::jwt::AppUser,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use sea_orm::sea_query::ExprTrait;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

#[utoipa::path(
    delete,
    path = "/user/pat/{pat_id}",
    tag = "user",
    params(
        ("pat_id" = String, Path, description = "Personal access token ID")
    ),
    responses(
        (status = 200, description = "Personal access token deleted"),
        (status = 401, description = "Unauthorized")
    ),
    security(
        ("bearer_auth" = [])
    )
)]
#[tracing::instrument(name = "DELETE /user/pat/:pat_id", skip(state, user))]
pub async fn delete_pat(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(pat_id): Path<String>,
) -> Result<Json<()>, ApiError> {
    let sub = user.sub()?;

    let audit = TxnAudit::resolve(&state, &user).await;
    state
        .transaction(|txn| {
            let (sub, pat_id, audit) = (sub.clone(), pat_id.clone(), audit.clone());
            Box::pin(async move {
                let deleted = pat::Entity::delete_many()
                    .filter(pat::Column::Id.eq(&pat_id).and(pat::Column::UserId.eq(sub)))
                    .exec(txn)
                    .await?;
                if deleted.rows_affected > 0 {
                    audit_in!(txn, audit, "pat.delete", "PersonalAccessToken", pat_id)?;
                }
                Ok::<_, ApiError>(())
            })
        })
        .await?;

    Ok(Json(()))
}
