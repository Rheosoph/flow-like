use crate::{
    entity::{bit, llm_model},
    error::ApiError,
};
use flow_like::bit::{Bit, LlmModelEvaluation};
use sea_orm::{
    ActiveModelTrait,
    ActiveValue::{Set, Unchanged},
    ConnectionTrait, DatabaseConnection, EntityTrait, QuerySelect, TransactionTrait,
    sea_query::OnConflict,
};
use serde_json::Value;

/// A catalog import can introduce shared ratings, but cannot overwrite metadata
/// used by other Bits. Explicit model administration remains a separate action.
pub(super) struct Evaluation {
    value: LlmModelEvaluation,
    release_date: Option<chrono::DateTime<chrono::FixedOffset>>,
}

fn bounded_text(value: &str, max: usize, slug: bool) -> bool {
    !value.trim().is_empty()
        && value.len() <= max
        && !value.chars().any(char::is_control)
        && (!slug
            || value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_./:".contains(&c)))
}

fn bounded_json(value: &Value, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    match value {
        Value::Object(map) => {
            map.len() <= 128
                && map.iter().all(|(key, value)| {
                    bounded_text(key, 128, false) && bounded_json(value, depth + 1)
                })
        }
        Value::Array(values) => {
            values.len() <= 128 && values.iter().all(|v| bounded_json(v, depth + 1))
        }
        Value::String(value) => value.len() <= 2048 && !value.chars().any(char::is_control),
        _ => true,
    }
}

pub(super) fn validate(bit: &Bit) -> Result<Option<Evaluation>, ApiError> {
    let Some(value) = &bit.model_evaluation else {
        return Ok(None);
    };
    if bit.model_slug.as_deref() != Some(value.slug.as_str())
        || !bounded_text(&value.slug, 200, true)
    {
        return Err(ApiError::bad_request(
            "model_evaluation.slug must match model_slug and be a bounded model identifier",
        ));
    }
    if !bounded_text(&value.name, 300, false)
        || !bounded_text(&value.creator_name, 300, false)
        || !bounded_text(&value.creator_slug, 200, true)
    {
        return Err(ApiError::bad_request(
            "Model evaluation names and creator identifier must be nonempty and bounded",
        ));
    }
    for metadata in [&value.evaluations, &value.pricing].into_iter().flatten() {
        if !metadata.is_object()
            || !bounded_json(metadata, 0)
            || serde_json::to_vec(metadata)?.len() > 65_536
        {
            return Err(ApiError::bad_request(
                "Model evaluation and pricing must be bounded JSON objects",
            ));
        }
    }
    for metric in [
        value.median_output_tokens_per_second,
        value.median_time_to_first_token_seconds,
        value.median_time_to_first_answer_token,
    ]
    .into_iter()
    .flatten()
    {
        if !metric.is_finite() || !(0.0..=1_000_000_000.0).contains(&metric) {
            return Err(ApiError::bad_request(
                "Model performance measurements must be finite nonnegative numbers",
            ));
        }
    }
    let release_date = value
        .release_date
        .as_deref()
        .map(|date| {
            if date.len() > 64 {
                return Err(ApiError::bad_request("Invalid model release date"));
            }
            chrono::DateTime::parse_from_rfc3339(date)
                .or_else(|_| {
                    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").map(|date| {
                        date.and_time(chrono::NaiveTime::MIN)
                            .and_utc()
                            .fixed_offset()
                    })
                })
                .map(|date| date.to_utc().fixed_offset())
                .map_err(|_| {
                    ApiError::bad_request("Model release date must be YYYY-MM-DD or RFC3339")
                })
        })
        .transpose()?;
    let mut value = value.clone();
    value.release_date = release_date.map(|date| date.to_rfc3339());
    Ok(Some(Evaluation {
        value,
        release_date,
    }))
}

impl Evaluation {
    fn active_model(&self) -> llm_model::ActiveModel {
        let value = &self.value;
        let now = chrono::Utc::now().fixed_offset();
        llm_model::ActiveModel {
            slug: Set(value.slug.clone()),
            name: Set(value.name.clone()),
            release_date: Set(self.release_date),
            creator_name: Set(value.creator_name.clone()),
            creator_slug: Set(value.creator_slug.clone()),
            evaluations: Set(value.evaluations.clone()),
            pricing: Set(value.pricing.clone()),
            median_output_tokens_per_second: Set(value.median_output_tokens_per_second),
            median_time_to_first_token_seconds: Set(value.median_time_to_first_token_seconds),
            median_time_to_first_answer_token: Set(value.median_time_to_first_answer_token),
            created_at: Set(now),
            updated_at: Set(now),
        }
    }

    fn check(&self, model: llm_model::Model) -> Result<(), ApiError> {
        let mut existing = crate::routes::bit::llm_model_to_evaluation(model);
        // PostgreSQL may return the same instant using another session timezone.
        existing.release_date = existing
            .release_date
            .as_deref()
            .map(|date| chrono::DateTime::parse_from_rfc3339(date).map(|d| d.to_utc().to_rfc3339()))
            .transpose()
            .map_err(|_| ApiError::internal("Invalid stored model release date"))?;
        if serde_json::to_value(existing)? != serde_json::to_value(&self.value)? {
            return Err(ApiError::conflict(
                "Model evaluation differs from existing shared metadata; use explicit model administration to change it",
            ));
        }
        Ok(())
    }
}

pub(super) async fn preflight(
    db: &DatabaseConnection,
    evaluation: Option<&Evaluation>,
) -> Result<(), ApiError> {
    if let Some(evaluation) = evaluation
        && let Some(existing) = llm_model::Entity::find_by_id(&evaluation.value.slug)
            .one(db)
            .await?
    {
        evaluation.check(existing)?;
    }
    Ok(())
}

async fn ensure<C: ConnectionTrait>(db: &C, evaluation: &Evaluation) -> Result<(), ApiError> {
    llm_model::Entity::insert(evaluation.active_model())
        .on_conflict(
            OnConflict::column(llm_model::Column::Slug)
                .do_nothing()
                .to_owned(),
        )
        .exec_without_returning(db)
        .await?;
    let existing = llm_model::Entity::find_by_id(&evaluation.value.slug)
        .lock_exclusive()
        .one(db)
        .await?
        .ok_or_else(|| ApiError::internal("Model evaluation was not persisted"))?;
    evaluation.check(existing)
}

pub(super) async fn save(
    db: &DatabaseConnection,
    model: bit::ActiveModel,
    insert: bool,
    evaluation: Option<&Evaluation>,
) -> Result<Bit, ApiError> {
    let Some(evaluation) = evaluation else {
        return Ok(if insert {
            model.insert(db).await?
        } else {
            model.update(db).await?
        }
        .into());
    };
    if !matches!(&model.model_slug, Set(Some(slug)) | Unchanged(Some(slug)) if slug == &evaluation.value.slug)
    {
        return Err(ApiError::bad_request(
            "Bit and model evaluation identifiers differ",
        ));
    }
    let txn = db.begin().await?;
    let result = async {
        ensure(&txn, evaluation).await?;
        let saved = if insert {
            model.insert(&txn).await?
        } else {
            model.update(&txn).await?
        };
        Ok::<_, ApiError>(saved)
    }
    .await;
    let saved = match result {
        Ok(saved) => {
            txn.commit().await?;
            saved
        }
        Err(error) => {
            txn.rollback().await?;
            return Err(error);
        }
    };
    let mut result = Bit::from(saved);
    result.model_evaluation = Some(evaluation.value.clone());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::tokio;
    use sea_orm::{ConnectOptions, Database, PaginatorTrait, Schema, sea_query::Table};
    use serde_json::json;

    fn input(id: &str) -> Bit {
        Bit {
            id: id.into(),
            model_slug: Some("test-model".into()),
            model_evaluation: Some(LlmModelEvaluation {
                slug: "test-model".into(),
                name: "Test Model".into(),
                release_date: Some("2026-01-02".into()),
                creator_name: "Test Creator".into(),
                creator_slug: "test-creator".into(),
                evaluations: Some(json!({"intelligence_index": 42.5})),
                pricing: Some(json!({"price_1m_input_tokens": 1.25})),
                median_output_tokens_per_second: Some(50.0),
                median_time_to_first_token_seconds: Some(0.5),
                median_time_to_first_answer_token: None,
            }),
            dependency_tree_hash: format!("tree-{id}"),
            ..Bit::default()
        }
    }

    fn active(value: Bit) -> bit::ActiveModel {
        let value: bit::Model = value.into();
        bit::ActiveModel::from(value).reset_all()
    }

    async fn database() -> DatabaseConnection {
        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        db.execute_unprepared("ATTACH DATABASE ':memory:' AS public")
            .await
            .unwrap();
        let schema = Schema::new(db.get_database_backend());
        for source in [
            schema.create_table_from_entity(llm_model::Entity),
            schema.create_table_from_entity(bit::Entity),
        ] {
            let mut table = Table::create();
            table.table(source.get_table_name().unwrap().clone());
            for column in source.get_columns() {
                table.col(column.clone());
            }
            db.execute(&table).await.unwrap();
        }
        db
    }

    #[test]
    fn rejects_mismatched_unbounded_and_invalid_metadata() {
        let mut value = input("a");
        value.model_slug = None;
        assert!(validate(&value).is_err());
        for case in 0..7 {
            let mut value = input("a");
            let model = value.model_evaluation.as_mut().unwrap();
            match case {
                0 => model.slug = "other".into(),
                1 => model.name = "x".repeat(301),
                2 => model.release_date = Some("not-a-date".into()),
                3 => model.median_output_tokens_per_second = Some(f64::INFINITY),
                4 => model.median_time_to_first_token_seconds = Some(-1.0),
                5 => model.evaluations = Some(json!([42])),
                _ => model.pricing = Some(json!({"oversize": "x".repeat(65_537)})),
            }
            assert!(validate(&value).is_err(), "case {case}");
        }
        let mut value = input("a");
        let mut nested = json!(42);
        for _ in 0..10 {
            nested = json!({"nested": nested});
        }
        value.model_evaluation.as_mut().unwrap().evaluations = Some(nested);
        assert!(validate(&value).is_err());
    }

    #[tokio::test]
    async fn persists_ratings_for_joined_get_and_accepts_identical_shared_model() {
        let db = database().await;
        for id in ["first", "second"] {
            let value = input(id);
            let evaluation = validate(&value).unwrap();
            let saved = save(&db, active(value), true, evaluation.as_ref())
                .await
                .unwrap();
            assert_eq!(
                saved.model_evaluation.unwrap().evaluations,
                Some(json!({"intelligence_index":42.5}))
            );
        }
        let (saved, model) = bit::Entity::find_by_id("first")
            .find_also_related(llm_model::Entity)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.model_slug.as_deref(), Some("test-model"));
        let model = crate::routes::bit::llm_model_to_evaluation(model.unwrap());
        assert_eq!(model.pricing, Some(json!({"price_1m_input_tokens":1.25})));
        let mut roundtrip = input("roundtrip");
        roundtrip.model_evaluation = Some(model);
        preflight(&db, validate(&roundtrip).unwrap().as_ref())
            .await
            .unwrap();
        assert_eq!(llm_model::Entity::find().count(&db).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn conflicting_shared_ratings_never_publish_the_bit_or_overwrite_model() {
        let db = database().await;
        let original = input("original");
        let stale_preflight = validate(&original).unwrap();
        preflight(&db, stale_preflight.as_ref()).await.unwrap();
        let mut changed = input("other-admin");
        changed.model_evaluation.as_mut().unwrap().evaluations =
            Some(json!({"intelligence_index":99}));
        let other = validate(&changed).unwrap();
        save(&db, active(changed), true, other.as_ref())
            .await
            .unwrap();
        assert_eq!(
            preflight(&db, stale_preflight.as_ref())
                .await
                .unwrap_err()
                .status(),
            axum::http::StatusCode::CONFLICT
        );
        assert_eq!(
            save(&db, active(original), true, stale_preflight.as_ref())
                .await
                .unwrap_err()
                .status(),
            axum::http::StatusCode::CONFLICT
        );
        assert!(
            bit::Entity::find_by_id("original")
                .one(&db)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            llm_model::Entity::find_by_id("test-model")
                .one(&db)
                .await
                .unwrap()
                .unwrap()
                .evaluations,
            Some(json!({"intelligence_index":99}))
        );
    }

    #[tokio::test]
    async fn failed_bit_write_rolls_back_new_shared_metadata() {
        let db = database().await;
        let mut existing = input("same-id");
        existing.model_evaluation = None;
        existing.model_slug = None;
        save(&db, active(existing), true, None).await.unwrap();
        let value = input("same-id");
        let evaluation = validate(&value).unwrap();
        assert!(
            save(&db, active(value), true, evaluation.as_ref())
                .await
                .is_err()
        );
        assert_eq!(llm_model::Entity::find().count(&db).await.unwrap(), 0);
        assert_eq!(
            bit::Entity::find_by_id("same-id")
                .one(&db)
                .await
                .unwrap()
                .unwrap()
                .model_slug,
            None
        );
    }

    #[tokio::test]
    async fn existing_bit_can_gain_ratings_and_no_evaluation_keeps_legacy_behavior() {
        let db = database().await;
        let mut original = input("update");
        original.model_evaluation = None;
        original.model_slug = None;
        assert!(validate(&original).unwrap().is_none());
        let saved = save(&db, active(original), true, None).await.unwrap();
        assert!(saved.model_evaluation.is_none());
        let value = input("update");
        let evaluation = validate(&value).unwrap();
        let saved = save(&db, active(value), false, evaluation.as_ref())
            .await
            .unwrap();
        assert!(saved.model_evaluation.is_some());
        assert_eq!(llm_model::Entity::find().count(&db).await.unwrap(), 1);
    }
}
