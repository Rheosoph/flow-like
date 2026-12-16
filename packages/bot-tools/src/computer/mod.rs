//! `computer_*`: the bot sees the screen and uses the mouse and keyboard (capability
//! `computer_use`). The host implements [`ComputerBackend`] on the nodes' desktop input; the
//! spec makes every call ask the owner unless a standing grant (`computer:session`) covers it.

mod backend;
#[cfg(test)]
mod element_tests;
mod elements;
mod target;
#[cfg(test)]
mod tests;
mod ui;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flow_like_types::Bytes;
use flow_like_types::bot_message::WorkspaceHandle;
use flow_like_types::tokio;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::browser::surface::{describe_window, note_frontmost};
use crate::env::ToolEnv;
use crate::error::{ToolError, ToolResult, code};
use crate::files::{handle_for, sha256_hex, workspace_of};
use crate::frame_gate::{Picture, PictureWish, Rect, forget, gate_picture, push_part};
use crate::layout::SCREENSHOTS_DIR;
use crate::outcome::{ToolImage, ToolOutput};
use crate::secret_text::{Scrubber, fill_secrets};
use crate::spec::{Approval, ToolSpec, schema_of};

pub use backend::{
    ComputerAction, ComputerBackend, DisplaySummary, ElementOp, PointerButton, ReadText, Screen,
    ScrollDirection, TextMethod, TextSource, UiBounds, UiNode, WindowBounds, WindowOp,
    WindowSummary, not_supported,
};

pub const COMPUTER_SCREENSHOT: &str = "computer_screenshot";
pub const COMPUTER_ACT: &str = "computer_act";
pub const COMPUTER_WAIT: &str = "computer_wait";
pub const COMPUTER_WINDOWS: &str = "computer_windows";
pub const COMPUTER_WINDOW: &str = "computer_window";
pub const COMPUTER_LAUNCH: &str = "computer_launch";
pub const COMPUTER_READ_TEXT: &str = "computer_read_text";

const MAX_WAIT_MS: u64 = 10_000;
const MAX_TICKS: u32 = 30;
const DEFAULT_TICKS: u32 = 5;
const MAX_TYPED_CHARS: usize = 4_000;
const MAX_PASTED_CHARS: usize = 100_000;
const DEFAULT_READ_CHARS: usize = 20_000;
const MAX_READ_CHARS: usize = 100_000;
const MAX_LAUNCH_ARGS: usize = 32;
const MAX_LAUNCH_CHARS: usize = 2_000;
/// How often `computer_wait` looks at the focused window; a slow accessibility read is repeated
/// no sooner than twice its own duration.
const WAIT_POLL: Duration = Duration::from_millis(250);
/// After a change `computer_wait` gives the window this long to finish drawing.
const WAIT_SETTLE: Duration = Duration::from_millis(300);
const UI_KEY: &str = "computer:ui";
const UI_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComputerScreenshotArgs {
    /// A window id or part of a title from computer_windows: the picture shows only that window
    /// and computer_act coordinates are pixels of it. Omit for the whole screen.
    #[serde(default)]
    pub window: Option<String>,
    /// A display index from the 'displays' list of an earlier screenshot. Omit for the primary
    /// display. Ignored when 'window' is set.
    #[serde(default)]
    pub display: Option<u32>,
    /// Also save the picture in your workspace and return it as 'file', so you can attach it to
    /// your reply with file_attach. Default false.
    #[serde(default)]
    pub keep: bool,
    /// Set when your last screenshot of this screen is still visible to you: no picture comes
    /// back if nothing changed since it. Leave it out for a whole picture. Ignored with 'keep'.
    #[serde(default)]
    pub since_last: bool,
    /// With `since_last`: only the part that changed, with a margin. The result's `crop` gives
    /// where it sits: computer_act coordinates stay pixels of the whole screen, so add its x
    /// and y to what you see in the part.
    #[serde(default)]
    pub crop: bool,
    /// Set by the host, never by the model: see [`show_in_room_args`].
    #[serde(default)]
    #[schemars(skip)]
    pub show_in_room: Option<RoomShow>,
}

/// The argument of a `computer_screenshot` call that takes no picture: it asks the owner to show
/// a kept screenshot to the people of a room, and a standing grant never covers it.
pub const SHOW_IN_ROOM: &str = "show_in_room";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomShow {
    pub file: WorkspaceHandle,
    #[serde(default)]
    pub room: Option<String>,
}

/// Whether `path` is a picture `keep` saved.
pub fn is_kept_screenshot(path: &str) -> bool {
    path.strip_prefix(SCREENSHOTS_DIR)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// The arguments that ask the owner to show the kept screenshot `file` in the room `room`.
pub fn show_in_room_args(file: &WorkspaceHandle, room: Option<&str>) -> Value {
    let mut args = serde_json::Map::new();
    args.insert(
        SHOW_IN_ROOM.to_string(),
        json!(RoomShow {
            file: file.clone(),
            room: room.map(str::to_string),
        }),
    );
    Value::Object(args)
}

/// What a call asks to show in a room, when it is such a call.
pub fn room_show(tool: &str, args: &Value) -> Option<RoomShow> {
    if tool != COMPUTER_SCREENSHOT {
        return None;
    }
    serde_json::from_value(args.get(SHOW_IN_ROOM)?.clone()).ok()
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComputerWindowsArgs {
    /// Also list windows on other Spaces or hidden. Default false.
    #[serde(default)]
    pub include_offscreen: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComputerWindowArgs {
    pub action: WindowOp,
    /// A window id or part of a title from computer_windows.
    pub window: String,
    /// move: the window's new left edge in screen pixels.
    #[serde(default)]
    pub x: Option<i32>,
    /// move: the window's new top edge in screen pixels.
    #[serde(default)]
    pub y: Option<i32>,
    /// resize: the new width in pixels.
    #[serde(default)]
    pub width: Option<i32>,
    /// resize: the new height in pixels.
    #[serde(default)]
    pub height: Option<i32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComputerLaunchArgs {
    /// The program to start: a name on the PATH or a full path. Never a shell command line.
    pub program: String,
    /// Arguments, one per entry, passed as they are.
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComputerActionKind {
    Click,
    DoubleClick,
    /// Selects a whole line or paragraph of text.
    TripleClick,
    Type,
    /// Inserts 'text' at once through the clipboard: use it for long text.
    Paste,
    /// Selects everything in the focused field, after clicking at 'x'/'y' when given.
    SelectAll,
    /// Presses at 'x'/'y', moves to 'to_x'/'to_y' and releases: selects a range of text or moves
    /// something.
    Drag,
    Key,
    Scroll,
    Move,
}

impl ComputerActionKind {
    fn key(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::DoubleClick => "double_click",
            Self::TripleClick => "triple_click",
            Self::Type => "type",
            Self::Paste => "paste",
            Self::SelectAll => "select_all",
            Self::Drag => "drag",
            Self::Key => "key",
            Self::Scroll => "scroll",
            Self::Move => "move",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComputerActArgs {
    pub action: ComputerActionKind,
    /// An element number from your latest computer_read_text with source ui, instead of 'x' and
    /// 'y' (click, double_click, triple_click, type, paste, select_all). Preferred: it presses
    /// the control through accessibility where the app allows, without moving the owner's
    /// pointer. Refused as stale_target when the element changed since you read it.
    #[serde(default)]
    pub element: Option<u32>,
    /// With 'element': the number of the read it came from (the result of computer_read_text
    /// names it); the latest read when left out.
    #[serde(default)]
    pub table: Option<u32>,
    /// Set only when a refused call (confirmation_required) tells you to: the exact value it
    /// gave. Irreversible actions (sending, deleting, paying, entering credentials) run only
    /// after the owner approves that exact action.
    #[serde(default)]
    pub confirm: Option<String>,
    /// Set with 'confirm': the exact description the refused call gave.
    #[serde(default, alias = "confirmWhat")]
    pub confirm_what: Option<String>,
    /// Horizontal pixel of the latest screenshot (click, double_click, triple_click, move,
    /// scroll, the start of a drag; optional for select_all).
    #[serde(default)]
    pub x: Option<f64>,
    /// Vertical pixel of the latest screenshot.
    #[serde(default)]
    pub y: Option<f64>,
    /// Drag: where to release, a horizontal pixel of the latest screenshot.
    #[serde(default)]
    pub to_x: Option<f64>,
    /// Drag: where to release, a vertical pixel of the latest screenshot.
    #[serde(default)]
    pub to_y: Option<f64>,
    /// `type` and `paste`: the text, `{{secret:NAME}}` for a stored secret (its value is filled
    /// in and never shown). `key`: a chord such as Enter, Control+c or Meta+Shift+4. `scroll`:
    /// up, down, left or right.
    #[serde(default)]
    pub text: Option<String>,
    /// `paste`: replace the focused field's whole text instead of inserting at the caret.
    #[serde(default)]
    pub replace_all: bool,
    /// Mouse button for click (default left).
    #[serde(default)]
    pub button: Option<PointerButton>,
    /// Scroll ticks (default 5, at most 30).
    #[serde(default)]
    pub amount: Option<u32>,
}

/// What `computer_read_text` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReadSource {
    #[default]
    Field,
    Selection,
    Ui,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComputerReadTextArgs {
    /// field (default): the focused text field's whole text. selection: only the selected text.
    /// ui: the controls and text of a window from its accessibility tree (role, name, value,
    /// states), without a picture.
    #[serde(default)]
    pub source: ReadSource,
    /// ui: a window id or part of a title from computer_windows; the focused window when left out.
    #[serde(default)]
    pub window: Option<String>,
    /// ui: only what changed since your last ui read of the same window: new (+), changed (~)
    /// and removed (-) elements. The whole window when there is no earlier read or too much changed.
    #[serde(default)]
    pub changes: bool,
    /// Click here first to focus the field: a horizontal pixel of the latest screenshot.
    #[serde(default)]
    pub x: Option<f64>,
    /// Click here first to focus the field: a vertical pixel of the latest screenshot.
    #[serde(default)]
    pub y: Option<f64>,
    /// Most characters to return (default 20000, at most 100000); longer text is cut.
    #[serde(default)]
    pub max_chars: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComputerWaitArgs {
    /// The longest wait in milliseconds, at most 10000.
    pub ms: u64,
    /// Return as soon as an element whose name or value contains this text shows in the focused
    /// window, such as a button's label or a status message.
    #[serde(default)]
    pub until: Option<String>,
    /// Return early once the focused window or its controls change (default true). false waits
    /// the whole time unless 'until' shows.
    #[serde(default)]
    pub on_change: Option<bool>,
}

pub fn specs() -> Vec<ToolSpec> {
    let computer = |name, description, approval, mutating, input_schema| ToolSpec {
        name,
        description,
        capability: Some("computer_use"),
        module: "computer",
        approval,
        approval_args: &[],
        mutating,
        input_schema,
    };
    vec![
        computer(
            COMPUTER_SCREENSHOT,
            "Look at the computer's screen (the primary display, or another with 'display'; the result lists the displays), or one window of it with 'window'. Coordinates for computer_act are pixels of this picture. Set 'keep' when the person should see the picture too: it is saved in your workspace and returned as 'file', which you attach with file_attach. In a group chat your owner approves each screenshot you show there. Fails naming the missing permission (screen_recording) when macOS has not granted it.",
            Approval::Ask,
            false,
            schema_of::<ComputerScreenshotArgs>(),
        ),
        computer(
            COMPUTER_ACT,
            "Click, double- or triple-click, drag, move the pointer, type, paste, select all, press a key or scroll on the computer, then see the result. Prefer an element number from computer_read_text with source ui ('element') over screenshot pixels: it presses the control through accessibility without moving the owner's pointer, and is refused as stale_target if the control changed since you read it. Pixels ('x', 'y') are those of the latest screenshot. Paste long text instead of typing it. The owner approves unless they gave you the session, but never an irreversible action (sending, deleting, buying, paying, entering credentials): that is refused with confirmation_required, and you repeat the call with the confirm values it names so the owner approves that exact action.",
            Approval::Ask,
            true,
            schema_of::<ComputerActArgs>(),
        ),
        computer(
            COMPUTER_WAIT,
            "Wait for the screen to change, then take a screenshot. Returns as soon as the focused window or its controls change, or with 'until' as soon as an element with that text shows; 'ms' is the longest wait.",
            Approval::None,
            false,
            schema_of::<ComputerWaitArgs>(),
        ),
        computer(
            COMPUTER_WINDOWS,
            "List the windows open on the computer: id, title, application, position, size and whether each is focused, minimized or onscreen. Windows on other Spaces and helper windows are left out unless 'include_offscreen' is true. Fails naming the missing permission (accessibility) when macOS has not granted it.",
            Approval::None,
            false,
            schema_of::<ComputerWindowsArgs>(),
        ),
        computer(
            COMPUTER_WINDOW,
            "Focus, close, minimize, maximize, move or resize one window; focusing a window on another Space switches to it. The owner approves unless they gave you the session.",
            Approval::Ask,
            true,
            schema_of::<ComputerWindowArgs>(),
        ),
        computer(
            COMPUTER_LAUNCH,
            "Start a program on the computer's display. The owner approves each program.",
            Approval::Ask,
            true,
            schema_of::<ComputerLaunchArgs>(),
        ),
        computer(
            COMPUTER_READ_TEXT,
            "Read the text of the focused text field, or the selected text, as text instead of from a screenshot: exact, and complete even where the field scrolls. Give 'x'/'y' to click into the field first. Reads through the app's accessibility where it can, else copies the text and restores the clipboard; copying a whole field selects its text. source: ui reads a window's controls and text instead (no click, no picture); elements you can act on are numbered, and computer_act takes the number as 'element'. With changes: true only what changed since your last ui read, which is far shorter than a new screenshot, and the numbers of that read stay valid. The owner approves unless they gave you the session.",
            Approval::Ask,
            false,
            schema_of::<ComputerReadTextArgs>(),
        ),
    ]
}

fn backend_of(env: &dyn ToolEnv) -> ToolResult<std::sync::Arc<dyn ComputerBackend>> {
    env.computer().ok_or_else(|| {
        ToolError::new(
            code::NOT_YET,
            "This host cannot operate a computer: it runs on the desktop and on device bots, in an interactive session",
        )
    })
}

fn screen_output(screen: Screen, label: &str, mut result: serde_json::Value) -> ToolOutput {
    if let (Some(observation), Some(fields)) = (&screen.observation, result.as_object_mut()) {
        fields.insert("observation".into(), json!(observation));
    }
    if let (Some(note), Some(fields)) = (&screen.note, result.as_object_mut()) {
        fields.insert("note".into(), json!(note));
    }
    let mut output = ToolOutput::new(result);
    let mut annotated = ToolOutput::new(json!({}));
    if crate::interaction_image::append(&mut annotated, &screen.png, screen.observation.as_ref()) {
        output.result["feedback_legend"] = json!(crate::interaction_image::LEGEND);
    }
    output.images.push(ToolImage {
        label: label.to_string(),
        mime: "image/png".into(),
        data: Bytes::from(screen.png),
    });
    output.images.extend(annotated.images);
    output
}

fn size_json(screen: &Screen) -> serde_json::Value {
    json!({ "width": screen.width, "height": screen.height })
}

const SCREEN_SURFACE: &str = "computer";

fn pushed_part(output: &mut ToolOutput, label: &str, screen: &Screen, rect: Rect) -> bool {
    if let Some(observation) = &screen.observation {
        output.result["observation"] = json!(observation);
    }
    push_part(output, label, &screen.png, rect)
}

pub async fn computer_screenshot(
    env: &dyn ToolEnv,
    args: ComputerScreenshotArgs,
) -> ToolResult<ToolOutput> {
    if let Some(show) = args.show_in_room {
        return shown_in_room(env, &show);
    }
    let backend = backend_of(env)?;
    let window = args
        .window
        .as_deref()
        .map(str::trim)
        .filter(|window| !window.is_empty());
    let (screen, label) = match window {
        Some(window) => (
            backend.screenshot_window(window).await,
            "Screenshot of the window",
        ),
        None => (
            backend.screenshot_display(args.display).await,
            "Screenshot of the computer",
        ),
    };
    let screen = screen.map_err(ToolError::from)?;
    note_frontmost(env, backend.as_ref()).await;
    let size = size_json(&screen);
    let mut result = json!({ "screen": size });
    if window.is_none() {
        let displays = backend.displays().await.unwrap_or_default();
        if displays.len() > 1 {
            result["displays"] = json!(displays);
            result["display"] = json!(args.display);
        }
    }
    let kept = if args.keep {
        Some(keep_screenshot(env, &screen.png).await)
    } else {
        None
    };
    let tag = match window {
        Some(window) => format!("window:{window}"),
        None => format!("display:{}", args.display.unwrap_or(0)),
    };
    let wish = PictureWish {
        since_last: args.since_last && !args.keep,
        crop: args.crop,
    };
    let mut output = match gate_picture(env, SCREEN_SURFACE, &tag, &screen.png, wish) {
        Picture::Skip(message) => {
            result["unchanged"] = json!(true);
            result["message"] = json!(message);
            return Ok(ToolOutput::new(result));
        }
        Picture::Part(rect) => {
            let mut output = ToolOutput::new(result);
            match pushed_part(&mut output, label, &screen, rect) {
                true => output,
                false => screen_output(screen, label, output.result),
            }
        }
        Picture::Whole => screen_output(screen, label, result),
    };
    match kept {
        Some(Ok(handle)) => {
            output.result["file"] = json!(handle);
            output = output.saved(handle);
        }
        Some(Err(error)) => output = output.warn(format!("The picture was not kept: {error}")),
        None => {}
    }
    Ok(output)
}

async fn keep_screenshot(env: &dyn ToolEnv, png: &[u8]) -> ToolResult<WorkspaceHandle> {
    let workspace = workspace_of(env, "keep screenshots")?;
    let max = env.limits().max_write_bytes;
    if png.len() as u64 > max {
        return Err(ToolError::new(
            code::TOO_LARGE,
            format!("{} bytes exceed the {max} byte write limit", png.len()),
        ));
    }
    let path = format!(
        "{SCREENSHOTS_DIR}/{}-{}.png",
        chrono::Utc::now().format("%Y-%m-%d_%H-%M-%S"),
        &sha256_hex(png)[..8]
    );
    env.write_workspace(&path, Bytes::copy_from_slice(png), "image/png")
        .await?;
    Ok(handle_for(&workspace, &path, png, "image/png"))
}

/// Takes no picture: the owner's approval of this call is what lets core show `show.file`.
fn shown_in_room(env: &dyn ToolEnv, show: &RoomShow) -> ToolResult<ToolOutput> {
    let workspace = workspace_of(env, "show screenshots")?;
    if show.file.app_id != workspace || !is_kept_screenshot(&show.file.path) {
        return Err(ToolError::refused(
            "Only a screenshot you kept with computer_screenshot 'keep' can be shown in a room",
        ));
    }
    Ok(ToolOutput::new(json!({ "shown": show.file.path })))
}

pub async fn computer_windows(
    env: &dyn ToolEnv,
    args: ComputerWindowsArgs,
) -> ToolResult<ToolOutput> {
    let windows = backend_of(env)?
        .windows_listed(args.include_offscreen)
        .await
        .map_err(ToolError::from)?;
    Ok(ToolOutput::new(
        json!({ "count": windows.len(), "windows": windows }),
    ))
}

fn window_query(window: &str) -> ToolResult<&str> {
    let window = window.trim();
    if window.is_empty() {
        return Err(ToolError::invalid(
            "'window' is a window id or part of a title from computer_windows",
        ));
    }
    Ok(window)
}

fn window_bounds(args: &ComputerWindowArgs) -> ToolResult<WindowBounds> {
    let bounds = WindowBounds {
        x: args.x,
        y: args.y,
        width: args.width,
        height: args.height,
    };
    match args.action {
        WindowOp::Move if bounds.x.is_none() && bounds.y.is_none() => Err(ToolError::invalid(
            "Moving a window needs 'x' and/or 'y', screen pixels",
        )),
        WindowOp::Resize if bounds.width.is_none() && bounds.height.is_none() => Err(
            ToolError::invalid("Resizing a window needs 'width' and/or 'height', pixels"),
        ),
        WindowOp::Resize
            if bounds.width.is_some_and(|w| w <= 0) || bounds.height.is_some_and(|h| h <= 0) =>
        {
            Err(ToolError::invalid(
                "A window's width and height are positive",
            ))
        }
        _ => Ok(bounds),
    }
}

pub async fn computer_window(
    env: &dyn ToolEnv,
    args: ComputerWindowArgs,
) -> ToolResult<ToolOutput> {
    let backend = backend_of(env)?;
    let window = window_query(&args.window)?;
    let bounds = window_bounds(&args)?;
    let done = backend
        .window(window, args.action, bounds)
        .await
        .map_err(ToolError::from)?;
    Ok(with_frontmost(
        env,
        backend.as_ref(),
        ToolOutput::new(json!({ "did": done })),
    )
    .await)
}

/// Adds the frontmost window to `output` when the call changed it.
async fn with_frontmost(
    env: &dyn ToolEnv,
    backend: &dyn ComputerBackend,
    mut output: ToolOutput,
) -> ToolOutput {
    if let Some(frontmost) = note_frontmost(env, backend).await {
        output.result["frontmost"] = json!(frontmost);
    }
    output
}

/// The program's file name, lowercased: what a standing launch grant names.
pub fn launch_scope(program: &str) -> Option<String> {
    let name = program
        .trim()
        .rsplit(['/', '\\'])
        .next()?
        .trim()
        .to_ascii_lowercase();
    (!name.is_empty()).then_some(name)
}

fn launch_request(args: &ComputerLaunchArgs) -> ToolResult<()> {
    let too_long = |text: &String| text.chars().count() > MAX_LAUNCH_CHARS || text.contains('\0');
    if launch_scope(&args.program).is_none() {
        return Err(ToolError::invalid(
            "'program' names the program to start, such as firefox",
        ));
    }
    if args.args.len() > MAX_LAUNCH_ARGS {
        return Err(ToolError::invalid(format!(
            "Pass at most {MAX_LAUNCH_ARGS} arguments"
        )));
    }
    if too_long(&args.program) || args.args.iter().any(too_long) {
        return Err(ToolError::invalid(format!(
            "The program and each argument are at most {MAX_LAUNCH_CHARS} characters without NUL bytes"
        )));
    }
    Ok(())
}

pub async fn computer_launch(
    env: &dyn ToolEnv,
    args: ComputerLaunchArgs,
) -> ToolResult<ToolOutput> {
    let backend = backend_of(env)?;
    launch_request(&args)?;
    let done = backend
        .launch(args.program.trim(), &args.args)
        .await
        .map_err(ToolError::from)?;
    Ok(with_frontmost(
        env,
        backend.as_ref(),
        ToolOutput::new(json!({ "did": done })),
    )
    .await)
}

fn pixel(x: Option<f64>, y: Option<f64>) -> Option<(f64, f64)> {
    match (x, y) {
        (Some(x), Some(y)) if x.is_finite() && y.is_finite() && x >= 0.0 && y >= 0.0 => {
            Some((x, y))
        }
        _ => None,
    }
}

fn point(args: &ComputerActArgs) -> ToolResult<(f64, f64)> {
    pixel(args.x, args.y).ok_or_else(|| {
        ToolError::invalid("This action needs 'x' and 'y', pixels of the latest screenshot")
    })
}

/// A point given only partly, or not as pixels, is a mistake; none at all is fine.
fn optional_point(x: Option<f64>, y: Option<f64>) -> ToolResult<Option<(f64, f64)>> {
    if x.is_none() && y.is_none() {
        return Ok(None);
    }
    pixel(x, y).map(Some).ok_or_else(|| {
        ToolError::invalid("Give both 'x' and 'y', pixels of the latest screenshot, or neither")
    })
}

fn scroll_direction(text: Option<&str>) -> ToolResult<ScrollDirection> {
    match text.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("up") => Ok(ScrollDirection::Up),
        Some("down") => Ok(ScrollDirection::Down),
        Some("left") => Ok(ScrollDirection::Left),
        Some("right") => Ok(ScrollDirection::Right),
        _ => Err(ToolError::invalid(
            "Scroll 'text' is up, down, left or right",
        )),
    }
}

async fn build_action(
    env: &dyn ToolEnv,
    args: &ComputerActArgs,
    scrubber: &mut Scrubber,
    used: &mut BTreeSet<String>,
) -> ToolResult<ComputerAction> {
    let button = args.button.unwrap_or(PointerButton::Left);
    Ok(match args.action {
        ComputerActionKind::Click
        | ComputerActionKind::DoubleClick
        | ComputerActionKind::TripleClick => {
            let (x, y) = point(args)?;
            ComputerAction::Click {
                x,
                y,
                button,
                count: match args.action {
                    ComputerActionKind::DoubleClick => 2,
                    ComputerActionKind::TripleClick => 3,
                    _ => 1,
                },
            }
        }
        ComputerActionKind::Paste => {
            let text = args
                .text
                .clone()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| ToolError::invalid("Pasting needs 'text'"))?;
            let text = fill_secrets(env, &text, scrubber, used).await?;
            if text.chars().count() > MAX_PASTED_CHARS {
                return Err(ToolError::invalid(format!(
                    "Paste at most {MAX_PASTED_CHARS} characters per call"
                )));
            }
            ComputerAction::Paste {
                text,
                replace_all: args.replace_all,
            }
        }
        ComputerActionKind::SelectAll => ComputerAction::SelectAll {
            at: optional_point(args.x, args.y)?,
        },
        ComputerActionKind::Drag => ComputerAction::Drag {
            from: point(args)?,
            to: pixel(args.to_x, args.to_y).ok_or_else(|| {
                ToolError::invalid(
                    "A drag needs 'to_x' and 'to_y', where to release, pixels of the latest screenshot",
                )
            })?,
            button,
        },
        ComputerActionKind::Move => {
            let (x, y) = point(args)?;
            ComputerAction::Move { x, y }
        }
        ComputerActionKind::Type => {
            let text = args
                .text
                .clone()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| ToolError::invalid("Typing needs 'text'"))?;
            let text = fill_secrets(env, &text, scrubber, used).await?;
            if text.chars().count() > MAX_TYPED_CHARS {
                return Err(ToolError::invalid(format!(
                    "Type at most {MAX_TYPED_CHARS} characters per call"
                )));
            }
            ComputerAction::Type { text }
        }
        ComputerActionKind::Key => ComputerAction::Key {
            chord: args
                .text
                .clone()
                .filter(|chord| !chord.trim().is_empty())
                .ok_or_else(|| ToolError::invalid("A key press needs 'text', such as Enter"))?,
        },
        ComputerActionKind::Scroll => {
            let (x, y) = point(args)?;
            ComputerAction::Scroll {
                x,
                y,
                direction: scroll_direction(args.text.as_deref())?,
                ticks: args.amount.unwrap_or(DEFAULT_TICKS).clamp(1, MAX_TICKS),
            }
        }
    })
}

pub async fn computer_act(env: &dyn ToolEnv, args: ComputerActArgs) -> ToolResult<ToolOutput> {
    let backend = backend_of(env)?;
    let mut scrubber = Scrubber::default();
    let mut used = BTreeSet::new();
    let result = async {
        let (plan, table) = target::plan(env, &args, &mut scrubber, &mut used).await?;
        let act = target::risk_act(&args, &plan);
        let inspection = target::inspect(backend.as_ref(), &plan, table.as_ref(), act).await?;
        target::check_risk(&args, act, &inspection, !used.is_empty())?;
        let done = target::run(backend.as_ref(), &plan).await?;
        let (screen, reaction) = target::watched(
            backend.as_ref(),
            inspection.baseline,
            Instant::now(),
            backend.screenshot(),
        )
        .await;
        let screen = screen.map_err(ToolError::from)?;
        forget(env, SCREEN_SURFACE);
        let size = size_json(&screen);
        let mut result = json!({ "did": done, "screen": size });
        if inspection.baseline.is_some() {
            let reaction_ms = reaction.map(|elapsed| elapsed.as_millis() as u64);
            result["app_response_ms"] = json!(reaction_ms);
            tracing::debug!(
                ?reaction_ms,
                action = args.action.key(),
                "App response to computer_act"
            );
        }
        let output = screen_output(screen, "The computer after the action", result);
        Ok(with_frontmost(env, backend.as_ref(), output).await)
    }
    .await;
    match result {
        Ok(mut output) => {
            scrubber.scrub_value(&mut output.result);
            Ok(output)
        }
        Err(error) => Err(scrubber.scrub_error(error)),
    }
}

/// Cuts `text` to `max` characters on a character boundary; true when it cut.
fn cut(text: &str, max: usize) -> (String, bool) {
    match text.char_indices().nth(max) {
        Some((end, _)) => (text[..end].to_string(), true),
        None => (text.to_string(), false),
    }
}

impl ReadSource {
    fn text(self) -> Option<TextSource> {
        match self {
            Self::Field => Some(TextSource::Field),
            Self::Selection => Some(TextSource::Selection),
            Self::Ui => None,
        }
    }
}

fn cut_note(max: usize, chars: usize) -> String {
    format!(
        "Only the first {max} of {chars} characters; raise 'max_chars' (at most {MAX_READ_CHARS}) for more"
    )
}

pub async fn computer_read_text(
    env: &dyn ToolEnv,
    args: ComputerReadTextArgs,
) -> ToolResult<ToolOutput> {
    let backend = backend_of(env)?;
    let max = args
        .max_chars
        .unwrap_or(DEFAULT_READ_CHARS)
        .clamp(1, MAX_READ_CHARS);
    let Some(source) = args.source.text() else {
        return read_ui(env, backend.as_ref(), &args, max).await;
    };
    if args.window.is_some() || args.changes {
        return Err(ToolError::invalid(
            "'window' and 'changes' belong to source ui; a field or selection is read where the focus is",
        ));
    }
    let at = optional_point(args.x, args.y)?;
    let read = backend
        .read_text(source, at)
        .await
        .map_err(ToolError::from)?;
    let chars = read.text.chars().count();
    let (text, truncated) = cut(&read.text, max);
    let mut result = json!({
        "source": args.source,
        "method": read.method,
        "chars": chars,
        "text": text,
    });
    if truncated {
        result["truncated"] = json!(true);
        result["note"] = json!(cut_note(max, chars));
    }
    if chars == 0 {
        result["note"] = json!(match source {
            TextSource::Selection => "Nothing is selected",
            TextSource::Field => "The focused field is empty, or no text field has focus",
        });
    }
    Ok(ToolOutput::new(result))
}

/// The latest ui reads of a session, one per window, for `changes`.
#[derive(Default)]
struct UiMemory {
    reads: Mutex<std::collections::VecDeque<(String, Vec<ui::UiLine>)>>,
}

const UI_REMEMBERED: usize = 4;

impl UiMemory {
    fn of(env: &dyn ToolEnv) -> Option<Arc<Self>> {
        let sessions = env.sessions()?;
        let memory = sessions
            .get(UI_KEY)
            .and_then(|value| value.downcast::<Self>().ok())
            .unwrap_or_default();
        sessions.put(UI_KEY, memory.clone(), UI_TTL);
        Some(memory)
    }

    /// Keeps `lines` as the latest read of `key`; the read it replaces.
    fn swap(&self, key: String, lines: Vec<ui::UiLine>) -> Option<Vec<ui::UiLine>> {
        let mut reads = self.reads.lock().unwrap_or_else(|e| e.into_inner());
        let before = reads
            .iter()
            .position(|(known, _)| *known == key)
            .and_then(|index| reads.remove(index))
            .map(|(_, lines)| lines);
        reads.push_back((key, lines));
        while reads.len() > UI_REMEMBERED {
            reads.pop_front();
        }
        before
    }
}

fn requested_window(window: Option<&str>) -> Option<&str> {
    window.map(str::trim).filter(|window| !window.is_empty())
}

async fn read_ui(
    env: &dyn ToolEnv,
    backend: &dyn ComputerBackend,
    args: &ComputerReadTextArgs,
    max: usize,
) -> ToolResult<ToolOutput> {
    if args.x.is_some() || args.y.is_some() {
        return Err(ToolError::invalid(
            "source ui reads a window without clicking: leave out 'x' and 'y', name it with 'window'",
        ));
    }
    let window = requested_window(args.window.as_deref());
    let tree = backend
        .ui_tree(window, ui::UI_DEPTH)
        .await
        .map_err(ToolError::from)?;
    let table = target::number_read(env, &tree, args.changes);
    let numbers = table
        .as_ref()
        .map(|(table, renumbered)| elements::numbers_by_path(table, (!renumbered).then_some(&tree)))
        .unwrap_or_default();
    let lines = ui::numbered(&tree, &numbers);
    let key = format!("{}|{}", window.unwrap_or_default(), ui::window_key(&lines));
    let before = UiMemory::of(env).and_then(|memory| memory.swap(key, lines.clone()));
    let mut result = json!({ "source": ReadSource::Ui, "elements": lines.len() });
    if let Some((table, _)) = &table {
        result["table"] = json!(table.id);
        result["numbered"] = json!(table.entries.len());
    }
    if let Some(window) = window {
        result["window"] = json!(window);
    }
    let mut notes = Vec::new();
    if args.changes {
        match before {
            Some(before) => {
                let changes = ui::diff(&before, &lines);
                if changes.is_empty() {
                    result["unchanged"] = json!(true);
                    return Ok(ToolOutput::new(result));
                }
                if ui::changes_chars(&changes) <= ui::UI_DELTA_LIMIT.min(max) {
                    result["changes"] = json!(changes.join("\n"));
                    return Ok(ToolOutput::new(result));
                }
                notes.push("Too much changed to list; this is the whole window".to_string());
            }
            None => notes.push(
                "No earlier ui read of this window to compare with; this is the whole window"
                    .to_string(),
            ),
        }
    }
    let text = ui::render(&lines);
    let chars = text.chars().count();
    let (text, truncated) = cut(&text, max);
    result["chars"] = json!(chars);
    result["text"] = json!(text);
    if truncated {
        result["truncated"] = json!(true);
        notes.push(cut_note(max, chars));
    }
    if lines.is_empty() {
        notes.push("The window shows no controls or text its accessibility exposes".to_string());
    }
    if !notes.is_empty() {
        result["note"] = json!(notes.join(". "));
    }
    Ok(ToolOutput::new(result))
}

fn preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (shown, cut_off) = cut(&flat, 80);
    if cut_off {
        format!("{shown}…")
    } else {
        shown
    }
}

/// What the owner is asked before reading or pasting text; other computer calls keep the
/// generic question.
pub fn ask_message(tool: &str, args: &serde_json::Value) -> Option<String> {
    if let Some(show) = room_show(tool, args) {
        let people = match show.room.as_deref().map(str::trim) {
            Some(room) if !room.is_empty() => format!("the people in “{}”", preview(room)),
            _ => "the people in this group chat".to_string(),
        };
        return Some(format!(
            "The bot wants to show {people} this screenshot of your computer."
        ));
    }
    match tool {
        COMPUTER_READ_TEXT => Some(
            match args.get("source").and_then(serde_json::Value::as_str) {
                Some("selection") => {
                    "The bot wants to read the selected text on your screen.".to_string()
                }
                Some("ui") => {
                    let window =
                        requested_window(args.get("window").and_then(serde_json::Value::as_str))
                            .map_or("the focused window".to_string(), |window| {
                                format!("the window “{}”", preview(window))
                            });
                    format!(
                        "The bot wants to read the controls and text of {window} on your screen."
                    )
                }
                _ => "The bot wants to read the text of the focused field on your screen."
                    .to_string(),
            },
        ),
        COMPUTER_ACT if args.get("action").and_then(serde_json::Value::as_str) == Some("paste") => {
            let text = args
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let count = text.chars().count();
            let how = if args.get("replace_all").and_then(serde_json::Value::as_bool) == Some(true)
            {
                "replace the focused field's text with"
            } else {
                "paste"
            };
            Some(format!(
                "The bot wants to {how} {count} characters: “{}”",
                preview(text)
            ))
        }
        _ => None,
    }
}

/// Why `computer_wait` returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Woke {
    Timeout,
    WindowChanged,
    ControlsChanged,
    Appeared,
}

/// What `computer_wait` watches: the focused window, and its controls while they can be read.
struct ScreenWatch<'a> {
    backend: &'a dyn ComputerBackend,
    until: Option<&'a str>,
    on_change: bool,
    window: Option<String>,
    controls: Option<u64>,
    reads_controls: bool,
    next_read: Instant,
}

impl<'a> ScreenWatch<'a> {
    async fn start(
        backend: &'a dyn ComputerBackend,
        until: Option<&'a str>,
        on_change: bool,
    ) -> (Self, Option<Woke>) {
        let mut watch = Self {
            backend,
            until,
            on_change,
            window: None,
            controls: None,
            reads_controls: on_change || until.is_some(),
            next_read: Instant::now(),
        };
        if on_change {
            watch.window = watch.frontmost().await;
        }
        let woke = watch.read_controls().await;
        (watch, woke)
    }

    async fn frontmost(&self) -> Option<String> {
        let window = self.backend.frontmost().await.ok().flatten()?;
        Some(describe_window(&window))
    }

    /// Reads the focused window's controls when due; a slow read waits twice its duration
    /// before the next. A window whose controls cannot be read is not read again.
    async fn read_controls(&mut self) -> Option<Woke> {
        if !self.reads_controls || Instant::now() < self.next_read {
            return None;
        }
        let started = Instant::now();
        let Ok(tree) = self.backend.ui_tree(None, ui::UI_DEPTH).await else {
            self.reads_controls = false;
            return None;
        };
        self.next_read = Instant::now() + WAIT_POLL.max(started.elapsed() * 2);
        let lines = ui::lines(&tree);
        if self.until.is_some_and(|needle| ui::shows(&lines, needle)) {
            return Some(Woke::Appeared);
        }
        let signature = ui::signature(&lines);
        match self.controls.replace(signature) {
            Some(before) if self.on_change && before != signature => Some(Woke::ControlsChanged),
            _ => None,
        }
    }

    async fn look(&mut self) -> Option<Woke> {
        if self.on_change
            && let Some(now) = self.frontmost().await
        {
            match self.window.replace(now.clone()) {
                Some(before) if before != now => return Some(Woke::WindowChanged),
                _ => {}
            }
        }
        self.read_controls().await
    }
}

fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

async fn watch_screen(
    env: &dyn ToolEnv,
    backend: &dyn ComputerBackend,
    args: &ComputerWaitArgs,
    deadline: Instant,
) -> ToolResult<Woke> {
    let cancelled = || {
        env.is_cancelled()
            .then(|| ToolError::new(code::CANCELLED, "The wait was cancelled"))
    };
    if let Some(error) = cancelled() {
        return Err(error);
    }
    let until = args
        .until
        .as_deref()
        .map(str::trim)
        .filter(|needle| !needle.is_empty());
    let (mut watch, mut woke) =
        ScreenWatch::start(backend, until, args.on_change.unwrap_or(true)).await;
    while woke.is_none() && !remaining(deadline).is_zero() {
        if let Some(error) = cancelled() {
            return Err(error);
        }
        tokio::time::sleep(WAIT_POLL.min(remaining(deadline))).await;
        if remaining(deadline).is_zero() {
            break;
        }
        woke = watch.look().await;
    }
    match woke {
        Some(woke) => {
            tokio::time::sleep(WAIT_SETTLE.min(remaining(deadline))).await;
            Ok(woke)
        }
        None => Ok(Woke::Timeout),
    }
}

pub async fn computer_wait(env: &dyn ToolEnv, args: ComputerWaitArgs) -> ToolResult<ToolOutput> {
    let backend = backend_of(env)?;
    let started = Instant::now();
    let deadline = started + Duration::from_millis(args.ms.min(MAX_WAIT_MS));
    let woke = watch_screen(env, backend.as_ref(), &args, deadline).await?;
    let waited_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let frontmost = note_frontmost(env, backend.as_ref()).await;
    let mut result = match backend.screenshot().await.map_err(ToolError::from) {
        Ok(screen) => {
            forget(env, SCREEN_SURFACE);
            let size = size_json(&screen);
            screen_output(
                screen,
                "The computer after waiting",
                json!({ "waited_ms": waited_ms, "woke": woke, "screen": size }),
            )
        }
        Err(error) if error.code == code::TAKEN_OVER => ToolOutput::new(json!({
            "waited_ms": waited_ms,
            "taken_over": true,
            "message": error.message,
        })),
        Err(error) => return Err(error),
    };
    if let Some(frontmost) = frontmost {
        result.result["frontmost"] = json!(frontmost);
    }
    Ok(result)
}
