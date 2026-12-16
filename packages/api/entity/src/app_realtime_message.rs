use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(schema_name = "public", table_name = "AppRealtimeMessage")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false, column_name = "appId")]
    pub app_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub channel: String,
    #[sea_orm(primary_key, auto_increment = false, column_name = "userId")]
    pub user_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub slot: i64,
    pub sequence: i64,
    #[sea_orm(column_name = "expiresAt")]
    pub expires_at: i64,
    pub message: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
