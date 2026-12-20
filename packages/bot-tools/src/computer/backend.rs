use async_trait::async_trait;
use flow_like_types::Result;
use flow_like_types::interaction_observation::InteractionObservation;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{ToolError, code};

/// A picture of the screen. Coordinates in `computer_act` are pixels of the latest one.
#[derive(Debug, Clone)]
pub struct Screen {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// What the host wants the model to know with this picture (the owner used the computer).
    pub note: Option<String>,
    pub observation: Option<InteractionObservation>,
}

impl Screen {
    pub fn new(png: Vec<u8>, width: u32, height: u32) -> Self {
        Self {
            png,
            width,
            height,
            note: None,
            observation: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSummary {
    pub id: String,
    pub title: String,
    pub app: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub focused: bool,
    pub minimized: bool,
    /// False for a window on another Space or hidden; computer_window focus then switches to it.
    #[serde(default = "on_screen_default")]
    pub onscreen: bool,
}

fn on_screen_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplaySummary {
    pub index: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WindowOp {
    Focus,
    Close,
    Minimize,
    Maximize,
    Move,
    Resize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

pub fn not_supported(what: &str) -> flow_like_types::Error {
    flow_like_types::Error::new(ToolError::new(
        code::NOT_SUPPORTED,
        format!("This computer cannot {what}"),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

/// Which text `read_text` returns: the whole focused field, or what is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TextSource {
    #[default]
    Field,
    Selection,
}

/// How the text was read: straight from the app's accessibility tree, or by copying it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextMethod {
    Accessibility,
    Clipboard,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadText {
    pub text: String,
    pub method: TextMethod,
}

/// One element of a window's accessibility tree. `role` and `states` use one vocabulary on
/// every platform (button, text_field, menu_item, …; focused, selected, checked, …).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiNode {
    pub role: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<UiNode>,
    /// The platform's opaque handle to the element, to act on it later; empty where the platform
    /// gives none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Where the element is, in desktop points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<UiBounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The accessibility actions it accepts: invoke, focus, select, set_value, expand, collapse.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<String>,
    /// A field that hides what is typed into it (a password).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secure: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl UiBounds {
    pub fn centre(&self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }

    pub fn contains(&self, point: (i32, i32)) -> bool {
        point.0 >= self.x
            && point.0 < self.x + self.width
            && point.1 >= self.y
            && point.1 < self.y + self.height
    }

    pub fn area(&self) -> i64 {
        i64::from(self.width.max(0)) * i64::from(self.height.max(0))
    }

    /// Whether `other` is the same frame within `tolerance` points on every edge.
    pub fn near(&self, other: &Self, tolerance: i32) -> bool {
        (self.x - other.x).abs() <= tolerance
            && (self.y - other.y).abs() <= tolerance
            && (self.width - other.width).abs() <= tolerance
            && (self.height - other.height).abs() <= tolerance
    }
}

/// What `act_element` does to an element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementOp {
    /// Presses it: the accessibility action where the element has one and the button is the
    /// left one, once; else a click at its centre.
    Press {
        button: PointerButton,
        count: u32,
    },
    Focus,
    SetValue {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ComputerAction {
    Click {
        x: f64,
        y: f64,
        button: PointerButton,
        count: u32,
    },
    Move {
        x: f64,
        y: f64,
    },
    Type {
        text: String,
    },
    Key {
        chord: String,
    },
    Scroll {
        x: f64,
        y: f64,
        direction: ScrollDirection,
        ticks: u32,
    },
    /// Inserts `text` through the clipboard, which is restored afterwards; `replace_all` replaces
    /// the focused field's whole text instead of inserting at the caret.
    Paste {
        text: String,
        replace_all: bool,
    },
    /// Selects everything in the focused field or document, after a click at `at` when given.
    SelectAll {
        at: Option<(f64, f64)>,
    },
    Drag {
        from: (f64, f64),
        to: (f64, f64),
        button: PointerButton,
    },
}

/// The screen, mouse and keyboard of the machine the bot runs on.
#[async_trait]
pub trait ComputerBackend: Send + Sync {
    async fn screenshot(&self) -> Result<Screen>;

    /// Performs the action against the latest screenshot and says what it did.
    async fn act(&self, action: &ComputerAction) -> Result<String>;

    /// A picture of one window (an id or part of a title from `windows`); coordinates of
    /// `act` are pixels of it until the next screenshot.
    async fn screenshot_window(&self, _window: &str) -> Result<Screen> {
        Err(not_supported("capture a single window"))
    }

    async fn windows(&self) -> Result<Vec<WindowSummary>> {
        Err(not_supported("list its windows"))
    }

    /// `windows`, without windows on other Spaces unless `include_offscreen`.
    async fn windows_listed(&self, _include_offscreen: bool) -> Result<Vec<WindowSummary>> {
        self.windows().await
    }

    /// The whole screen, or display `display` of `displays`; `None` is the primary display.
    /// `act` coordinates are pixels of it until the next screenshot.
    async fn screenshot_display(&self, display: Option<u32>) -> Result<Screen> {
        match display {
            None => self.screenshot().await,
            Some(_) => Err(not_supported("capture a specific display")),
        }
    }

    async fn displays(&self) -> Result<Vec<DisplaySummary>> {
        Ok(Vec::new())
    }

    async fn window(&self, _window: &str, _op: WindowOp, _bounds: WindowBounds) -> Result<String> {
        Err(not_supported("manage windows"))
    }

    /// Starts a program on the computer's display; `args` are passed as they are, never through a shell.
    async fn launch(&self, _program: &str, _args: &[String]) -> Result<String> {
        Err(not_supported("start programs"))
    }

    /// The text of the focused field or of the selection, after a click at `at` when given.
    async fn read_text(&self, _source: TextSource, _at: Option<(f64, f64)>) -> Result<ReadText> {
        Err(not_supported("read text from the screen"))
    }

    /// The focused window, read without input and without waiting for the desk; `None` when
    /// no window has focus or the computer cannot tell.
    async fn frontmost(&self) -> Result<Option<WindowSummary>> {
        Ok(self
            .windows()
            .await?
            .into_iter()
            .find(|window| window.focused))
    }

    /// The accessibility tree of `window` (an id or part of a title from `windows`), or of the
    /// focused window, at most `depth` levels deep. Reads without input.
    async fn ui_tree(&self, _window: Option<&str>, _depth: usize) -> Result<UiNode> {
        Err(not_supported("read the controls of a window"))
    }

    /// Acts on an element of an earlier `ui_tree` through the platform's accessibility where it
    /// can, which leaves the owner's pointer alone, and otherwise by clicking its centre.
    async fn act_element(&self, _element: &UiNode, _op: &ElementOp) -> Result<String> {
        Err(not_supported(
            "act on a control by its accessibility handle",
        ))
    }

    /// Where a pixel of the latest screenshot lies in desktop points; `None` when the computer
    /// cannot tell.
    async fn desktop_point(&self, _x: f64, _y: f64) -> Result<Option<(i32, i32)>> {
        Ok(None)
    }
}
