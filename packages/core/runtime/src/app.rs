use crate::{
    a2ui::widget::Page,
    bit::Metadata,
    flow::{
        board::{Board, BoardCell, VersionType, commands::nodes::copy_paste::CopyPasteCommand},
        event::Event,
    },
    state::FlowLikeState,
    utils::compression::{
        compress_to_file, compress_to_file_json, compress_to_file_json_create, from_compressed,
        from_compressed_json,
    },
};
use flow_like_storage::Path;
use flow_like_storage::object_store::ObjectStoreExt;
use flow_like_types::{FromProto, ToProto, create_id, proto};
use futures::{StreamExt, TryStreamExt};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc, time::SystemTime, vec};
pub mod duplicate;
pub mod remap;
pub mod sharing;
pub mod upstream;

const WIDGET_READ_CONCURRENCY: usize = 8;

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub enum StandardInterfaces {
    Chat,
    Search,
    Form,
    List,
    A2UI,
}

#[derive(Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct FrontendConfiguration {
    pub landing_page: Option<String>,

    /// App-wide stylesheet. Injected once above every page surface and scoped
    /// to the app root, so page-level CSS stays later in document order and
    /// keeps winning ties.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_css: Option<String>,

    /// The app publisher's legal notice (imprint), linked from hosted pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_notice_url: Option<String>,

    /// The app publisher's privacy policy, linked from hosted pages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy_policy_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub enum AppCategory {
    Other = 0,
    Productivity = 1,
    Social = 2,
    Entertainment = 3,
    Education = 4,
    Health = 5,
    Finance = 6,
    Lifestyle = 7,
    Travel = 8,
    News = 9,
    Sports = 10,
    Shopping = 11,
    FoodAndDrink = 12,
    Music = 13,
    Photography = 14,
    Utilities = 15,
    Weather = 16,
    Games = 17,
    Business = 18,
    Communication = 19,
    Anime = 20,
    DocumentsKnowledge = 21,
    DataAnalytics = 22,
    DeveloperTools = 23,
    Operations = 24,
    SalesMarketing = 25,
    CustomerSupport = 26,
    HrPeople = 27,
    SecurityCompliance = 28,
    IndustrialIot = 29,
    ScienceEngineering = 30,
    LearningUniversity = 31,
}

/// What kind of thing the app is, structurally — an agent, a pipeline, a form.
/// Orthogonal to [`AppCategory`], which says what the app is *about*. Left
/// unset until the owner classifies it; the UI derives a suggestion from the
/// app's contents in the meantime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum AppType {
    Agent = 0,
    CustomInterface = 1,
    DataFocus = 2,
    DataPipeline = 3,
    Analytics = 4,
    Form = 5,
    Automation = 6,
    ApiService = 7,
    KnowledgeBase = 8,
    Learning = 9,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub enum AppStatus {
    Active = 0,
    Inactive = 1,
    Archived = 2,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub enum AppVisibility {
    Public = 0,
    PublicRequestAccess = 1,
    Private = 2,
    Prototype = 3,
    Offline = 4,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub enum AppExecutionMode {
    Any = 0,
    Local = 1,
    Remote = 2,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
pub enum AppSearchSort {
    BestRated,
    WorstRated,
    MostPopular,
    LeastPopular,
    MostRelevant,
    LeastRelevant,
    NewestCreated,
    OldestCreated,
    NewestUpdated,
    OldestUpdated,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
pub struct AppSearchQuery {
    pub id: Option<String>,
    pub query: Option<String>,
    pub language: Option<String>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    pub category: Option<AppCategory>,
    pub author: Option<String>,
    pub sort: Option<AppSearchSort>,
    pub tag: Option<String>,
}

/// What [`App::create_board`] produced.
///
/// A board instantiated from a template writes its pages to storage as a side effect, and those
/// pages are the only ones no page-upload call ever describes. Deployments that keep a page row
/// per page therefore need them handed back, or the pages exist on disk and nowhere else.
pub struct CreatedBoard {
    pub board_id: String,
    pub pages: Vec<Page>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct App {
    pub id: String,

    pub status: AppStatus,
    pub visibility: AppVisibility,

    pub authors: Vec<String>,
    pub bits: Vec<String>,
    pub boards: Vec<String>,
    pub events: Vec<String>,
    pub templates: Vec<String>,

    pub changelog: Option<String>,

    pub primary_category: Option<AppCategory>,
    pub secondary_category: Option<AppCategory>,

    /// Owner-declared app type. `None` means unclassified.
    #[serde(default)]
    pub app_type: Option<AppType>,

    pub rating_sum: u64,
    pub rating_count: u64,
    pub download_count: u64,
    pub interactions_count: u64,

    pub avg_rating: Option<f64>,
    pub relevance_score: Option<f64>,
    pub execution_mode: AppExecutionMode,

    pub updated_at: SystemTime,
    pub created_at: SystemTime,

    pub version: Option<String>,

    pub frontend: Option<FrontendConfiguration>,

    pub price: Option<u32>,

    // A2UI Integration - stored as IDs, loaded separately
    #[serde(default)]
    pub widget_ids: Vec<String>,
    #[serde(default)]
    pub page_ids: Vec<String>,

    /// WASM packages required by this app: package_id -> version
    #[serde(default)]
    pub packages: HashMap<String, String>,

    /// Project-level opt-in for the Fork-an-app feature. Apps default to
    /// `false`; the owner must explicitly allow forking before any other
    /// permission check applies.
    #[serde(default)]
    pub allow_forking: bool,

    /// For forked apps: the app this one was forked from. Duplicating or
    /// uploading a fork keeps it, so it names where upstream changes come from.
    #[serde(default)]
    pub forked_from: Option<String>,

    /// For forked apps: when the fork was created.
    #[serde(default)]
    pub forked_at: Option<SystemTime>,

    /// For forked apps: the [`remap::derive_id`] seeds that carried the ids
    /// of `forked_from` into this app, oldest first (see
    /// [`remap::derive_lineage_id`]). `Some(vec![])` means the ids were
    /// copied unchanged; `None` means the mapping was never recorded.
    #[serde(default)]
    pub fork_id_seeds: Option<Vec<String>>,

    /// Set on a bot's workspace: the id of the bot it belongs to. App lists hide such apps.
    #[serde(default)]
    pub bot_id: Option<String>,

    /// The owner refuses bots here; every host answers a bot's access with `APP_REFUSES_BOTS`.
    #[serde(default)]
    pub refuse_bots: bool,

    #[serde(skip)]
    pub app_state: Option<Arc<FlowLikeState>>,
}

impl Clone for App {
    fn clone(&self) -> Self {
        Self {
            id: self.id.clone(),
            status: self.status.clone(),
            visibility: self.visibility.clone(),
            authors: self.authors.clone(),
            boards: self.boards.clone(),
            templates: self.templates.clone(),
            bits: self.bits.clone(),
            events: self.events.clone(),
            changelog: self.changelog.clone(),
            avg_rating: self.avg_rating,
            download_count: self.download_count,
            interactions_count: self.interactions_count,
            rating_count: self.rating_count,
            rating_sum: self.rating_sum,
            relevance_score: self.relevance_score,
            primary_category: self.primary_category.clone(),
            secondary_category: self.secondary_category.clone(),
            app_type: self.app_type.clone(),
            updated_at: self.updated_at,
            created_at: self.created_at,
            version: self.version.clone(),
            price: self.price,
            execution_mode: self.execution_mode.clone(),
            app_state: self.app_state.clone(),
            frontend: self.frontend.clone(),
            widget_ids: self.widget_ids.clone(),
            page_ids: self.page_ids.clone(),
            packages: self.packages.clone(),
            allow_forking: self.allow_forking,
            forked_from: self.forked_from.clone(),
            forked_at: self.forked_at,
            fork_id_seeds: self.fork_id_seeds.clone(),
            bot_id: self.bot_id.clone(),
            refuse_bots: self.refuse_bots,
        }
    }
}

impl App {
    pub async fn new(
        id: Option<String>,
        meta: Metadata,
        bits: Vec<String>,
        app_state: Arc<FlowLikeState>,
    ) -> flow_like_types::Result<Self> {
        let id = id.unwrap_or(create_id());

        App::push_meta(id.clone(), meta, app_state.clone(), None, None).await?;

        let item = Self {
            id,
            authors: vec![],
            bits,
            boards: vec![],
            events: vec![],
            templates: vec![],
            updated_at: SystemTime::now(),
            created_at: SystemTime::now(),
            version: None,
            status: AppStatus::Active,
            visibility: AppVisibility::Offline,
            changelog: None,
            avg_rating: None,
            download_count: 0,
            interactions_count: 0,
            rating_count: 0,
            rating_sum: 0,
            relevance_score: None,
            execution_mode: AppExecutionMode::Any,

            primary_category: None,
            secondary_category: None,
            app_type: None,

            price: None,

            frontend: None,
            widget_ids: vec![],
            page_ids: vec![],
            packages: HashMap::new(),
            allow_forking: false,
            forked_from: None,
            forked_at: None,
            fork_id_seeds: None,
            bot_id: None,
            refuse_bots: false,
            app_state: Some(app_state.clone()),
        };

        Ok(item)
    }

    pub async fn load(id: String, app_state: Arc<FlowLikeState>) -> flow_like_types::Result<Self> {
        let storage_root = Path::from("apps").join(id.clone());

        let store = FlowLikeState::project_meta_store(&app_state)
            .await?
            .as_generic();

        let app: flow_like_types::proto::App =
            from_compressed(store, storage_root.join("manifest.app")).await?;
        let mut app = App::from_proto(app);
        app.app_state = Some(app_state.clone());

        Ok(app)
    }

    pub fn calculate_relevance_score(&mut self) -> f64 {
        let downloads = self.download_count as f64;
        let sum_ratings = self.rating_sum as f64;
        let rating_count = self.rating_count as f64;
        let interactions = self.interactions_count as f64;
        let avg_rating = sum_ratings / rating_count;
        self.avg_rating = Some(avg_rating);
        let relevance =
            (downloads * 2.0 + interactions) * (1.0 + avg_rating / 5.0) * (rating_count.ln() + 1.0);
        self.relevance_score = Some(relevance);
        relevance
    }

    pub async fn get_meta(
        id: String,
        app_state: Arc<FlowLikeState>,
        language: Option<String>,
        template_id: Option<String>,
    ) -> flow_like_types::Result<Metadata> {
        let store = FlowLikeState::project_storage_store(&app_state)
            .await?
            .as_generic();

        let mut metadata_path = Path::from("apps").join(id).join("metadata");
        if let Some(template_id) = template_id {
            metadata_path = metadata_path.join("templates").join(template_id);
        }
        let languages = [
            language.unwrap_or_else(|| "en".to_string()),
            "en".to_string(),
        ];

        // Try requested language first, then fallback to English
        for lang in languages
            .iter()
            .take_while(|&l| l != &languages[1] || l == &languages[0])
        {
            let meta_path = metadata_path.clone().join(format!("{}.meta", lang));

            if let Ok(metadata) = from_compressed::<proto::Metadata>(store.clone(), meta_path).await
            {
                return Ok(Metadata::from_proto(metadata));
            }
        }

        Err(flow_like_types::anyhow!(
            "No metadata found for app {}",
            metadata_path
        ))
    }

    pub async fn push_meta(
        id: String,
        metadata: Metadata,
        app_state: Arc<FlowLikeState>,
        language: Option<String>,
        template_id: Option<String>,
    ) -> flow_like_types::Result<()> {
        let store = FlowLikeState::project_storage_store(&app_state)
            .await?
            .as_generic();

        let language = language.unwrap_or_else(|| "en".to_string());
        let mut meta_path = Path::from("apps").join(id).join("metadata");

        if let Some(template_id) = template_id {
            meta_path = meta_path.join("templates").join(template_id);
        }

        let meta_path = meta_path.join(format!("{}.meta", language));

        let proto_metadata = metadata.to_proto();
        compress_to_file(store, meta_path, &proto_metadata).await?;

        Ok(())
    }

    pub async fn create_board(
        &mut self,
        id: Option<String>,
        template: Option<Board>,
    ) -> flow_like_types::Result<CreatedBoard> {
        let storage_root = Path::from("apps").join(self.id.clone());
        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let mut board = Board::new(id, storage_root.clone(), state.clone());
        let mut pages = Vec::new();
        if let Some(mut template) = template {
            template.ensure_supported_format()?;
            template.validate_geometry_contracts()?;
            board.format_version = template.required_format_version();
            // A template that crossed a serialization boundary — an API request body, the desktop
            // IPC bridge — arrives without `app_state`/`board_dir`, which are runtime-only. Its
            // page payloads still live on this app's store under the template layout, so rebind it
            // before trying to read them.
            if template.app_state.is_none() {
                template.app_state = Some(state.clone());
                template.board_dir = storage_root.clone();
            }
            board.variables = template.variables.clone();
            let mut paste_command = {
                let nodes = template.nodes.values().cloned().collect::<Vec<_>>();
                let comments = template.comments.values().cloned().collect::<Vec<_>>();
                let layers = template.layers.values().cloned().collect::<Vec<_>>();
                CopyPasteCommand::new(nodes, comments, layers, (0.0, 0.0, 0.0))
            };
            // Schemas and descriptions are compacted into `Board::refs`. They must be present
            // while the paste command runs because `execute_command` performs node migrations and
            // cleanup immediately afterwards. Adding them later makes cleanup hash the ref key as
            // if it were the schema itself, leaving the instantiated board with an unresolved
            // ref-to-ref chain.
            paste_command.original_variables = template.variables.values().cloned().collect();
            paste_command.original_refs = template
                .refs
                .iter()
                .filter(|(key, _)| !crate::flow::board::is_internal_board_ref(key.as_str()))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let paste_command =
                crate::flow::board::commands::GenericCommand::CopyPaste(paste_command);
            let executed = board.execute_command(paste_command, state.clone()).await?;
            // Page payloads point at nodes by id, so they can only follow the copy if they know
            // what the paste renamed each node to.
            let node_translation = match executed {
                crate::flow::board::commands::GenericCommand::CopyPaste(command) => {
                    command.translated_ids
                }
                _ => HashMap::new(),
            };

            let source_app_id = template.board_dir.filename().map(str::to_string);
            let app_translation = source_app_id
                .as_deref()
                .filter(|source_app_id| *source_app_id != self.id.as_str())
                .map(|source_app_id| (source_app_id, self.id.as_str()));

            pages = board
                .instantiate_template_pages(&template, &node_translation, app_translation, None)
                .await?;

            // A board payload replayed under its own id — the offline-to-online migration ships
            // one per board and uploads that board's pages separately — keeps the page ids it came
            // with, because those uploads are what materializes them. Ids belonging to a *different*
            // board are never adopted: `Page.id` is a global primary key, so a second board
            // claiming them collides with the original the moment either is persisted.
            if pages.is_empty() && template.id == board.id {
                board.page_ids = template.page_ids.clone();
                board.mark_changed();
            }
        }
        board.save(None).await?;
        self.boards.push(board.id.clone());
        self.updated_at = SystemTime::now();
        Ok(CreatedBoard {
            board_id: board.id,
            pages,
        })
    }

    /// Add `board` under the board, node, pin and layer ids it already carries. Only for graphs
    /// whose ids the caller minted itself, like an upload the server re-keyed with
    /// [`remap::remap_board`]; a graph straight from a client goes through
    /// [`Self::create_board`], which mints fresh ids.
    pub async fn create_board_with_ids(
        &mut self,
        mut board: Board,
    ) -> flow_like_types::Result<String> {
        if self.boards.contains(&board.id) {
            return Err(flow_like_types::anyhow!(
                "board {} already exists in app {}",
                board.id,
                self.id
            ));
        }
        board.ensure_supported_format()?;
        board.validate_geometry_contracts()?;
        board.app_state = Some(
            self.app_state
                .clone()
                .ok_or(flow_like_types::anyhow!("App state not found"))?,
        );
        board.board_dir = Path::from("apps").join(self.id.clone());
        board.mark_changed();
        board.save(None).await?;
        self.boards.push(board.id.clone());
        self.updated_at = SystemTime::now();
        Ok(board.id)
    }

    pub async fn boards_configured(&self) -> bool {
        for board_id in &self.boards {
            let board = self.open_board(board_id.clone(), Some(false), None).await;
            if let Ok(board) = board {
                let vars = board
                    .snapshot()
                    .variables
                    .values()
                    .cloned()
                    .collect::<Vec<_>>();
                for var in vars {
                    if var.default_value.is_none() {
                        return false;
                    }
                }
            }
        }

        true
    }

    pub async fn open_board(
        &self,
        board_id: String,
        register: Option<bool>,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<Arc<BoardCell>> {
        let storage_root = Path::from("apps").join(self.id.clone());
        let registry_key = match version {
            Some((major, minor, patch)) => format!("{board_id}-{major}-{minor}-{patch}"),
            None => board_id.clone(),
        };
        if let Some(app_state) = &self.app_state {
            let board = app_state
                .board_registry
                .get(&registry_key)
                .map(|entry| entry.value().clone());
            if let Some(board) = board {
                board.snapshot().ensure_supported_format()?;
                return Ok(board);
            }
        }

        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;

        let board = Board::load(storage_root, &board_id, state, version).await?;
        let board_ref = Arc::new(BoardCell::new(board));
        let register = register.unwrap_or(false);
        if register && let Some(app_state) = &self.app_state {
            // Another opener may have registered and edited the board while storage was read.
            // All registered callers must share its writer lock and published snapshot.
            let board = app_state
                .board_registry
                .entry(registry_key)
                .or_insert(board_ref)
                .value()
                .clone();
            board.snapshot().ensure_supported_format()?;
            return Ok(board);
        }

        Ok(board_ref)
    }

    /// Load a board directly from its persisted object, bypassing the
    /// process-local board registry.
    ///
    /// The registry is ideal for interactive editing, but publication paths
    /// must not use a cached draft as their source of truth: another API
    /// process may already have committed a newer floating board under the
    /// same semantic version. Immutable/version-pinning workflows should use
    /// this method before deciding which content to publish.
    pub async fn open_board_authoritative(
        &self,
        board_id: String,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<Arc<BoardCell>> {
        let storage_root = Path::from("apps").join(self.id.clone());
        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let board = Board::load(storage_root, &board_id, state, version).await?;
        Ok(Arc::new(BoardCell::new(board)))
    }

    pub async fn delete_board(&mut self, board_id: &str) -> flow_like_types::Result<()> {
        self.boards.retain(|b| b != board_id);
        let board_dir = Path::from("apps")
            .join(self.id.clone())
            .join(format!("{}.board", board_id));

        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&state)
            .await?
            .as_generic();
        store.delete(&board_dir).await?;

        if let Some(app_state) = &self.app_state {
            app_state.remove_board(board_id)?;
        }

        // Remove all versions of the board
        let versions_path = Path::from("apps")
            .join(self.id.clone())
            .join("versions")
            .join(board_id);
        let locations = store
            .list(Some(&versions_path))
            .map_ok(|m| m.location)
            .boxed();

        store
            .delete_stream(locations)
            .try_collect::<Vec<Path>>()
            .await?;

        // Compiled artifacts are derived from the versions removed above.
        let compiled_path = Path::from("apps")
            .join(self.id.clone())
            .join("compiled")
            .join(board_id);
        let compiled_locations = store
            .list(Some(&compiled_path))
            .map_ok(|m| m.location)
            .boxed();
        store
            .delete_stream(compiled_locations)
            .try_collect::<Vec<Path>>()
            .await?;

        self.updated_at = SystemTime::now();
        self.save().await?;
        Ok(())
    }

    // EVENTS

    pub async fn get_event_versions(
        &self,
        event_id: &str,
    ) -> flow_like_types::Result<Vec<(u32, u32, u32)>> {
        let event = Event::load(event_id, self, None).await?;
        let versions = event.get_versions(self).await?;
        Ok(versions)
    }

    pub async fn get_event(
        &self,
        event_id: &str,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<Event> {
        let event = Event::load(event_id, self, version).await?;
        Ok(event)
    }

    pub async fn upsert_event(
        &mut self,
        event: Event,
        version_type: Option<VersionType>,
        enforce_id: Option<bool>,
    ) -> flow_like_types::Result<Event> {
        let enforce_id = enforce_id.unwrap_or(false);
        let mut event = event;

        let saved_event = event.upsert(self, version_type, enforce_id).await?;

        if !self.events.contains(&saved_event.id) {
            self.events.push(saved_event.id.clone());
        }

        self.updated_at = SystemTime::now();
        self.save().await?;
        Ok(saved_event)
    }

    pub async fn validate_event(
        &self,
        event_id: &str,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<()> {
        let event = Event::load(event_id, self, version).await?;
        event.validate_event_references(self).await?;

        Ok(())
    }

    pub async fn delete_event(&mut self, event_id: &str) -> flow_like_types::Result<()> {
        self.events.retain(|e| e != event_id);

        let event = Event::load(event_id, self, None).await?;
        event.delete(self).await?;

        self.updated_at = SystemTime::now();
        self.save().await?;
        Ok(())
    }

    // TEMPLATES

    pub async fn upsert_template(
        &mut self,
        template_id: Option<String>,
        version_type: VersionType,
        board_id: String,
        board_version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<(String, (u32, u32, u32))> {
        let explicit_template_id = template_id.is_some();
        let mut template_id = template_id.unwrap_or_else(create_id);
        let new_template = self
            .open_board(board_id, Some(false), board_version)
            .await?;
        let old_template = self.open_template(template_id.clone(), None).await.ok();

        if old_template.is_none() && !explicit_template_id {
            template_id = create_id();
        }

        let template: (u32, u32, u32) = new_template
            .snapshot()
            .create_template(template_id.clone(), version_type, old_template, None)
            .await?;

        if !self.templates.contains(&template_id) {
            self.templates.push(template_id.clone());
        }

        self.updated_at = SystemTime::now();
        self.save().await?;

        Ok((template_id, template))
    }

    pub async fn push_template_data(
        &self,
        template_id: String,
        data: Board,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<()> {
        let app_state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let mut data = data;
        data.app_state = Some(app_state.clone());
        data.id = template_id.clone();
        data.board_dir = Path::from("apps").join(self.id.clone());

        // Record-only: this is a template fetched from the hub being cached locally, so its page
        // ids have no payloads on this store to copy from.
        if let Some(version) = version {
            data.overwrite_template_version(version, None, None).await?;
        } else {
            data.save_as_template(None, None).await?;
        }

        Ok(())
    }

    pub async fn get_template(
        &self,
        template_id: &str,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<Board> {
        let storage_root = Path::from("apps").join(self.id.clone());

        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;

        let template = Board::load_template(storage_root, template_id, state, version).await?;

        Ok(template)
    }

    pub async fn get_template_versions(
        &self,
        template_id: &str,
    ) -> flow_like_types::Result<Vec<(u32, u32, u32)>> {
        let storage_root = Path::from("apps").join(self.id.clone());

        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;

        let template = Board::load_template(storage_root, template_id, state, None).await?;
        let versions = template.get_template_versions(None).await?;
        Ok(versions)
    }

    pub async fn open_template(
        &self,
        template_id: String,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<Board> {
        let storage_root = Path::from("apps").join(self.id.clone());

        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;

        let template = Board::load_template(storage_root, &template_id, state, version).await?;

        Ok(template)
    }

    /// Drop the template from the app's own list without touching its stored board, versions or
    /// page payloads. Split out of [`Self::delete_template`] so a deployment that sweeps object
    /// storage asynchronously can hide the template first and remove its objects afterwards.
    pub async fn detach_template(&mut self, template_id: &str) -> flow_like_types::Result<()> {
        self.templates.retain(|b| b != template_id);
        self.updated_at = SystemTime::now();
        self.save().await
    }

    pub async fn delete_template(&mut self, template_id: &str) -> flow_like_types::Result<()> {
        let template_dir = Path::from("apps")
            .join(self.id.clone())
            .join(format!("{}.template", template_id));

        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&state)
            .await?
            .as_generic();
        store.delete(&template_dir).await?;

        // Remove all versions of the board
        let versions_path = Path::from("apps")
            .join(self.id.clone())
            .join("templates")
            .join("versions")
            .join(template_id);
        let locations = store
            .list(Some(&versions_path))
            .map_ok(|m| m.location)
            .boxed();

        store
            .delete_stream(locations)
            .try_collect::<Vec<Path>>()
            .await?;

        // The template's own page payloads sit next to the board files, outside the version tree
        // the sweep above walks, so they would otherwise outlive the template forever.
        let pages_path =
            Board::template_pages_dir(&Path::from("apps").join(self.id.clone()), template_id);
        let page_locations = store.list(Some(&pages_path)).map_ok(|m| m.location).boxed();
        // A template that never had pages has no directory at all, which a
        // filesystem store reports as an error rather than an empty listing.
        // Leaving payloads behind is a leak; failing the delete over their
        // absence would be a bug.
        if let Err(error) = store
            .delete_stream(page_locations)
            .try_collect::<Vec<Path>>()
            .await
        {
            tracing::warn!("sweeping pages of template {}: {}", template_id, error);
        }

        self.detach_template(template_id).await
    }

    pub async fn push_template_meta(
        &self,
        template_id: &str,
        language: Option<String>,
        meta: Metadata,
    ) -> flow_like_types::Result<()> {
        let language = language.unwrap_or_else(|| "en".to_string());
        let store = FlowLikeState::project_storage_store(&self.app_state.clone().unwrap())
            .await?
            .as_generic();

        let meta_path = Path::from("apps")
            .join(self.id.clone())
            .join("metadata")
            .join("templates")
            .join(template_id)
            .join(format!("{}.meta", language));

        let proto_metadata = meta.to_proto();
        compress_to_file(store, meta_path, &proto_metadata).await?;
        Ok(())
    }

    pub async fn get_template_meta(
        &self,
        template_id: &str,
        language: Option<String>,
    ) -> flow_like_types::Result<Metadata> {
        let store = FlowLikeState::project_storage_store(&self.app_state.clone().unwrap())
            .await?
            .as_generic();

        let language = language.unwrap_or_else(|| "en".to_string());
        let meta_path = Path::from("apps")
            .join(self.id.clone())
            .join("metadata")
            .join("templates")
            .join(template_id)
            .join(format!("{}.meta", language));

        let metadata = from_compressed::<proto::Metadata>(store.clone(), meta_path).await;
        if let Err(e) = metadata {
            eprintln!("Failed to get template metadata: {}", e);
            let meta_path = Path::from("apps")
                .join(self.id.clone())
                .join("metadata")
                .join("templates")
                .join(template_id)
                .join("en.meta");
            let metadata = from_compressed::<proto::Metadata>(store, meta_path).await;
            if let Err(e) = metadata {
                eprintln!("Failed to get template metadata in English: {}", e);
                return Err(flow_like_types::anyhow!(
                    "No metadata found for template {} in any language",
                    template_id
                ));
            }
            return Ok(Metadata::from_proto(metadata?));
        }

        Ok(Metadata::from_proto(metadata?))
    }

    // WIDGETS

    /// Get all widgets for this app
    pub async fn get_widgets(&self) -> flow_like_types::Result<Vec<crate::a2ui::widget::Widget>> {
        // Widget actions load this inventory before rendering. Overlap storage
        // reads while retaining manifest order and skipping unreadable entries.
        Ok(futures::stream::iter(self.widget_ids.clone())
            .map(|widget_id| self.open_widget(widget_id, None))
            .buffered(WIDGET_READ_CONCURRENCY)
            .filter_map(|widget| async move { widget.ok() })
            .collect()
            .await)
    }

    /// Open/load a widget by ID with optional version
    pub async fn open_widget(
        &self,
        widget_id: String,
        version: Option<(u32, u32, u32)>,
    ) -> flow_like_types::Result<crate::a2ui::widget::Widget> {
        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&state)
            .await?
            .as_generic();

        let widget_path = if let Some(v) = version {
            Path::from("apps")
                .join(self.id.clone())
                .join("widgets")
                .join("versions")
                .join(widget_id.as_str())
                .join(format!("{}-{}-{}.widget", v.0, v.1, v.2))
        } else {
            Path::from("apps")
                .join(self.id.clone())
                .join(format!("{}.widget", widget_id))
        };

        let widget: crate::a2ui::widget::Widget = from_compressed_json(store, widget_path).await?;
        Ok(widget)
    }

    /// Save/create a widget
    pub async fn save_widget(
        &mut self,
        widget: &crate::a2ui::widget::Widget,
    ) -> flow_like_types::Result<()> {
        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&state)
            .await?
            .as_generic();

        let widget_path = Path::from("apps")
            .join(self.id.clone())
            .join(format!("{}.widget", widget.id));

        compress_to_file_json(store, widget_path, widget).await?;

        // Seed the metadata sidecar exactly like the remote widget upsert does.
        // Local-only creation paths never wrote one, so every listing that reads
        // names from metadata fell back to showing the raw widget id.
        if !self.has_widget_meta(&widget.id).await {
            let meta = Metadata {
                name: widget.name.clone(),
                description: widget.description.clone().unwrap_or_default(),
                tags: widget.tags.clone(),
                ..Default::default()
            };
            if let Err(e) = self.push_widget_meta(&widget.id, None, meta).await {
                eprintln!("Failed to seed metadata for widget {}: {}", widget.id, e);
            }
        }

        // Add widget ID to the list if not already present
        if !self.widget_ids.contains(&widget.id) {
            self.widget_ids.push(widget.id.clone());
            self.save().await?;
        }

        Ok(())
    }

    /// Cache an authoritative remote snapshot without replacing the working copy.
    pub async fn cache_widget_version(
        &self,
        widget: &crate::a2ui::widget::Widget,
    ) -> flow_like_types::Result<()> {
        let version = widget.version.ok_or(flow_like_types::anyhow!(
            "A widget snapshot must have a version"
        ))?;
        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&state)
            .await?
            .as_generic();
        let version_path = Path::from("apps")
            .join(self.id.clone())
            .join("widgets")
            .join("versions")
            .join(widget.id.as_str())
            .join(format!("{}-{}-{}.widget", version.0, version.1, version.2));
        compress_to_file_json(store, version_path, widget).await
    }

    /// Cache a hosted app's complete widget inventory before local execution.
    pub async fn cache_widgets(
        &mut self,
        widgets: &[crate::a2ui::widget::Widget],
    ) -> flow_like_types::Result<()> {
        // Keep the same manifest instance while saving definitions so new IDs
        // cannot overwrite each other through concurrent read-modify-writes.
        for widget in widgets {
            self.save_widget(widget).await?;
        }
        self.widget_ids = widgets.iter().map(|widget| widget.id.clone()).collect();
        // An empty inventory also replaces the manifest, excluding widgets
        // deleted on another device from local runtime resolution.
        self.save().await
    }

    /// Quiet existence check for a widget's metadata sidecar.
    async fn has_widget_meta(&self, widget_id: &str) -> bool {
        let Some(state) = self.app_state.clone() else {
            return false;
        };
        let Ok(store) = FlowLikeState::project_storage_store(&state).await else {
            return false;
        };

        let meta_path = Path::from("apps")
            .join(self.id.clone())
            .join("metadata")
            .join("widgets")
            .join(widget_id)
            .join("en.meta");

        store.as_generic().head(&meta_path).await.is_ok()
    }

    /// Delete a widget
    pub async fn delete_widget(&mut self, widget_id: &str) -> flow_like_types::Result<()> {
        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&state)
            .await?
            .as_generic();

        let widget_path = Path::from("apps")
            .join(self.id.clone())
            .join(format!("{}.widget", widget_id));
        store.delete(&widget_path).await?;

        // Delete all versions
        let versions_path = Path::from("apps")
            .join(self.id.clone())
            .join("widgets")
            .join("versions")
            .join(widget_id);
        let locations = store
            .list(Some(&versions_path))
            .map_ok(|m| m.location)
            .boxed();
        store
            .delete_stream(locations)
            .try_collect::<Vec<Path>>()
            .await?;

        // The sidecar lives on the storage store, in its own per-language folder.
        // `save_widget` only seeds one when absent, so leaving it behind lets a
        // widget recreated under the same id resurrect the deleted name.
        let meta_store = FlowLikeState::project_storage_store(&state)
            .await?
            .as_generic();
        let meta_path = Path::from("apps")
            .join(self.id.clone())
            .join("metadata")
            .join("widgets")
            .join(widget_id);
        let meta_locations = meta_store
            .list(Some(&meta_path))
            .map_ok(|m| m.location)
            .boxed();
        // A widget that never had a sidecar has no directory at all, which a
        // filesystem store reports as an error rather than an empty listing.
        if let Err(error) = meta_store
            .delete_stream(meta_locations)
            .try_collect::<Vec<Path>>()
            .await
        {
            tracing::warn!("sweeping metadata of widget {}: {}", widget_id, error);
        }

        // Remove widget ID from the list
        self.widget_ids.retain(|id| id != widget_id);
        self.save().await?;

        Ok(())
    }

    /// Publish an immutable snapshot of a widget and advance its working copy.
    ///
    /// Allocate above the working copy and all published versions so restoring
    /// an old draft cannot reuse a snapshot that another device already cached.
    /// Conditional creation also prevents concurrent publishers from replacing
    /// each other's snapshot. An interrupted publish reserves its version; the
    /// next attempt advances to a fresh one.
    pub async fn create_widget_version(
        &mut self,
        widget_id: &str,
        version_type: crate::a2ui::widget::VersionType,
    ) -> flow_like_types::Result<(u32, u32, u32)> {
        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&state)
            .await?
            .as_generic();

        let mut widget = self.open_widget(widget_id.to_string(), None).await?;
        if let Some(latest) = self.get_widget_versions(widget_id).await?.first()
            && Some(*latest) > widget.version
        {
            widget.version = Some(*latest);
        }
        widget.bump_version(version_type);
        let version = widget.version.ok_or(flow_like_types::anyhow!(
            "Widget version missing after bump"
        ))?;

        let version_path = Path::from("apps")
            .join(self.id.clone())
            .join("widgets")
            .join("versions")
            .join(widget_id.to_string())
            .join(format!("{}-{}-{}.widget", version.0, version.1, version.2));
        compress_to_file_json_create(store, version_path, &widget).await?;

        self.save_widget(&widget).await?;

        Ok(version)
    }

    /// Get all versions of a widget
    pub async fn get_widget_versions(
        &self,
        widget_id: &str,
    ) -> flow_like_types::Result<Vec<(u32, u32, u32)>> {
        let state = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&state)
            .await?
            .as_generic();

        let versions_path = Path::from("apps")
            .join(self.id.clone())
            .join("widgets")
            .join("versions")
            .join(widget_id);

        let mut versions = Vec::new();
        let mut stream = store.list(Some(&versions_path));
        while let Some(entry) = stream.next().await {
            if let std::result::Result::Ok(entry) = entry {
                let filename = entry.location.filename().unwrap_or_default();
                if let Some(version_str) = filename.strip_suffix(".widget") {
                    let parts: Vec<&str> = version_str.split('-').collect();
                    if parts.len() == 3
                        && let (
                            std::result::Result::Ok(major),
                            std::result::Result::Ok(minor),
                            std::result::Result::Ok(patch),
                        ) = (parts[0].parse(), parts[1].parse(), parts[2].parse())
                    {
                        versions.push((major, minor, patch));
                    }
                }
            }
        }

        versions.sort_unstable_by(|a, b| b.cmp(a));
        Ok(versions)
    }

    /// Push widget metadata for a specific language
    pub async fn push_widget_meta(
        &self,
        widget_id: &str,
        language: Option<String>,
        meta: Metadata,
    ) -> flow_like_types::Result<()> {
        let language = language.unwrap_or_else(|| "en".to_string());
        let store = FlowLikeState::project_storage_store(&self.app_state.clone().unwrap())
            .await?
            .as_generic();

        let meta_path = Path::from("apps")
            .join(self.id.clone())
            .join("metadata")
            .join("widgets")
            .join(widget_id)
            .join(format!("{}.meta", language));

        let proto_metadata = meta.to_proto();
        compress_to_file(store, meta_path, &proto_metadata).await?;
        Ok(())
    }

    /// Get widget metadata for a specific language
    pub async fn get_widget_meta(
        &self,
        widget_id: &str,
        language: Option<String>,
    ) -> flow_like_types::Result<Metadata> {
        let store = FlowLikeState::project_storage_store(&self.app_state.clone().unwrap())
            .await?
            .as_generic();

        let language = language.unwrap_or_else(|| "en".to_string());
        let meta_path = Path::from("apps")
            .join(self.id.clone())
            .join("metadata")
            .join("widgets")
            .join(widget_id)
            .join(format!("{}.meta", language));

        let metadata = from_compressed::<proto::Metadata>(store.clone(), meta_path).await;
        if let Err(e) = metadata {
            eprintln!("Failed to get widget metadata: {}", e);
            let meta_path = Path::from("apps")
                .join(self.id.clone())
                .join("metadata")
                .join("widgets")
                .join(widget_id)
                .join("en.meta");
            let metadata = from_compressed::<proto::Metadata>(store, meta_path).await;
            if let Err(e) = metadata {
                eprintln!("Failed to get widget metadata in English: {}", e);
                return Err(flow_like_types::anyhow!(
                    "No metadata found for widget {} in any language",
                    widget_id
                ));
            }
            return Ok(Metadata::from_proto(metadata?));
        }

        Ok(Metadata::from_proto(metadata?))
    }

    // PAGES
    //
    // Page content lives on `Board` (`apps/{app}/_{board_id}/{page_id}.page`,
    // compressed binary `proto::Page`). The previous app-level helpers
    // (`save_page` / `open_page` / `get_pages` / `delete_page` /
    // `get_page_versions`) wrote a parallel JSON layout at
    // `apps/{app}/{page_id}.page` and were the source of the online-fork
    // 404s. They've been removed; route page operations through the
    // owning `Board` (`Board::save_page` / `load_page` / `delete_page` /
    // `load_versioned_page`). `Board::load_page` falls back to the
    // legacy app-level path so pages saved before this change stay
    // readable.

    /// Push page metadata for a specific language
    pub async fn push_page_meta(
        &self,
        page_id: &str,
        language: Option<String>,
        meta: Metadata,
    ) -> flow_like_types::Result<()> {
        let language = language.unwrap_or_else(|| "en".to_string());
        let store = FlowLikeState::project_storage_store(&self.app_state.clone().unwrap())
            .await?
            .as_generic();

        let meta_path = Path::from("apps")
            .join(self.id.clone())
            .join("metadata")
            .join("pages")
            .join(page_id)
            .join(format!("{}.meta", language));

        let proto_metadata = meta.to_proto();
        compress_to_file(store, meta_path, &proto_metadata).await?;
        Ok(())
    }

    /// Get page metadata for a specific language
    pub async fn get_page_meta(
        &self,
        page_id: &str,
        language: Option<String>,
    ) -> flow_like_types::Result<Metadata> {
        let store = FlowLikeState::project_storage_store(&self.app_state.clone().unwrap())
            .await?
            .as_generic();

        let language = language.unwrap_or_else(|| "en".to_string());
        let meta_path = Path::from("apps")
            .join(self.id.clone())
            .join("metadata")
            .join("pages")
            .join(page_id)
            .join(format!("{}.meta", language));

        let metadata = from_compressed::<proto::Metadata>(store.clone(), meta_path).await;
        if let Err(e) = metadata {
            eprintln!("Failed to get page metadata: {}", e);
            let meta_path = Path::from("apps")
                .join(self.id.clone())
                .join("metadata")
                .join("pages")
                .join(page_id)
                .join("en.meta");
            let metadata = from_compressed::<proto::Metadata>(store, meta_path).await;
            if let Err(e) = metadata {
                eprintln!("Failed to get page metadata in English: {}", e);
                return Err(flow_like_types::anyhow!(
                    "No metadata found for page {} in any language",
                    page_id
                ));
            }
            return Ok(Metadata::from_proto(metadata?));
        }

        Ok(Metadata::from_proto(metadata?))
    }

    pub async fn save(&self) -> flow_like_types::Result<()> {
        if let Some(app_state) = &self.app_state {
            let store = FlowLikeState::project_meta_store(app_state)
                .await?
                .as_generic();

            let board_refs = {
                let mut refs = Vec::with_capacity(self.boards.len());

                for board_id in &self.boards {
                    if let Ok(board) = app_state.get_board(board_id, None) {
                        refs.push(board.clone());
                    }
                }
                refs
            };

            for board in board_refs {
                board.snapshot().save(Some(store.clone())).await?;
            }
        }

        let store = self
            .app_state
            .clone()
            .ok_or(flow_like_types::anyhow!("App state not found"))?;
        let store = FlowLikeState::project_meta_store(&store)
            .await?
            .as_generic();

        let manifest_path = Path::from("apps")
            .join(self.id.clone())
            .join("manifest.app");

        let mut proto_app = self.to_proto();
        let mut seen = std::collections::HashSet::with_capacity(self.boards.len());
        proto_app.boards.retain(|b| seen.insert(b.clone()));
        compress_to_file(store, manifest_path, &proto_app).await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        bit::Metadata,
        flow::{board::Board, node::Node, variable::VariableType},
        state::FlowLikeConfig,
        utils::http::HTTPClient,
    };
    use flow_like_storage::{Path, files::store::FlowLikeStore, object_store};
    use flow_like_types::{FromProto, ToProto};
    use flow_like_types::{Message, tokio};
    use std::sync::Arc;

    async fn flow_state() -> Arc<crate::state::FlowLikeState> {
        let mut config: FlowLikeConfig = FlowLikeConfig::new();
        config.register_app_meta_store(FlowLikeStore::Other(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        )));
        let http_client = HTTPClient::new_without_refetch();
        let flow_like_state = crate::state::FlowLikeState::new(config, http_client);
        Arc::new(flow_like_state)
    }

    #[tokio::test]
    async fn opening_a_board_preserves_a_cell_registered_during_load() {
        use crate::flow::board::BoardCell;
        use object_store::throttle::{ThrottleConfig, ThrottledStore};
        use std::time::Duration;

        let store = Arc::new(ThrottledStore::new(
            object_store::memory::InMemory::new(),
            ThrottleConfig::default(),
        ));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(FlowLikeStore::Other(store.clone())),
            HTTPClient::new_without_refetch(),
        ));
        let app = super::App::new(
            Some("board-open-concurrency".to_string()),
            Metadata::default(),
            Vec::new(),
            state.clone(),
        )
        .await
        .unwrap();
        let mut saved = Board::new(
            Some("board-1".to_string()),
            Path::from("apps").join(app.id.clone()),
            state.clone(),
        );
        saved.name = "Saved content".to_string();
        store.config_mut(|config| config.wait_get_per_call = Duration::from_millis(25));

        for version in [None, Some((1, 2, 3))] {
            saved.version = version.unwrap_or_default();
            crate::utils::compression::compress_to_file(
                store.clone(),
                Board::proto_path(&saved.board_dir, &saved.id, version),
                &saved.to_proto(),
            )
            .await
            .unwrap();

            let mut opening = std::pin::pin!(app.open_board(saved.id.clone(), Some(true), version));
            assert!(futures::poll!(opening.as_mut()).is_pending());

            let mut edited = saved.clone();
            edited.name = format!("Unsaved content for {version:?}");
            let registered = Arc::new(BoardCell::new(edited));
            state
                .register_board(&saved.id, registered.clone(), version)
                .unwrap();

            let opened = opening.await.unwrap();
            assert!(Arc::ptr_eq(&opened, &registered));
            assert_eq!(
                opened.snapshot().name,
                format!("Unsaved content for {version:?}")
            );
            assert!(Arc::ptr_eq(
                &state.get_board(&saved.id, version).unwrap(),
                &registered
            ));
            let reopened = app
                .open_board(saved.id.clone(), Some(true), version)
                .await
                .unwrap();
            assert!(Arc::ptr_eq(&reopened, &registered));
        }

        assert!(!Arc::ptr_eq(
            &state.get_board(&saved.id, None).unwrap(),
            &state.get_board(&saved.id, Some((1, 2, 3))).unwrap()
        ));
    }

    #[tokio::test]
    async fn serialize_app() {
        let app = crate::app::App {
            id: "id".to_string(),
            app_type: None,
            authors: vec!["author1".to_string(), "author2".to_string()],
            boards: vec!["board1".to_string(), "board2".to_string()],
            bits: vec!["bit1".to_string(), "bit2".to_string()],
            events: vec!["release1".to_string(), "release2".to_string()],
            templates: vec!["template1".to_string(), "template2".to_string()],
            updated_at: std::time::SystemTime::now(),
            created_at: std::time::SystemTime::now(),
            status: crate::app::AppStatus::Active,
            visibility: crate::app::AppVisibility::Public,
            changelog: Some("Changelog text".to_string()),
            primary_category: Some(crate::app::AppCategory::Productivity),
            secondary_category: Some(crate::app::AppCategory::Education),
            app_state: Some(flow_state().await),
            version: Some("1.0.0".to_string()),
            avg_rating: Some(4.5),
            execution_mode: crate::app::AppExecutionMode::Any,
            download_count: 1000,
            interactions_count: 500,
            price: Some(9),
            rating_count: 200,
            rating_sum: 800,
            relevance_score: Some(0.9),
            frontend: None,
            widget_ids: vec![],
            page_ids: vec![],
            packages: std::collections::HashMap::new(),
            allow_forking: false,
            forked_from: Some("source".to_string()),
            forked_at: None,
            fork_id_seeds: Some(vec!["seed_a".to_string(), "seed_b".to_string()]),
            bot_id: Some("bot_workspace".to_string()),
            refuse_bots: true,
        };

        let mut buf = Vec::new();
        app.to_proto().encode(&mut buf).unwrap();
        let deser = super::App::from_proto(flow_like_types::proto::App::decode(&buf[..]).unwrap());

        assert_eq!(app.id, deser.id);
        assert_eq!(app.bot_id, deser.bot_id);
        assert!(deser.refuse_bots);
        assert_eq!(app.forked_from, deser.forked_from);
        assert_eq!(app.fork_id_seeds, deser.fork_id_seeds);
    }

    /// Absent and empty seeds mean different things — "mapping unknown"
    /// versus "ids copied unchanged" — so both must survive a save.
    #[test]
    fn fork_id_seeds_keep_absent_apart_from_empty() {
        for seeds in [None, Some(vec![])] {
            let proto = flow_like_types::proto::App {
                fork_id_seeds: seeds
                    .clone()
                    .map(|seeds| flow_like_types::proto::ForkIdSeeds { seeds }),
                ..Default::default()
            };
            let mut buf = Vec::new();
            proto.encode(&mut buf).unwrap();
            let deser =
                super::App::from_proto(flow_like_types::proto::App::decode(&buf[..]).unwrap());
            assert_eq!(deser.fork_id_seeds, seeds);
        }
    }

    /// The `frontend` slot shipped for a long time without ever surviving a
    /// save: `to_proto` omitted it and `from_proto` hardcoded `None`, so the
    /// app-wide stylesheet would vanish on every write with no error anywhere.
    /// Nothing but this test catches that regression.
    #[tokio::test]
    async fn save_round_trips_the_app_wide_stylesheet() {
        let store = FlowLikeStore::Other(Arc::new(object_store::memory::InMemory::new()));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            HTTPClient::new_without_refetch(),
        ));
        let mut app = super::App::new(
            Some("stylesheet-round-trip".to_string()),
            Metadata::default(),
            Vec::new(),
            state.clone(),
        )
        .await
        .expect("test app should be created");

        app.frontend = Some(super::FrontendConfiguration {
            landing_page: Some("/home".to_string()),
            custom_css: Some(".card { border-radius: 1rem; }".to_string()),
            legal_notice_url: Some("https://example.com/imprint".to_string()),
            privacy_policy_url: Some("https://example.com/privacy".to_string()),
        });
        app.save().await.expect("app should save");

        let loaded = super::App::load("stylesheet-round-trip".to_string(), state)
            .await
            .expect("app should load");
        let frontend = loaded.frontend.expect("frontend should survive the save");

        assert_eq!(
            frontend.custom_css.as_deref(),
            Some(".card { border-radius: 1rem; }")
        );
        assert_eq!(frontend.landing_page.as_deref(), Some("/home"));
        assert_eq!(
            frontend.legal_notice_url.as_deref(),
            Some("https://example.com/imprint")
        );
        assert_eq!(
            frontend.privacy_policy_url.as_deref(),
            Some("https://example.com/privacy")
        );
    }

    #[tokio::test]
    async fn create_widget_version_writes_a_readable_snapshot() {
        use crate::a2ui::widget::{VersionType, Widget};

        let store = FlowLikeStore::Other(Arc::new(object_store::memory::InMemory::new()));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            HTTPClient::new_without_refetch(),
        ));
        let mut app = super::App::new(
            Some("widget-version-test-app".to_string()),
            Metadata::default(),
            Vec::new(),
            state.clone(),
        )
        .await
        .expect("test app should be created");

        let mut widget = Widget::new("widget-1", "Widget One", "root");
        widget.version = Some((0, 0, 1));
        app.save_widget(&widget).await.expect("widget should save");

        let first = app
            .create_widget_version("widget-1", VersionType::Patch)
            .await
            .expect("first version should publish");
        let second = app
            .create_widget_version("widget-1", VersionType::Minor)
            .await
            .expect("second version should publish");

        assert_eq!(first, (0, 0, 2));
        assert_eq!(second, (0, 1, 0));

        let versions = app
            .get_widget_versions("widget-1")
            .await
            .expect("versions should list");
        assert_eq!(
            versions,
            vec![(0, 1, 0), (0, 0, 2)],
            "published snapshots must be listed newest first"
        );

        let snapshot = app
            .open_widget("widget-1".to_string(), Some(first))
            .await
            .expect("a published snapshot must be readable back");
        assert_eq!(snapshot.version, Some(first));

        let working = app
            .open_widget("widget-1".to_string(), None)
            .await
            .expect("the working copy must still exist");
        assert_eq!(
            working.version,
            Some(second),
            "publishing must advance the working copy"
        );
    }

    #[tokio::test]
    async fn publishing_an_old_widget_draft_preserves_existing_snapshots() {
        use crate::a2ui::widget::{VersionType, Widget};

        let store = FlowLikeStore::Other(Arc::new(object_store::memory::InMemory::new()));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            HTTPClient::new_without_refetch(),
        ));
        let mut app = super::App::new(
            Some("widget-restored-draft".to_string()),
            Metadata::default(),
            Vec::new(),
            state,
        )
        .await
        .unwrap();

        app.save_widget(&Widget::new("widget-1", "First content", "root"))
            .await
            .unwrap();
        let first = app
            .create_widget_version("widget-1", VersionType::Patch)
            .await
            .unwrap();
        let old_draft = app
            .open_widget("widget-1".into(), Some(first))
            .await
            .unwrap();
        let mut draft = old_draft.clone();
        draft.name = "Second content".into();
        app.save_widget(&draft).await.unwrap();
        let second = app
            .create_widget_version("widget-1", VersionType::Patch)
            .await
            .unwrap();

        app.save_widget(&old_draft).await.unwrap();
        let third = app
            .create_widget_version("widget-1", VersionType::Patch)
            .await
            .unwrap();

        assert_eq!(third, (0, 0, 4));
        assert_eq!(
            app.open_widget("widget-1".into(), Some(second))
                .await
                .unwrap()
                .name,
            "Second content"
        );
        assert_eq!(
            app.open_widget("widget-1".into(), Some(third))
                .await
                .unwrap()
                .name,
            "First content"
        );
    }

    #[tokio::test]
    async fn caching_a_widget_snapshot_preserves_the_working_copy() {
        use crate::a2ui::widget::Widget;

        let store = FlowLikeStore::Other(Arc::new(object_store::memory::InMemory::new()));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            HTTPClient::new_without_refetch(),
        ));
        let mut app = super::App::new(
            Some("widget-snapshot-cache".to_string()),
            Metadata::default(),
            Vec::new(),
            state,
        )
        .await
        .unwrap();
        let mut current = Widget::new("widget-1", "Current content", "root");
        current.version = Some((2, 0, 0));
        app.save_widget(&current).await.unwrap();
        let mut snapshot = current.clone();
        snapshot.version = Some((1, 0, 0));
        snapshot.name = "Pinned content".into();
        app.cache_widget_version(&snapshot).await.unwrap();

        let cached = app
            .open_widget("widget-1".into(), Some((1, 0, 0)))
            .await
            .unwrap();
        assert_eq!(cached.name, "Pinned content");
        assert_eq!(cached.updated_at, snapshot.updated_at);
        let working = app.open_widget("widget-1".into(), None).await.unwrap();
        assert_eq!(working.name, "Current content");
        assert_eq!(working.version, Some((2, 0, 0)));

        snapshot.version = None;
        assert!(app.cache_widget_version(&snapshot).await.is_err());
    }

    #[tokio::test]
    async fn widget_reads_overlap_and_keep_manifest_order_when_an_entry_is_missing() {
        use crate::a2ui::widget::Widget;
        use object_store::throttle::{ThrottleConfig, ThrottledStore};
        use std::time::Duration;

        let store = Arc::new(ThrottledStore::new(
            object_store::memory::InMemory::new(),
            ThrottleConfig::default(),
        ));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(FlowLikeStore::Other(store.clone())),
            HTTPClient::new_without_refetch(),
        ));
        let mut app = super::App::new(
            Some("widget-read-concurrency".to_string()),
            Metadata::default(),
            Vec::new(),
            state,
        )
        .await
        .unwrap();
        for index in (0..12).rev() {
            let id = format!("widget-{index}");
            app.save_widget(&Widget::new(&id, &id, "root"))
                .await
                .unwrap();
        }
        let expected_ids = app.widget_ids.clone();
        app.widget_ids.insert(5, "missing-widget".to_string());
        store.config_mut(|config| config.wait_get_per_call = Duration::from_secs(1));

        // Thirteen serialized reads take thirteen seconds; bounded overlap
        // needs two storage round trips, with room for a busy test host.
        fn require_send<T: Send>(value: T) -> T {
            value
        }
        let widgets = tokio::time::timeout(Duration::from_secs(5), require_send(app.get_widgets()))
            .await
            .expect("widget inventory reads must overlap")
            .unwrap();

        assert_eq!(
            widgets
                .into_iter()
                .map(|widget| widget.id)
                .collect::<Vec<_>>(),
            expected_ids
        );
    }

    #[tokio::test]
    async fn caching_widgets_replaces_the_complete_runtime_inventory() {
        use crate::a2ui::widget::Widget;

        let store = FlowLikeStore::Other(Arc::new(object_store::memory::InMemory::new()));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            HTTPClient::new_without_refetch(),
        ));
        let mut app = super::App::new(
            Some("widget-inventory-cache".to_string()),
            Metadata::default(),
            Vec::new(),
            state.clone(),
        )
        .await
        .unwrap();
        app.save_widget(&Widget::new("deleted", "Old widget", "root"))
            .await
            .unwrap();
        app.save_widget(&Widget::new("updated", "Stale content", "root"))
            .await
            .unwrap();

        let widgets = vec![
            Widget::new("updated", "Current content", "root"),
            Widget::new("added-1", "Added one", "root"),
            Widget::new("added-2", "Added two", "root"),
        ];
        app.cache_widgets(&widgets).await.unwrap();

        let mut reloaded = super::App::load(app.id.clone(), state.clone())
            .await
            .unwrap();
        assert_eq!(reloaded.widget_ids, vec!["updated", "added-1", "added-2"]);
        let cached = reloaded.get_widgets().await.unwrap();
        assert_eq!(cached.len(), widgets.len());
        for (cached, remote) in cached.iter().zip(&widgets) {
            assert_eq!(cached.id, remote.id);
            assert_eq!(cached.name, remote.name);
            assert_eq!(cached.updated_at, remote.updated_at);
        }

        reloaded.cache_widgets(&[]).await.unwrap();
        let empty = super::App::load(app.id, state).await.unwrap();
        assert!(empty.widget_ids.is_empty());
        assert!(empty.get_widgets().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn create_board_from_template_keeps_schema_refs_resolvable() {
        let store = FlowLikeStore::Other(Arc::new(object_store::memory::InMemory::new()));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            HTTPClient::new_without_refetch(),
        ));
        let mut app = super::App::new(
            Some("template-ref-test-app".to_string()),
            Metadata::default(),
            Vec::new(),
            state.clone(),
        )
        .await
        .expect("test app should be created");

        let schema = r#"{"type":"object","properties":{"value":{"type":"string"}}}"#;
        let schema_ref = "template-schema-ref";
        let mut template = Board::new(
            Some("source-template".to_string()),
            Path::from("apps/source"),
            state.clone(),
        );
        template
            .refs
            .insert(schema_ref.to_string(), schema.to_string());
        let mut node = Node::new("template_test_node", "Template Test", "", "Tests");
        node.add_output_pin("value", "Value", "", VariableType::Struct)
            .schema = Some(schema_ref.to_string());
        template.nodes.insert(node.id.clone(), node);

        let created = app
            .create_board(Some("instantiated-board".to_string()), Some(template))
            .await
            .expect("template should instantiate");
        let board = Board::load(
            Path::from("apps").join(app.id.clone()),
            &created.board_id,
            state,
            None,
        )
        .await
        .expect("instantiated board should load");
        let pin = board
            .nodes
            .values()
            .next()
            .and_then(|node| node.get_pin_by_name("value"))
            .expect("template pin should exist");
        let stored_ref = pin
            .schema
            .as_deref()
            .expect("template pin should stay typed");

        assert_eq!(
            board.refs.get(stored_ref).map(String::as_str),
            Some(schema),
            "the instantiated pin must point directly to its copied schema"
        );
    }

    async fn page_test_app(id: &str) -> (super::App, Arc<crate::state::FlowLikeState>) {
        let store = FlowLikeStore::Other(Arc::new(object_store::memory::InMemory::new()));
        let state = Arc::new(crate::state::FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            HTTPClient::new_without_refetch(),
        ));
        let app = super::App::new(
            Some(id.to_string()),
            Metadata::default(),
            Vec::new(),
            state.clone(),
        )
        .await
        .expect("test app should be created");
        (app, state)
    }

    /// The offline-to-online migration re-creates each board from its own payload and uploads that
    /// board's pages afterwards, so the ids have to survive the round trip for the uploads to land
    /// on the right board.
    #[tokio::test]
    async fn create_board_from_own_payload_keeps_page_ids() {
        let (mut app, state) = page_test_app("own-payload-page-test-app").await;
        let mut payload =
            Board::new_detached(Some("instantiated-board".to_string()), Path::from("unused"));
        payload.page_ids = vec!["page-one".to_string(), "page-two".to_string()];

        let created = app
            .create_board(Some("instantiated-board".to_string()), Some(payload))
            .await
            .expect("board payload should instantiate");
        let board = Board::load(
            Path::from("apps").join(app.id.clone()),
            &created.board_id,
            state,
            None,
        )
        .await
        .expect("instantiated board should load");

        assert!(created.pages.is_empty());
        assert_eq!(board.page_ids, vec!["page-one", "page-two"]);
    }

    /// The offline-to-online upload once the server re-keys it: the board keeps the ids the remap
    /// minted, so an event naming one of its nodes still validates and lands on the minted id.
    #[tokio::test]
    async fn create_board_with_ids_keeps_remapped_ids_for_events() {
        use crate::app::remap::{ForkIdMap, derive_id, remap_board, remap_event};
        use crate::flow::event::Event;

        let (mut app, _state) = page_test_app("upload-remap-test-app").await;
        let mut device =
            Board::new_detached(Some("device-board".to_string()), Path::from("unused"));
        let node = Node::new("events_simple", "Simple Event", "", "Events");
        let device_node = node.id.clone();
        device.nodes.insert(device_node.clone(), node);

        let mut maps = ForkIdMap {
            source_app_id: "device-app".to_string(),
            app_id: app.id.clone(),
            seed: "upload-job".to_string(),
            ..Default::default()
        };
        maps.nodes
            .insert(device_node.clone(), maps.mint(&device_node));
        let remapped = remap_board(device.to_proto(), &mut maps).unwrap();
        let board_id = app
            .create_board_with_ids(Board::from_proto(remapped.clone()))
            .await
            .unwrap();
        assert_eq!(board_id, derive_id("upload-job", "device-board"));
        assert!(
            app.create_board_with_ids(Board::from_proto(remapped))
                .await
                .is_err(),
            "an existing board is never replaced"
        );

        let mut event = flow_like_types::proto::Event {
            id: "device-event".to_string(),
            board_id: "device-board".to_string(),
            node_id: device_node.clone(),
            active: true,
            event_type: "simple".to_string(),
            ..Default::default()
        };
        remap_event(&mut event, &maps);
        let saved = app
            .upsert_event(Event::from_proto(event), None, Some(true))
            .await
            .unwrap();
        assert_eq!(saved.id, derive_id("upload-job", "device-event"));
        assert_eq!(saved.node_id, derive_id("upload-job", &device_node));
        let stored = app
            .open_board(board_id, Some(false), None)
            .await
            .unwrap()
            .snapshot();
        assert!(stored.nodes.contains_key(&saved.node_id));
    }

    /// `Page.id` is a global primary key, so page ids that belong to a different board must never
    /// be adopted — they have no payload and no row behind them, and claiming them collides with
    /// the board that owns them.
    #[tokio::test]
    async fn create_board_from_template_drops_foreign_page_ids() {
        let (mut app, state) = page_test_app("detached-template-page-test-app").await;
        let mut template =
            Board::new_detached(Some("detached-template".to_string()), Path::from("unused"));
        template.page_ids = vec!["page-one".to_string(), "page-two".to_string()];

        let created = app
            .create_board(Some("instantiated-board".to_string()), Some(template))
            .await
            .expect("detached template should instantiate");
        let board = Board::load(
            Path::from("apps").join(app.id.clone()),
            &created.board_id,
            state,
            None,
        )
        .await
        .expect("instantiated board should load");

        assert!(created.pages.is_empty());
        assert!(board.page_ids.is_empty());
    }
}
