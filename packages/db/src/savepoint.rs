use crate::conflict::AsDbConflict;
use sea_orm::{DatabaseTransaction, DbErr, TransactionTrait};
use std::future::Future;
use std::pin::Pin;

/// Run `body` in a savepoint of `txn`, so a failure undoes only the body's own writes and
/// the transaction carries on.
///
/// - `Ok(Ok(value))`: the body succeeded; its savepoint is released and its writes commit
///   with `txn`.
/// - `Ok(Err(err))`: the body failed with an error that is not a [`crate::DbConflict`];
///   its writes are rolled back and `txn` stays usable.
/// - `Err(err)`: a conflict, or the savepoint statements themselves failed. `txn` cannot
///   commit: return the error so [`crate::retry_transaction`] reruns the whole body.
///
/// A conflict is never handled in place because Aurora DSQL does not recover from `40001`
/// inside a savepoint, and a retry that sleeps would hold the transaction open across the
/// backoff. Rows of a released savepoint count toward DSQL's per-transaction row limit;
/// rolled-back ones do not.
pub async fn savepoint<F, T, E>(txn: &DatabaseTransaction, body: F) -> Result<Result<T, E>, E>
where
    F: for<'c> FnOnce(
        &'c DatabaseTransaction,
    ) -> Pin<Box<dyn Future<Output = Result<T, E>> + Send + 'c>>,
    E: From<DbErr> + AsDbConflict + std::fmt::Display,
{
    let nested = txn.begin().await.map_err(E::from)?;
    match body(&nested).await {
        Ok(value) => {
            nested.commit().await.map_err(E::from)?;
            Ok(Ok(value))
        }
        Err(err) if err.db_conflict().is_some() => {
            let _ = nested.rollback().await;
            Err(err)
        }
        Err(err) => match nested.rollback().await {
            Ok(()) => Ok(Err(err)),
            Err(rollback) => {
                tracing::warn!(error = %err, "savepoint body failed and its rollback failed too");
                Err(E::from(rollback))
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conflict::DbConflict;
    use sea_orm::{
        ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
    };

    #[derive(Debug)]
    enum TestError {
        Db(DbErr),
        Conflict,
        Rejected,
    }

    impl From<DbErr> for TestError {
        fn from(err: DbErr) -> Self {
            Self::Db(err)
        }
    }

    impl AsDbConflict for TestError {
        fn db_conflict(&self) -> Option<DbConflict> {
            match self {
                Self::Db(err) => err.db_conflict(),
                Self::Conflict => Some(DbConflict::Serialization),
                Self::Rejected => None,
            }
        }
    }

    impl std::fmt::Display for TestError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{self:?}")
        }
    }

    async fn connect() -> DatabaseConnection {
        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1).min_connections(1);
        let db = Database::connect(options).await.expect("open sqlite");
        db.execute_unprepared("CREATE TABLE t (id TEXT PRIMARY KEY)")
            .await
            .expect("create table");
        db
    }

    async fn insert<C: ConnectionTrait>(db: &C, id: &str) -> Result<(), DbErr> {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO t (id) VALUES (?)",
            [id.into()],
        ))
        .await
        .map(|_| ())
    }

    async fn ids(db: &DatabaseConnection) -> Vec<String> {
        db.query_all_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT id FROM t ORDER BY id",
        ))
        .await
        .expect("select ids")
        .into_iter()
        .map(|row| row.try_get::<String>("", "id").expect("id column"))
        .collect()
    }

    #[tokio::test]
    async fn a_released_savepoint_commits_with_the_transaction() {
        let db = connect().await;
        let txn = db.begin().await.unwrap();
        insert(&txn, "a").await.unwrap();
        let inner = savepoint::<_, _, TestError>(&txn, |sp| {
            Box::pin(async move {
                insert(sp, "b").await?;
                Ok(7)
            })
        })
        .await
        .expect("no conflict");
        assert_eq!(inner.expect("body succeeded"), 7);
        txn.commit().await.unwrap();
        assert_eq!(ids(&db).await, ["a", "b"]);
    }

    #[tokio::test]
    async fn a_failed_body_is_undone_and_the_transaction_continues() {
        let db = connect().await;
        insert(&db, "taken").await.unwrap();
        let txn = db.begin().await.unwrap();
        insert(&txn, "a").await.unwrap();
        let inner = savepoint::<_, (), TestError>(&txn, |sp| {
            Box::pin(async move {
                insert(sp, "partial").await?;
                insert(sp, "taken").await?;
                Ok(())
            })
        })
        .await
        .expect("a unique violation is not a conflict");
        assert!(matches!(inner, Err(TestError::Db(_))));
        insert(&txn, "c").await.expect("transaction still usable");
        txn.commit().await.unwrap();
        assert_eq!(ids(&db).await, ["a", "c", "taken"]);
    }

    #[tokio::test]
    async fn a_non_database_error_rolls_back_the_body() {
        let db = connect().await;
        let txn = db.begin().await.unwrap();
        let inner = savepoint::<_, (), TestError>(&txn, |sp| {
            Box::pin(async move {
                insert(sp, "partial").await?;
                Err(TestError::Rejected)
            })
        })
        .await
        .expect("not a conflict");
        assert!(matches!(inner, Err(TestError::Rejected)));
        txn.commit().await.unwrap();
        assert!(ids(&db).await.is_empty());
    }

    #[tokio::test]
    async fn a_conflict_propagates_to_the_caller() {
        let db = connect().await;
        let txn = db.begin().await.unwrap();
        let outcome = savepoint::<_, (), TestError>(&txn, |sp| {
            Box::pin(async move {
                insert(sp, "partial").await?;
                Err(TestError::Conflict)
            })
        })
        .await;
        assert!(matches!(outcome, Err(TestError::Conflict)));
        txn.rollback().await.unwrap();
        assert!(ids(&db).await.is_empty());
    }

    #[tokio::test]
    async fn savepoints_nest_and_sequence() {
        let db = connect().await;
        let txn = db.begin().await.unwrap();
        for id in ["a", "b"] {
            savepoint::<_, (), TestError>(&txn, |sp| {
                Box::pin(async move {
                    insert(sp, id).await?;
                    let nested = savepoint::<_, (), TestError>(sp, |inner| {
                        Box::pin(async move {
                            insert(inner, "dup").await?;
                            Ok(())
                        })
                    })
                    .await?;
                    if id == "b" {
                        assert!(nested.is_err(), "second dup insert is undone in place");
                    }
                    Ok(())
                })
            })
            .await
            .unwrap()
            .unwrap();
        }
        txn.commit().await.unwrap();
        assert_eq!(ids(&db).await, ["a", "b", "dup"]);
    }
}
