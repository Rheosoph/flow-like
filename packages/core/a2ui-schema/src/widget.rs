use std::{collections::HashMap, time::SystemTime};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{DataEntry, SurfaceComponent};

/// Version tuple for widgets and pages (major, minor, patch)
pub type Version = (u32, u32, u32);

/// Widget definition - a reusable UI component that can be instantiated in pages
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Widget {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub root_component_id: String,
    pub components: Vec<SurfaceComponent>,
    pub data_model: Vec<DataEntry>,
    pub customization_options: Vec<CustomizationOption>,
    /// Props exposed from widget components that can be customized when used in a page
    #[serde(default)]
    pub exposed_props: Vec<ExposedProp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    pub tags: Vec<String>,
    /// Semantic versioning
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<Version>,
    #[serde(
        serialize_with = "crate::serde_helpers::serialize_systemtime",
        deserialize_with = "crate::serde_helpers::deserialize_systemtime"
    )]
    pub created_at: SystemTime,
    #[serde(
        serialize_with = "crate::serde_helpers::serialize_systemtime",
        deserialize_with = "crate::serde_helpers::deserialize_systemtime"
    )]
    pub updated_at: SystemTime,
    /// Widget actions that can be triggered by elements and bound to workflows
    #[serde(default)]
    pub actions: Vec<WidgetAction>,
}

impl Widget {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        root_component_id: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: None,
            root_component_id: root_component_id.into(),
            components: Vec::new(),
            data_model: Vec::new(),
            customization_options: Vec::new(),
            exposed_props: Vec::new(),
            catalog_id: None,
            thumbnail: None,
            tags: Vec::new(),
            version: Some((0, 0, 1)),
            created_at: SystemTime::now(),
            updated_at: SystemTime::now(),
            actions: Vec::new(),
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn with_component(mut self, component: SurfaceComponent) -> Self {
        self.components.push(component);
        self
    }

    pub fn with_data(mut self, entry: DataEntry) -> Self {
        self.data_model.push(entry);
        self
    }

    pub fn with_customization(mut self, option: CustomizationOption) -> Self {
        self.customization_options.push(option);
        self
    }

    pub fn with_exposed_prop(mut self, prop: ExposedProp) -> Self {
        self.exposed_props.push(prop);
        self
    }

    pub fn with_action(mut self, action: WidgetAction) -> Self {
        self.actions.push(action);
        self
    }

    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    pub fn bump_version(&mut self, version_type: VersionType) {
        let current = self.version.unwrap_or((0, 0, 0));
        self.version = Some(match version_type {
            VersionType::Major => (current.0 + 1, 0, 0),
            VersionType::Minor => (current.0, current.1 + 1, 0),
            VersionType::Patch => (current.0, current.1, current.2 + 1),
        });
        self.updated_at = SystemTime::now();
    }
}

/// Customization option for a widget
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CustomizationOption {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub customization_type: CustomizationType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Vec<u8>>,
    pub validations: Vec<ValidationRule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl CustomizationOption {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        customization_type: CustomizationType,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            customization_type,
            default_value: None,
            validations: Vec::new(),
            group: None,
        }
    }
}

/// Exposed prop from a widget component that can be customized when used in a page
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExposedProp {
    /// Unique identifier for this exposed prop
    pub id: String,
    /// Display label in the UI
    pub label: String,
    /// Description of what this prop does
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The component ID within the widget that this prop targets
    pub target_component_id: String,
    /// The property path on the component (e.g., "content", "style.className", "data")
    pub property_path: String,
    /// The type of value this prop accepts
    pub prop_type: ExposedPropType,
    /// Default value (serialized)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Vec<u8>>,
    /// Group for organizing props in the UI (e.g., "Content", "Style", "Data")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl ExposedProp {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        target_component_id: impl Into<String>,
        property_path: impl Into<String>,
        prop_type: ExposedPropType,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            target_component_id: target_component_id.into(),
            property_path: property_path.into(),
            prop_type,
            default_value: None,
            group: None,
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn with_group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn with_default<T: Serialize>(mut self, value: T) -> Self {
        self.default_value = serde_json::to_vec(&value).ok();
        self
    }
}

/// Type of exposed property value
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ExposedPropType {
    /// Plain string value
    String,
    /// Numeric value
    Number,
    /// Boolean value
    Boolean,
    /// Color value (hex, rgb, etc.)
    Color,
    /// Image URL
    ImageUrl,
    /// Icon name
    Icon,
    /// Enum with specific choices
    Enum { choices: Vec<String> },
    /// JSON data (for complex values like chart data)
    Json,
    /// Tailwind CSS class string
    TailwindClass,
    /// Style object (for style overrides)
    StyleObject,
    /// BoundValue - can be literal or data binding
    BoundValue,
}

/// Type of customization value
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CustomizationType {
    String,
    Number,
    Boolean,
    Color,
    ImageUrl,
    Icon,
    Enum,
    Json,
}

/// Validation rule for customization
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ValidationRule {
    pub rule_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Widget action definition - an action that can be triggered by elements and bound to workflows
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WidgetAction {
    /// Unique identifier for this action (e.g., "clicked_delete", "clicked_open")
    pub id: String,
    /// Display label for the UI
    pub label: String,
    /// Description of what this action does
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Icon name for the UI (e.g., "trash", "external-link")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Context schema - defines what data is passed with the action
    #[serde(default)]
    pub context_schema: Vec<WidgetActionContextField>,
}

impl WidgetAction {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            icon: None,
            context_schema: Vec::new(),
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn with_icon(mut self, icon: impl Into<String>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn with_context_field(mut self, field: WidgetActionContextField) -> Self {
        self.context_schema.push(field);
        self
    }
}

/// Field definition for widget action context
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WidgetActionContextField {
    /// Field name in context
    pub name: String,
    /// Display label
    pub label: String,
    /// Type of the field value
    pub field_type: ExposedPropType,
    /// Description of the field
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Default data path binding
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_path: Option<String>,
}

impl WidgetActionContextField {
    pub fn new(
        name: impl Into<String>,
        label: impl Into<String>,
        field_type: ExposedPropType,
    ) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            field_type,
            description: None,
            default_path: None,
        }
    }

    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn with_default_path(mut self, path: impl Into<String>) -> Self {
        self.default_path = Some(path.into());
        self
    }
}

/// Payload containing action context fields from a widget action trigger.
/// Keys are field names defined in the action's context_schema.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct ActionContextPayload(pub HashMap<String, Value>);

/// Payload containing current values of event-relevant widget components.
/// Keys are component IDs, values are the components' current state values.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
pub struct InputValuesPayload(pub HashMap<String, Value>);

/// Reference to a widget in another app
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WidgetRef {
    /// The app ID where the widget is defined
    pub app_id: String,
    /// The widget ID
    pub widget_id: String,
    /// Optional version pinning (latest if None)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<Version>,
}

impl WidgetRef {
    pub fn new(app_id: impl Into<String>, widget_id: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            widget_id: widget_id.into(),
            version: None,
        }
    }

    pub fn with_version(mut self, major: u32, minor: u32, patch: u32) -> Self {
        self.version = Some((major, minor, patch));
        self
    }
}

/// Binding configuration for a widget action
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ActionBinding {
    /// Trigger a workflow event (events_simple node ID)
    WorkflowEvent {
        event_id: String,
        #[serde(default, serialize_with = "crate::serde_helpers::serialize_sorted_map")]
        context_mapping: std::collections::HashMap<String, super::BoundValue>,
    },
    /// Navigate to a page
    PageNavigation {
        page_id: String,
        #[serde(default, serialize_with = "crate::serde_helpers::serialize_sorted_map")]
        context_mapping: std::collections::HashMap<String, super::BoundValue>,
    },
    /// Open an external URL
    ExternalUrl {
        url: String,
        #[serde(default)]
        new_tab: bool,
    },
    /// Emit a custom action for handling
    CustomAction {
        action_name: String,
        #[serde(default, serialize_with = "crate::serde_helpers::serialize_sorted_map")]
        context_mapping: std::collections::HashMap<String, super::BoundValue>,
    },
}

/// Page definition - a top-level UI container with routing
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub id: String,
    pub name: String,
    pub route: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Canvas settings for page styling (background, padding, custom CSS)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_settings: Option<CanvasSettings>,
    pub content: Vec<PageContent>,
    pub layout_type: PageLayoutType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attached_element_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<PageMeta>,
    pub components: Vec<SurfaceComponent>,
    /// Semantic versioning
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<Version>,
    #[serde(
        serialize_with = "crate::serde_helpers::serialize_systemtime",
        deserialize_with = "crate::serde_helpers::deserialize_systemtime"
    )]
    pub created_at: SystemTime,
    #[serde(
        serialize_with = "crate::serde_helpers::serialize_systemtime",
        deserialize_with = "crate::serde_helpers::deserialize_systemtime"
    )]
    pub updated_at: SystemTime,
    /// Reference to parent board
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board_id: Option<String>,
    /// Node ID (from events_simple) to execute when page loads
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_load_event_id: Option<String>,
    /// Node ID to execute when page unloads/user navigates away
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_unload_event_id: Option<String>,
    /// Node ID to execute on a timed interval
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_interval_event_id: Option<String>,
    /// Interval time in seconds (must be > 0)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_interval_seconds: Option<u32>,
    /// Widget definitions referenced by widget instances on this page
    /// Key is the instance ID, value is the widget definition
    #[serde(default, serialize_with = "crate::serde_helpers::serialize_sorted_map")]
    pub widget_refs: HashMap<String, Widget>,
    /// Pages with an onLoad event replay their last rendered output while the event refreshes
    /// it. When true, that output is neither replayed nor stored, and the page shows a loading
    /// screen until the onLoad event renders fresh output. The retired opt-in `cache` flag of
    /// older stored pages is ignored on read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_cache: bool,
}

impl Page {
    pub fn new(id: impl Into<String>, name: impl Into<String>, route: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            route: route.into(),
            title: None,
            canvas_settings: None,
            content: Vec::new(),
            layout_type: PageLayoutType::Freeform,
            attached_element_id: None,
            meta: None,
            components: Vec::new(),
            version: Some((0, 0, 1)),
            created_at: SystemTime::now(),
            updated_at: SystemTime::now(),
            board_id: None,
            on_load_event_id: None,
            on_unload_event_id: None,
            on_interval_event_id: None,
            on_interval_seconds: None,
            widget_refs: HashMap::new(),
            no_cache: false,
        }
    }

    pub fn with_board_id(mut self, board_id: impl Into<String>) -> Self {
        self.board_id = Some(board_id.into());
        self
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn with_layout(mut self, layout_type: PageLayoutType) -> Self {
        self.layout_type = layout_type;
        self
    }

    pub fn with_content(mut self, content: PageContent) -> Self {
        self.content.push(content);
        self
    }

    pub fn with_component(mut self, component: SurfaceComponent) -> Self {
        self.components.push(component);
        self
    }

    pub fn bump_version(&mut self, version_type: VersionType) {
        let current = self.version.unwrap_or((0, 0, 0));
        self.version = Some(match version_type {
            VersionType::Major => (current.0 + 1, 0, 0),
            VersionType::Minor => (current.0, current.1 + 1, 0),
            VersionType::Patch => (current.0, current.1, current.2 + 1),
        });
        self.updated_at = SystemTime::now();
    }
}

/// Canvas settings for page styling used by the visual builder
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct CanvasSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<String>,
    /// Custom CSS to inject into the page (scoped to page container).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_css: Option<String>,
}

/// Content that can be placed on a page
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[allow(
    clippy::large_enum_variant,
    reason = "boxing Widget/Component touches match sites in packages/api and apps/standalone"
)]
pub enum PageContent {
    Widget(WidgetInstance),
    Component(SurfaceComponent),
    ComponentRef(String),
}

/// An instance of a widget placed on a page
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WidgetInstance {
    pub widget_id: String,
    pub instance_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<super::Position>,
    #[serde(serialize_with = "crate::serde_helpers::serialize_sorted_map")]
    pub customization_values: std::collections::HashMap<String, Vec<u8>>,
    /// Values for exposed props (key is the exposed prop id)
    #[serde(default, serialize_with = "crate::serde_helpers::serialize_sorted_map")]
    pub exposed_prop_values: std::collections::HashMap<String, Vec<u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style_override: Option<super::Style>,
    /// Action bindings - map action_id to binding configuration
    #[serde(default, serialize_with = "crate::serde_helpers::serialize_sorted_map")]
    pub action_bindings: std::collections::HashMap<String, ActionBinding>,
    /// Widget reference for cross-app widgets (optional - if not same app)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widget_ref: Option<WidgetRef>,
}

impl WidgetInstance {
    pub fn new(widget_id: impl Into<String>, instance_id: impl Into<String>) -> Self {
        Self {
            widget_id: widget_id.into(),
            instance_id: instance_id.into(),
            position: None,
            customization_values: std::collections::HashMap::new(),
            exposed_prop_values: std::collections::HashMap::new(),
            style_override: None,
            action_bindings: std::collections::HashMap::new(),
            widget_ref: None,
        }
    }

    pub fn with_widget_ref(mut self, widget_ref: WidgetRef) -> Self {
        self.widget_ref = Some(widget_ref);
        self
    }

    pub fn with_action_binding(
        mut self,
        action_id: impl Into<String>,
        binding: ActionBinding,
    ) -> Self {
        self.action_bindings.insert(action_id.into(), binding);
        self
    }

    pub fn with_exposed_prop_value<T: Serialize>(
        mut self,
        prop_id: impl Into<String>,
        value: T,
    ) -> Self {
        if let Ok(bytes) = serde_json::to_vec(&value) {
            self.exposed_prop_values.insert(prop_id.into(), bytes);
        }
        self
    }
}

/// Page layout type
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PageLayoutType {
    #[default]
    Freeform,
    Stack,
    Grid,
    Sidebar,
    HolyGrail,
}

/// Page meta information (SEO, etc.)
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PageMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub og_image: Option<String>,
    pub keywords: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_color: Option<String>,
}

/// Version bump type
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub enum VersionType {
    Major,
    Minor,
    Patch,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn test_widget_creation() {
        let widget = Widget::new("test-id", "Test Widget", "root-1");

        assert_eq!(widget.id, "test-id");
        assert_eq!(widget.name, "Test Widget");
        assert_eq!(widget.root_component_id, "root-1");
        assert!(widget.description.is_none());
        assert!(widget.components.is_empty());
        assert_eq!(widget.version, Some((0, 0, 1)));
    }

    #[test]
    fn test_widget_builder_pattern() {
        let widget = Widget::new("w1", "My Widget", "root")
            .with_description("A test widget")
            .with_tag("test")
            .with_tag("demo");

        assert_eq!(widget.description, Some("A test widget".to_string()));
        assert_eq!(widget.tags, vec!["test", "demo"]);
    }

    #[test]
    fn test_widget_version_bump() {
        let mut widget = Widget::new("v1", "Versioned", "root");
        assert_eq!(widget.version, Some((0, 0, 1)));

        widget.bump_version(VersionType::Patch);
        assert_eq!(widget.version, Some((0, 0, 2)));

        widget.bump_version(VersionType::Minor);
        assert_eq!(widget.version, Some((0, 1, 0)));

        widget.bump_version(VersionType::Major);
        assert_eq!(widget.version, Some((1, 0, 0)));
    }

    #[test]
    fn test_page_creation() {
        let page = Page::new("page-1", "Home", "/");

        assert_eq!(page.id, "page-1");
        assert_eq!(page.name, "Home");
        assert_eq!(page.route, "/");
        assert!(page.title.is_none());
        assert_eq!(page.version, Some((0, 0, 1)));
    }

    #[test]
    fn page_json_omits_absent_optionals_and_default_no_cache() {
        let page = Page::new("page-1", "Home", "/");
        let encoded = serde_json::to_value(&page).expect("serialize page");
        let object = encoded.as_object().expect("page object");

        assert_eq!(object.get("id"), Some(&serde_json::json!("page-1")));
        assert!(object.get("title").is_none());
        assert!(object.get("canvasSettings").is_none());
        assert!(object.get("noCache").is_none());
        assert!(object.get("cache").is_none());

        let decoded: Page = serde_json::from_value(encoded).expect("deserialize page");
        assert_eq!(decoded.id, page.id);
        assert!(decoded.title.is_none());
        assert!(!decoded.no_cache);
    }

    #[test]
    fn page_no_cache_round_trips_as_camel_case() {
        let mut page = Page::new("page-1", "Home", "/");
        page.no_cache = true;
        let encoded = serde_json::to_value(&page).expect("serialize page");

        assert_eq!(encoded.get("noCache"), Some(&serde_json::json!(true)));
        assert!(encoded.get("no_cache").is_none());
        let decoded: Page = serde_json::from_value(encoded).expect("deserialize page");
        assert!(decoded.no_cache);
    }

    #[test]
    fn stored_pages_with_the_retired_cache_flag_still_deserialize() {
        let mut stored = serde_json::to_value(Page::new("page-1", "Home", "/")).unwrap();
        stored["cache"] = serde_json::json!(true);

        let decoded: Page = serde_json::from_value(stored).expect("legacy page");
        assert_eq!(decoded.id, "page-1");
        assert!(!decoded.no_cache);
        let reencoded = serde_json::to_value(&decoded).expect("serialize page");
        assert!(reencoded.get("cache").is_none());
    }

    #[test]
    fn test_page_builder_pattern() {
        let page = Page::new("p1", "Dashboard", "/dashboard")
            .with_title("My Dashboard")
            .with_layout(PageLayoutType::Sidebar);

        assert_eq!(page.title, Some("My Dashboard".to_string()));
        assert!(matches!(page.layout_type, PageLayoutType::Sidebar));
    }

    #[test]
    fn test_page_version_bump() {
        let mut page = Page::new("p1", "Test", "/test");
        assert_eq!(page.version, Some((0, 0, 1)));

        page.bump_version(VersionType::Minor);
        assert_eq!(page.version, Some((0, 1, 0)));
    }

    #[test]
    fn test_customization_option() {
        let opt = CustomizationOption::new("color", "Primary Color", CustomizationType::Color);

        assert_eq!(opt.id, "color");
        assert_eq!(opt.label, "Primary Color");
        assert!(matches!(opt.customization_type, CustomizationType::Color));
    }

    #[test]
    fn test_widget_instance() {
        let instance = WidgetInstance::new("widget-1", "instance-1");

        assert_eq!(instance.widget_id, "widget-1");
        assert_eq!(instance.instance_id, "instance-1");
        assert!(instance.customization_values.is_empty());
    }

    #[test]
    fn test_page_layout_type_default() {
        let layout: PageLayoutType = Default::default();
        assert!(matches!(layout, PageLayoutType::Freeform));
    }

    #[test]
    fn test_page_layout_type_uses_camel_case_wire_values() {
        let cases = [
            (PageLayoutType::Freeform, "freeform"),
            (PageLayoutType::Stack, "stack"),
            (PageLayoutType::Grid, "grid"),
            (PageLayoutType::Sidebar, "sidebar"),
            (PageLayoutType::HolyGrail, "holyGrail"),
        ];

        for (layout, expected) in cases {
            assert_eq!(
                serde_json::to_value(layout).expect("layout should serialize"),
                Value::String(expected.to_string()),
            );
        }
    }

    #[test]
    fn page_json_bytes_survive_map_rebuilds() {
        let context_mapping = |index: usize| {
            (0..8)
                .map(|key| {
                    (
                        format!("field-{key}"),
                        crate::BoundValue::path(format!("/data/{index}/{key}")),
                    )
                })
                .collect()
        };
        let binding = |index: usize| match index % 3 {
            0 => ActionBinding::WorkflowEvent {
                event_id: format!("event-{index}"),
                context_mapping: context_mapping(index),
            },
            1 => ActionBinding::PageNavigation {
                page_id: format!("page-{index}"),
                context_mapping: context_mapping(index),
            },
            _ => ActionBinding::CustomAction {
                action_name: format!("custom-{index}"),
                context_mapping: context_mapping(index),
            },
        };

        let mut instance = WidgetInstance::new("widget-0", "instance-0");
        let mut page = Page::new("page-1", "Home", "/");
        for index in 0..8 {
            instance
                .customization_values
                .insert(format!("custom-{index}"), vec![index as u8]);
            instance
                .exposed_prop_values
                .insert(format!("prop-{index}"), vec![index as u8]);
            instance
                .action_bindings
                .insert(format!("action-{index}"), binding(index));
            page.widget_refs.insert(
                format!("instance-{index}"),
                Widget::new(format!("widget-{index}"), "Widget", "root"),
            );
        }
        page = page.with_content(PageContent::Widget(instance));

        let expected = serde_json::to_vec(&page).expect("serialize page");
        for _ in 0..20 {
            page = serde_json::from_value(serde_json::to_value(&page).expect("encode page"))
                .expect("decode page");
            assert_eq!(
                serde_json::to_vec(&page).expect("serialize page"),
                expected,
                "rebuilding a Page's maps must not change its JSON bytes"
            );
        }
    }

    #[test]
    fn test_page_content_variants() {
        let widget_content = PageContent::Widget(WidgetInstance::new("w1", "i1"));
        let ref_content = PageContent::ComponentRef("comp-1".to_string());

        assert!(matches!(widget_content, PageContent::Widget(_)));
        assert!(matches!(ref_content, PageContent::ComponentRef(_)));
    }
}
