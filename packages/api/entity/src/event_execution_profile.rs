//! What the platform learned about one event's memory use, and the instance size its hosted runs start on.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(schema_name = "public", table_name = "EventExecutionProfile")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    #[sea_orm(column_name = "appId")]
    pub app_id: String,
    #[sea_orm(column_name = "learnedTier")]
    pub learned_tier: Option<String>,
    #[sea_orm(column_name = "recentRuns", column_type = "JsonBinary", nullable)]
    pub recent_runs: Option<Json>,
    #[sea_orm(column_name = "okStreak")]
    pub ok_streak: i32,
    #[sea_orm(column_name = "lastChangeAt")]
    pub last_change_at: Option<DateTimeWithTimeZone>,
    #[sea_orm(column_name = "lastReason")]
    pub last_reason: Option<String>,
    #[sea_orm(column_name = "holdUntil")]
    pub hold_until: Option<DateTimeWithTimeZone>,
    #[sea_orm(column_name = "updatedAt")]
    pub updated_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
