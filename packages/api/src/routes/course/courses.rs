use crate::{
    deletion::{
        self, AcceptedDeletion, Deleted, DeletionRoot,
        job::{self, not_pending_deletion},
    },
    entity::{
        course, course_module, lesson, meta,
        sea_orm_active_enums::{CourseCategory, CourseDifficulty},
    },
    error::ApiError,
    middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission,
    routes::{
        LanguageParams,
        app::meta::{MediaItem, artwork},
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use flow_like_storage::Path as FlowPath;
use flow_like_storage::object_store::ObjectStoreExt;
use flow_like_types::{anyhow, create_id};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, FromQueryResult, IntoActiveModel,
    QueryFilter, QueryOrder, QuerySelect, Select,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use utoipa::ToSchema;

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct CourseListItem {
    pub id: String,
    pub language: String,
    pub slug: Option<String>,
    pub difficulty: String,
    pub category: String,
    pub estimated_minutes: i32,
    pub is_published: bool,
    pub icon_url: Option<String>,
    pub banner_url: Option<String>,
    pub tags: Vec<String>,
    pub position: Option<i32>,
    pub name: Option<String>,
    pub description: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct CourseUpsertBody {
    pub language: String,
    pub slug: Option<String>,
    pub difficulty: Option<String>,
    pub category: Option<String>,
    pub estimated_minutes: Option<i32>,
    pub is_published: Option<bool>,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub banner_url: Option<String>,
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub position: Option<i32>,
    pub name: String,
    pub description: Option<String>,
    pub long_description: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema, Default)]
pub struct ListCoursesQuery {
    pub language: Option<String>,
    pub category: Option<String>,
    pub difficulty: Option<String>,
    pub include_unpublished: Option<bool>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

fn parse_difficulty(s: &str) -> CourseDifficulty {
    match s.to_uppercase().as_str() {
        "INTERMEDIATE" => CourseDifficulty::Intermediate,
        "ADVANCED" => CourseDifficulty::Advanced,
        "EXPERT" => CourseDifficulty::Expert,
        _ => CourseDifficulty::Beginner,
    }
}

fn parse_category(s: &str) -> CourseCategory {
    match s.to_uppercase().as_str() {
        "GETTING_STARTED" => CourseCategory::GettingStarted,
        "FLOWS" => CourseCategory::Flows,
        "PAGES" => CourseCategory::Pages,
        "EVENTS" => CourseCategory::Events,
        "DATA" => CourseCategory::Data,
        "AI" => CourseCategory::Ai,
        "INTEGRATIONS" => CourseCategory::Integrations,
        "DEPLOYMENT" => CourseCategory::Deployment,
        "ADVANCED" => CourseCategory::Advanced,
        "EXPERT" => CourseCategory::Expert,
        _ => CourseCategory::General,
    }
}

fn difficulty_to_string(d: &CourseDifficulty) -> &'static str {
    match d {
        CourseDifficulty::Beginner => "BEGINNER",
        CourseDifficulty::Intermediate => "INTERMEDIATE",
        CourseDifficulty::Advanced => "ADVANCED",
        CourseDifficulty::Expert => "EXPERT",
    }
}

fn category_to_string(c: &CourseCategory) -> &'static str {
    match c {
        CourseCategory::General => "GENERAL",
        CourseCategory::GettingStarted => "GETTING_STARTED",
        CourseCategory::Flows => "FLOWS",
        CourseCategory::Pages => "PAGES",
        CourseCategory::Events => "EVENTS",
        CourseCategory::Data => "DATA",
        CourseCategory::Ai => "AI",
        CourseCategory::Integrations => "INTEGRATIONS",
        CourseCategory::Deployment => "DEPLOYMENT",
        CourseCategory::Advanced => "ADVANCED",
        CourseCategory::Expert => "EXPERT",
    }
}

fn default_language() -> String {
    "en".to_string()
}

fn normalize_media_extension(extension: &str) -> Result<String, ApiError> {
    let extension = extension
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if extension.is_empty()
        || extension.len() > 10
        || !extension.chars().all(|ch| ch.is_ascii_alphanumeric())
    {
        return Err(ApiError::bad_request("Invalid media extension"));
    }
    Ok(extension)
}

fn transformed_course_media_file_name(value: &str) -> String {
    let media_id = value
        .rsplit_once('.')
        .map_or(value, |(stem, _extension)| stem);
    format!("{media_id}.webp")
}

fn course_media_storage_path(course_id: &str, file_name: &str) -> FlowPath {
    FlowPath::from("media")
        .join("courses")
        .join(course_id)
        .join(file_name)
}

async fn resolve_course_media_url(
    state: &AppState,
    course_id: &str,
    media_id_or_url: Option<&str>,
    fallback: Option<String>,
) -> Option<String> {
    let Some(media_id_or_url) = media_id_or_url.filter(|value| !value.is_empty()) else {
        return fallback;
    };

    if media_id_or_url.starts_with("http://") || media_id_or_url.starts_with("https://") {
        return Some(media_id_or_url.to_string());
    }

    let Ok(master_creds) = state.master_credentials().await else {
        return fallback;
    };
    let Ok(store) = master_creds.to_store(false).await else {
        return fallback;
    };

    let path = course_media_storage_path(
        course_id,
        &transformed_course_media_file_name(media_id_or_url),
    );

    match store
        .sign_cached("GET", &path, Duration::from_secs(60 * 60 * 24))
        .await
    {
        Ok(url) => Some(url.to_string()),
        Err(_) => fallback,
    }
}

/// Courses whose deletion job has not finished yet are already losing their
/// modules, lessons and media, so every listing reads through this.
fn courses_not_deleting() -> Select<course::Entity> {
    course::Entity::find().filter(not_pending_deletion(
        DeletionRoot::Course,
        (course::Entity, course::Column::Id),
    ))
}

async fn check_course_read_access(
    state: &AppState,
    user: &AppUser,
) -> Result<GlobalPermission, ApiError> {
    let permission = user.global_permission(state.clone()).await?;
    if permission.contains(GlobalPermission::ReadCourses)
        || permission.contains(GlobalPermission::WriteCourses)
        || permission.contains(GlobalPermission::Admin)
    {
        Ok(permission)
    } else {
        Err(ApiError::FORBIDDEN)
    }
}

#[utoipa::path(
    get,
    path = "/courses",
    tag = "courses",
    params(
        ("language" = Option<String>, Query, description = "Filter by language code (default: en)"),
        ("category" = Option<String>, Query, description = "Filter by category"),
        ("difficulty" = Option<String>, Query, description = "Filter by difficulty"),
        ("include_unpublished" = Option<bool>, Query, description = "Include unpublished (requires ReadCourses, WriteCourses, or Admin)"),
        ("limit" = Option<u64>, Query, description = "Maximum results (max 100)"),
        ("offset" = Option<u64>, Query, description = "Offset for pagination")
    ),
    responses(
        (status = 200, description = "Returns the list of available learning courses", body = Vec<CourseListItem>)
    )
)]
#[tracing::instrument(name = "GET /courses", skip_all)]
pub async fn list_courses(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Query(q): Query<ListCoursesQuery>,
) -> Result<Json<Vec<CourseListItem>>, ApiError> {
    use sea_orm::sea_query::ExprTrait;
    let language = q.language.clone().unwrap_or_else(|| "en".to_string());
    let limit = Ord::min(q.limit.unwrap_or(100), 100);

    let mut query = courses_not_deleting()
        .order_by_asc(course::Column::Position)
        .order_by_desc(course::Column::UpdatedAt);

    let include_unpublished = q.include_unpublished.unwrap_or(false);
    if include_unpublished {
        check_course_read_access(&state, &user).await?;
    } else {
        query = query.filter(course::Column::IsPublished.eq(true));
    }

    if let Some(cat) = q.category.as_deref() {
        query = query.filter(course::Column::Category.eq(parse_category(cat)));
    }
    if let Some(diff) = q.difficulty.as_deref() {
        query = query.filter(course::Column::Difficulty.eq(parse_difficulty(diff)));
    }

    let courses_with_meta = query
        .find_with_related(meta::Entity)
        .filter(
            meta::Column::Lang
                .eq(&language)
                .or(meta::Column::Lang.eq("en")),
        )
        .limit(Some(limit))
        .offset(q.offset)
        .all(&state.db)
        .await?;

    let mut items = Vec::with_capacity(courses_with_meta.len());
    for (c, metas) in courses_with_meta {
        let chosen = metas
            .iter()
            .find(|m| m.lang == language)
            .or_else(|| metas.first());
        let icon_url = resolve_course_media_url(
            &state,
            &c.id,
            chosen.and_then(|m| m.icon.as_deref()),
            c.icon_url,
        )
        .await;
        let banner_url = resolve_course_media_url(
            &state,
            &c.id,
            chosen.and_then(|m| m.thumbnail.as_deref()),
            c.banner_url,
        )
        .await;

        items.push(CourseListItem {
            id: c.id,
            language: c.language,
            slug: c.slug,
            difficulty: difficulty_to_string(&c.difficulty).into(),
            category: category_to_string(&c.category).into(),
            estimated_minutes: c.estimated_minutes,
            is_published: c.is_published,
            icon_url,
            banner_url,
            tags: c.tags.unwrap_or_default().into(),
            position: c.position,
            name: chosen.map(|m| m.name.clone()),
            description: chosen.and_then(|m| m.description.clone()),
        });
    }

    items.sort_by(|a, b| {
        match (a.position, b.position) {
            (Some(ap), Some(bp)) => ap.cmp(&bp),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| {
            a.name
                .as_deref()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b.name.as_deref().unwrap_or("").to_lowercase())
        })
    });

    Ok(Json(items))
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct CourseDetail {
    pub id: String,
    pub language: String,
    pub slug: Option<String>,
    pub difficulty: String,
    pub category: String,
    pub estimated_minutes: i32,
    pub is_published: bool,
    pub icon_url: Option<String>,
    pub banner_url: Option<String>,
    pub tags: Vec<String>,
    pub position: Option<i32>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub long_description: Option<String>,
}

#[utoipa::path(
    get,
    path = "/courses/{course_id}",
    tag = "courses",
    params(
        ("course_id" = String, Path, description = "Course identifier"),
        ("language" = Option<String>, Query, description = "Preferred language (default: en)")
    ),
    responses(
        (status = 200, description = "Returns the course details with localized metadata", body = CourseDetail),
        (status = 404, description = "Course not found")
    )
)]
#[tracing::instrument(name = "GET /courses/{course_id}", skip(state, user, q))]
pub async fn get_course(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(course_id): Path<String>,
    Query(q): Query<LanguageParams>,
) -> Result<Json<CourseDetail>, ApiError> {
    use sea_orm::sea_query::ExprTrait;
    let language = q.language.clone().unwrap_or_else(|| "en".to_string());

    let (c, metas) = course::Entity::find_by_id(&course_id)
        .find_with_related(meta::Entity)
        .filter(
            meta::Column::Lang
                .eq(&language)
                .or(meta::Column::Lang.eq("en")),
        )
        .all(&state.db)
        .await?
        .into_iter()
        .next()
        .ok_or(ApiError::NOT_FOUND)?;

    if !c.is_published {
        check_course_read_access(&state, &user).await?;
    }

    let chosen = metas
        .iter()
        .find(|m| m.lang == language)
        .or_else(|| metas.first());
    let icon_url = resolve_course_media_url(
        &state,
        &c.id,
        chosen.and_then(|m| m.icon.as_deref()),
        c.icon_url,
    )
    .await;
    let banner_url = resolve_course_media_url(
        &state,
        &c.id,
        chosen.and_then(|m| m.thumbnail.as_deref()),
        c.banner_url,
    )
    .await;

    Ok(Json(CourseDetail {
        id: c.id,
        language: c.language,
        slug: c.slug,
        difficulty: difficulty_to_string(&c.difficulty).into(),
        category: category_to_string(&c.category).into(),
        estimated_minutes: c.estimated_minutes,
        is_published: c.is_published,
        icon_url,
        banner_url,
        tags: c.tags.unwrap_or_default().into(),
        position: c.position,
        name: chosen.map(|m| m.name.clone()),
        description: chosen.and_then(|m| m.description.clone()),
        long_description: chosen.and_then(|m| m.long_description.clone()),
    }))
}

#[utoipa::path(
    put,
    path = "/courses/{course_id}",
    tag = "courses",
    params(("course_id" = String, Path, description = "Course identifier")),
    request_body = CourseUpsertBody,
    responses(
        (status = 200, description = "Course created or updated", body = CourseDetail),
        (status = 403, description = "Forbidden")
    )
)]
#[tracing::instrument(name = "PUT /courses/{course_id}", skip(state, user, body))]
pub async fn upsert_course(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(course_id): Path<String>,
    Json(body): Json<CourseUpsertBody>,
) -> Result<Json<CourseDetail>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WriteCourses)
        .await?;
    let sub = user.sub()?;

    let now = chrono::Utc::now().fixed_offset();
    let existing = course::Entity::find_by_id(&course_id)
        .one(&state.db)
        .await?;

    let difficulty = body
        .difficulty
        .as_deref()
        .map(parse_difficulty)
        .unwrap_or(CourseDifficulty::Beginner);
    let category = body
        .category
        .as_deref()
        .map(parse_category)
        .unwrap_or(CourseCategory::General);

    let saved = state
        .transaction(|txn| {
            let course_id = course_id.clone();
            let body = body.clone();
            let sub = sub.clone();
            let difficulty = difficulty.clone();
            let category = category.clone();
            let existing = existing.clone();
            Box::pin(async move {
                // A `202` only tombstones the root; the row stays until the
                // drain reaches `DeleteRoot`, so re-authoring a course under
                // its old id lands in the update branch. Both branches cancel,
                // in the transaction that writes the row.
                job::cancel(txn, DeletionRoot::Course, &course_id).await?;
                let saved = if let Some(existing) = existing {
                    let mut active = existing.into_active_model();
                    active.language = Set(body.language);
                    active.slug = Set(body.slug);
                    active.difficulty = Set(difficulty);
                    active.category = Set(category);
                    active.estimated_minutes = Set(body.estimated_minutes.unwrap_or(0));
                    active.is_published = Set(body.is_published.unwrap_or(false));
                    active.tags = Set(body.tags.map(Into::into));
                    active.position = Set(body.position);
                    active.updated_at = Set(now);
                    active.update(txn).await?
                } else {
                    course::ActiveModel {
                        id: Set(course_id),
                        language: Set(body.language),
                        slug: Set(body.slug),
                        difficulty: Set(difficulty),
                        category: Set(category),
                        estimated_minutes: Set(body.estimated_minutes.unwrap_or(0)),
                        is_published: Set(body.is_published.unwrap_or(false)),
                        author_id: Set(Some(sub)),
                        icon_url: Set(None),
                        banner_url: Set(None),
                        tags: Set(body.tags.map(Into::into)),
                        position: Set(body.position),
                        created_at: Set(now),
                        updated_at: Set(now),
                    }
                    .insert(txn)
                    .await?
                };
                Ok::<_, ApiError>(saved)
            })
        })
        .await?;

    let existing_meta = meta::Entity::find()
        .filter(meta::Column::CourseId.eq(&course_id))
        .filter(meta::Column::Lang.eq(&body.language))
        .one(&state.db)
        .await?;

    if let Some(m) = existing_meta {
        let mut active = m.into_active_model();
        active.name = Set(body.name.clone());
        active.description = Set(body.description.clone());
        active.long_description = Set(body.long_description.clone());
        active.updated_at = Set(now);
        active.update(&state.db).await?;
    } else {
        let active = meta::ActiveModel {
            id: Set(create_id()),
            lang: Set(body.language.clone()),
            name: Set(body.name.clone()),
            description: Set(body.description.clone()),
            long_description: Set(body.long_description.clone()),
            course_id: Set(Some(course_id.clone())),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        };
        active.insert(&state.db).await?;
    }

    let saved_meta = meta::Entity::find()
        .filter(meta::Column::CourseId.eq(&course_id))
        .filter(meta::Column::Lang.eq(&body.language))
        .one(&state.db)
        .await?;
    let icon_url = resolve_course_media_url(
        &state,
        &saved.id,
        saved_meta.as_ref().and_then(|m| m.icon.as_deref()),
        saved.icon_url.clone(),
    )
    .await;
    let banner_url = resolve_course_media_url(
        &state,
        &saved.id,
        saved_meta.as_ref().and_then(|m| m.thumbnail.as_deref()),
        saved.banner_url.clone(),
    )
    .await;

    Ok(Json(CourseDetail {
        id: saved.id,
        language: saved.language,
        slug: saved.slug,
        difficulty: difficulty_to_string(&saved.difficulty).into(),
        category: category_to_string(&saved.category).into(),
        estimated_minutes: saved.estimated_minutes,
        is_published: saved.is_published,
        icon_url,
        banner_url,
        tags: saved.tags.unwrap_or_default().into(),
        position: saved.position,
        name: Some(body.name),
        description: body.description,
        long_description: body.long_description,
    }))
}

#[derive(Clone, Serialize, Deserialize, ToSchema, FromQueryResult)]
pub struct LessonSummary {
    pub id: String,
    pub module_id: String,
    pub title: String,
    pub position: i32,
    pub estimated_minutes: i32,
    pub is_optional: bool,
    pub has_video: bool,
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct ModuleWithLessons {
    pub id: String,
    pub course_id: String,
    pub title: String,
    pub description: Option<String>,
    pub position: i32,
    pub lessons: Vec<LessonSummary>,
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct CourseStructure {
    pub course: CourseDetail,
    pub modules: Vec<ModuleWithLessons>,
}

#[utoipa::path(
    get,
    path = "/courses/{course_id}/structure",
    tag = "courses",
    params(
        ("course_id" = String, Path, description = "Course identifier"),
        ("language" = Option<String>, Query, description = "Preferred language (default: en)")
    ),
    responses(
        (status = 200, description = "Returns the full course structure with modules and lesson summaries", body = CourseStructure),
        (status = 404, description = "Course not found")
    )
)]
#[tracing::instrument(name = "GET /courses/{course_id}/structure", skip(state, user, q))]
pub async fn get_course_structure(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(course_id): Path<String>,
    Query(q): Query<LanguageParams>,
) -> Result<Json<CourseStructure>, ApiError> {
    use sea_orm::sea_query::ExprTrait;
    let language = q.language.clone().unwrap_or_else(|| "en".to_string());

    let (c, metas) = courses_not_deleting()
        .filter(course::Column::Id.eq(&course_id))
        .find_with_related(meta::Entity)
        .filter(
            meta::Column::Lang
                .eq(&language)
                .or(meta::Column::Lang.eq("en")),
        )
        .all(&state.db)
        .await?
        .into_iter()
        .next()
        .ok_or(ApiError::NOT_FOUND)?;

    if !c.is_published {
        check_course_read_access(&state, &user).await?;
    }

    let chosen = metas
        .iter()
        .find(|m| m.lang == language)
        .or_else(|| metas.first());
    let icon_url = resolve_course_media_url(
        &state,
        &c.id,
        chosen.and_then(|m| m.icon.as_deref()),
        c.icon_url.clone(),
    )
    .await;
    let banner_url = resolve_course_media_url(
        &state,
        &c.id,
        chosen.and_then(|m| m.thumbnail.as_deref()),
        c.banner_url.clone(),
    )
    .await;

    let detail = CourseDetail {
        id: c.id.clone(),
        language: c.language.clone(),
        slug: c.slug.clone(),
        difficulty: difficulty_to_string(&c.difficulty).into(),
        category: category_to_string(&c.category).into(),
        estimated_minutes: c.estimated_minutes,
        is_published: c.is_published,
        icon_url,
        banner_url,
        tags: c.tags.clone().unwrap_or_default().into(),
        position: c.position,
        name: chosen.map(|m| m.name.clone()),
        description: chosen.and_then(|m| m.description.clone()),
        long_description: chosen.and_then(|m| m.long_description.clone()),
    };

    let modules = course_module::Entity::find()
        .filter(not_pending_deletion(
            DeletionRoot::CourseModule,
            (course_module::Entity, course_module::Column::Id),
        ))
        .filter(course_module::Column::CourseId.eq(&course_id))
        .order_by_asc(course_module::Column::Position)
        .all(&state.db)
        .await?;

    let module_ids: Vec<String> = modules.iter().map(|m| m.id.clone()).collect();
    let lessons = if module_ids.is_empty() {
        Vec::new()
    } else {
        lesson::Entity::find()
            .select_only()
            .column_as(lesson::Column::Id, "id")
            .column_as(lesson::Column::ModuleId, "module_id")
            .column_as(lesson::Column::Title, "title")
            .column_as(lesson::Column::Position, "position")
            .column_as(lesson::Column::EstimatedMinutes, "estimated_minutes")
            .column_as(lesson::Column::IsOptional, "is_optional")
            .column_as(lesson::Column::VideoUrl.is_not_null(), "has_video")
            .filter(not_pending_deletion(
                DeletionRoot::Lesson,
                (lesson::Entity, lesson::Column::Id),
            ))
            .filter(lesson::Column::ModuleId.is_in(module_ids))
            .order_by_asc(lesson::Column::Position)
            .into_model::<LessonSummary>()
            .all(&state.db)
            .await?
    };

    let modules_out: Vec<ModuleWithLessons> = modules
        .into_iter()
        .map(|m| {
            let lessons = lessons
                .iter()
                .filter(|l| l.module_id == m.id)
                .cloned()
                .collect();
            ModuleWithLessons {
                id: m.id,
                course_id: m.course_id,
                title: m.title,
                description: m.description,
                position: m.position,
                lessons,
            }
        })
        .collect();

    Ok(Json(CourseStructure {
        course: detail,
        modules: modules_out,
    }))
}

#[derive(Clone, Copy, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CourseMediaItem {
    Icon,
    Thumbnail,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CourseMediaQuery {
    #[serde(default)]
    pub completion: bool,
    #[serde(default = "default_language")]
    pub language: String,
    pub item: CourseMediaItem,
    pub extension: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PushCourseMediaResponse {
    pub signed_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
}

#[utoipa::path(
    put,
    path = "/courses/{course_id}/meta/media",
    tag = "courses",
    description = "Get a signed upload URL for course metadata media.",
    params(
        ("course_id" = String, Path, description = "Course identifier"),
        ("language" = Option<String>, Query, description = "Language code (default en)"),
        ("item" = String, Query, description = "Media item: icon or thumbnail"),
        ("extension" = String, Query, description = "File extension (e.g. png, webp)"),
        ("completion" = Option<bool>, Query, description = "Stage artwork until its completion endpoint succeeds")
    ),
    responses(
        (status = 200, description = "Signed upload URL", body = PushCourseMediaResponse),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Course or metadata not found")
    )
)]
#[tracing::instrument(name = "PUT /courses/{course_id}/meta/media", skip(state, user, query))]
pub async fn push_course_media(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(course_id): Path<String>,
    Query(query): Query<CourseMediaQuery>,
) -> Result<Json<PushCourseMediaResponse>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WriteCourses)
        .await?;

    course::Entity::find_by_id(&course_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;

    if query.completion {
        let metadata = meta::Entity::find()
            .filter(meta::Column::CourseId.eq(&course_id))
            .filter(meta::Column::Lang.eq(&query.language))
            .one(&state.db)
            .await?
            .ok_or(ApiError::NOT_FOUND)?;
        let item = match query.item {
            CourseMediaItem::Icon => MediaItem::Icon,
            CourseMediaItem::Thumbnail => MediaItem::Thumbnail,
        };
        let (signed_url, upload_id) = artwork::prepare(
            &state,
            &user.sub()?,
            &metadata,
            &FlowPath::from("media")
                .join("courses")
                .join(course_id.as_str()),
            item,
            &query.extension,
        )
        .await?;
        return Ok(Json(PushCourseMediaResponse {
            signed_url,
            upload_id: Some(upload_id),
        }));
    }

    let item_id = create_id();
    let extension = normalize_media_extension(&query.extension)?;
    let item_name = format!("{item_id}.{extension}");
    let item = query.item;
    let language = query.language.clone();

    let replaced_media = state
        .transaction(|txn| {
            let course_id = course_id.clone();
            let language = language.clone();
            let item_id = item_id.clone();
            Box::pin(async move {
                let existing_meta = meta::Entity::find()
                    .filter(meta::Column::CourseId.eq(&course_id))
                    .filter(meta::Column::Lang.eq(&language))
                    .one(txn)
                    .await?
                    .ok_or(ApiError::NOT_FOUND)?;

                let mut model: meta::ActiveModel = existing_meta.clone().into();
                model.updated_at = Set(chrono::Utc::now().fixed_offset());

                let replaced = match item {
                    CourseMediaItem::Icon => {
                        model.icon = Set(Some(item_id));
                        existing_meta.icon
                    }
                    CourseMediaItem::Thumbnail => {
                        model.thumbnail = Set(Some(item_id));
                        existing_meta.thumbnail
                    }
                };

                model.update(txn).await?;
                Ok::<_, ApiError>(replaced)
            })
        })
        .await?;

    let master_store = state.master_credentials().await?;
    let master_store = master_store.to_store(false).await?;

    if let Some(replaced) = replaced_media
        && !replaced.starts_with("http://")
        && !replaced.starts_with("https://")
    {
        let path =
            course_media_storage_path(&course_id, &transformed_course_media_file_name(&replaced));
        if let Err(err) = master_store.as_generic().delete(&path).await {
            tracing::error!(
                "Failed to delete replaced course media at {}: {:?}",
                path,
                err
            );
        }
    }

    let path = course_media_storage_path(&course_id, &item_name);
    let signed_url = master_store
        .sign("PUT", &path, Duration::from_secs(60 * 60 * 24))
        .await
        .map_err(|e| {
            let id = create_id();
            tracing::error!(
                "[{}] Failed to sign URL for course media item '{}' - {:?}",
                id,
                item_name,
                e
            );
            ApiError::internal_error(anyhow!("Failed to create signed URL, reference ID: {}", id))
        })?;

    Ok(Json(PushCourseMediaResponse {
        signed_url: signed_url.to_string(),
        upload_id: None,
    }))
}

#[utoipa::path(
    post, path = "/courses/{course_id}/meta/media/{upload_id}/complete", tag = "courses",
    params(
        ("course_id" = String, Path), ("upload_id" = String, Path),
        ("language" = Option<String>, Query, description = "Language used during preparation (default en)")
    ),
    responses((status = 200, description = "Artwork published"), (status = 409, description = "Upload incomplete or metadata changed")),
    security(("bearer_auth" = []), ("api_key" = []), ("pat" = []))
)]
pub async fn complete_course_media(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((course_id, upload_id)): Path<(String, String)>,
    Query(query): Query<LanguageParams>,
) -> Result<Json<()>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WriteCourses)
        .await?;
    course::Entity::find_by_id(&course_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    let metadata = meta::Entity::find()
        .filter(meta::Column::CourseId.eq(&course_id))
        .filter(meta::Column::Lang.eq(query.language.as_deref().unwrap_or("en")))
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    artwork::complete(
        &state,
        &user.sub()?,
        &metadata,
        &FlowPath::from("media")
            .join("courses")
            .join(course_id.as_str()),
        &upload_id,
    )
    .await?;
    Ok(Json(()))
}

#[utoipa::path(
    delete,
    path = "/courses/{course_id}",
    tag = "courses",
    params(("course_id" = String, Path, description = "Course identifier")),
    responses(
        (status = 200, description = "Course deleted"),
        (status = 202, description = "Course queued for deletion; follow the job on `GET /admin/deletions/{job_id}`", body = AcceptedDeletion),
        (status = 403, description = "Forbidden")
    )
)]
#[tracing::instrument(name = "DELETE /courses/{course_id}", skip(state, user))]
pub async fn delete_course(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(course_id): Path<String>,
) -> Result<Deleted<()>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WriteCourses)
        .await?;
    if course::Entity::find_by_id(&course_id)
        .one(&state.db)
        .await?
        .is_none()
    {
        return Ok(Deleted::Completed(()));
    }
    let requested_by = user.sub().ok();
    deletion::delete_now(
        &state,
        DeletionRoot::Course,
        &course_id,
        requested_by.as_deref(),
        (),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::QueryTrait;
    use sea_orm::sea_query::PostgresQueryBuilder;

    #[test]
    fn course_reads_skip_roots_with_an_unfinished_deletion_job() {
        let sql = courses_not_deleting()
            .into_query()
            .to_string(PostgresQueryBuilder);

        assert!(
            sql.contains("NOT EXISTS(SELECT 1 FROM \"DeletionJob\""),
            "{sql}"
        );
        assert!(
            sql.contains(r#""DeletionJob"."rootId" = "Course"."id""#),
            "{sql}"
        );
        assert!(sql.contains(r#""DeletionJob"."status" <> 'DONE'"#), "{sql}");
    }
}
