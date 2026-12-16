//! A reviewer's decision on one board finding: an accepted risk or a false positive.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(schema_name = "public", table_name = "GovernanceFindingAcceptance")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    #[sea_orm(column_name = "appId")]
    pub app_id: String,
    #[sea_orm(column_name = "boardId")]
    pub board_id: String,
    pub fingerprint: String,
    pub rule: String,
    pub kind: String,
    pub reason: String,
    #[sea_orm(column_name = "acceptedBy")]
    pub accepted_by: String,
    #[sea_orm(column_name = "createdAt")]
    pub created_at: DateTimeWithTimeZone,
    #[sea_orm(column_name = "expiresAt")]
    pub expires_at: Option<DateTimeWithTimeZone>,
    #[sea_orm(column_name = "revokedAt")]
    pub revoked_at: Option<DateTimeWithTimeZone>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
