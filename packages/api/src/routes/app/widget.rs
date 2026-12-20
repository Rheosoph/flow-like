use axum::{Router, routing::get};

use crate::state::AppState;

pub mod create_widget_version;
pub mod delete_widget;
pub mod get_widget;
pub mod get_widget_versions;
pub mod get_widgets;
pub mod upsert_widget;

// Check a reviewed widget and write it under the same lease as ordinary edits.
async fn widget_mutation_guard(
    state: &AppState,
    widget_id: &str,
) -> Result<crate::state::BoardMutationGuard, crate::error::ApiError> {
    state
        .board_mutation_guard("\0flow-like.widget-id-mutation/v1", widget_id)
        .await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(get_widgets::get_widgets))
        .route(
            "/{widget_id}",
            get(get_widget::get_widget)
                .put(upsert_widget::upsert_widget)
                .delete(delete_widget::delete_widget),
        )
        .route(
            "/{widget_id}/versions",
            get(get_widget_versions::get_widget_versions)
                .post(create_widget_version::create_widget_version),
        )
}
