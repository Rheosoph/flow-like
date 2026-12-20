use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(schema_name = "public", table_name = "AppRealtimeUsage")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false, column_name = "appId")]
    pub app_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub scope: String,
    pub minute: i64,
    pub units: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
