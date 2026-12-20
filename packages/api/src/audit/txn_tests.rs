use super::request::{REQUEST_AUDIT, RequestAuditContext};
use super::*;
use crate::entity::audit_record;
use crate::{audit_branch_in, audit_in};
use flow_like::hub::AuditConfig;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, EntityTrait, PaginatorTrait,
    Schema, TransactionTrait, sea_query::Table,
};
use std::sync::Arc;
use std::sync::atomic::Ordering;

async fn database(with_audit_table: bool) -> DatabaseConnection {
    let mut options = ConnectOptions::new("sqlite::memory:");
    options.max_connections(1);
    let db = Database::connect(options).await.unwrap();
    db.execute_unprepared("ATTACH DATABASE ':memory:' AS public")
        .await
        .unwrap();
    db.execute_unprepared(r#"CREATE TABLE public."Thing" ("id" TEXT PRIMARY KEY)"#)
        .await
        .unwrap();
    if with_audit_table {
        let source =
            Schema::new(db.get_database_backend()).create_table_from_entity(audit_record::Entity);
        let mut table = Table::create();
        table.table(source.get_table_name().unwrap().clone());
        for column in source.get_columns() {
            table.col(column.clone());
        }
        db.execute(&table).await.unwrap();
    }
    db
}

fn audit(enabled: bool) -> TxnAudit {
    TxnAudit(Arc::new(TxnAuditInner {
        config: AuditConfig {
            enabled,
            ..AuditConfig::default()
        },
        actor: Some(("openid:user:ana".into(), AuditActorType::User)),
        actor_ip: None,
    }))
}

async fn insert_thing<C: ConnectionTrait>(db: &C) {
    db.execute_unprepared(r#"INSERT INTO public."Thing" ("id") VALUES ('t1')"#)
        .await
        .unwrap();
}

async fn things(db: &DatabaseConnection) -> i64 {
    db.query_one_raw(sea_orm::Statement::from_string(
        db.get_database_backend(),
        r#"SELECT COUNT(*) AS n FROM public."Thing""#,
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "n")
    .unwrap()
}

async fn records(db: &DatabaseConnection) -> u64 {
    audit_record::Entity::find().count(db).await.unwrap()
}

async fn record(txn: &sea_orm::DatabaseTransaction, audit: &TxnAudit) {
    audit_branch_in!(txn, audit, "app-1", "role.update", "Role", "role-1").expect("no conflict");
}

#[tokio::test]
async fn the_record_commits_with_the_change() {
    let db = database(true).await;
    let txn = db.begin().await.unwrap();
    insert_thing(&txn).await;
    record(&txn, &audit(true)).await;
    txn.commit().await.unwrap();
    assert_eq!((things(&db).await, records(&db).await), (1, 1));
}

#[tokio::test]
async fn a_rolled_back_change_leaves_no_record() {
    let db = database(true).await;
    let txn = db.begin().await.unwrap();
    insert_thing(&txn).await;
    record(&txn, &audit(true)).await;
    txn.rollback().await.unwrap();
    assert_eq!((things(&db).await, records(&db).await), (0, 0));
}

#[tokio::test]
async fn a_failed_record_keeps_the_change_and_counts_a_failure() {
    let db = database(false).await;
    let context = RequestAuditContext::default();
    let failures = context.failures.clone();
    REQUEST_AUDIT
        .scope(context, async {
            let txn = db.begin().await.unwrap();
            insert_thing(&txn).await;
            record(&txn, &audit(true)).await;
            txn.commit().await.unwrap();
        })
        .await;
    assert_eq!(things(&db).await, 1);
    assert_eq!(failures.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_disabled_trail_writes_nothing() {
    let db = database(true).await;
    let txn = db.begin().await.unwrap();
    insert_thing(&txn).await;
    record(&txn, &audit(false)).await;
    audit_in!(
        &txn,
        audit(false),
        "pat.create",
        "Pat",
        "pat-1",
        serde_json::json!({ "scope": "read" })
    )
    .expect("no conflict");
    txn.commit().await.unwrap();
    assert_eq!((things(&db).await, records(&db).await), (1, 0));
}
