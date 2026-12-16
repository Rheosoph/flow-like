//! The playground in this process: the nodes' browser and desktop input behind the bot tools'
//! backends.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dashmap::DashMap;
use flow_like_bot_tools::browser::{
    BrowserBackend, BrowserMode, BrowserScreen, BrowserStep, Challenge, Download, OpenOptions,
    PageState, ScrollTo, SnapshotRequest, SnapshotView, SurfaceEvent, SurfaceKind,
    no_owner_browser,
};
use flow_like_bot_tools::computer::{
    ComputerAction, ComputerBackend, DisplaySummary, ElementOp, PointerButton, ReadText, Screen,
    ScrollDirection, TextMethod, TextSource, UiBounds, UiNode, WindowBounds, WindowOp,
    WindowSummary,
};
use flow_like_bot_tools::error::{ToolError, code};
use flow_like_catalog_automation::bot_driver::{
    BotBrowser, BotBrowserOptions, BotChallenge, BotComputer, BotInput, BotPointerButton, BotProxy,
    BotScroll, BotScrollDirection, BotStep, BotSurfaceEvent, BotSurfaceKind, BotTextMethod,
    BotWindowOp, MissingPermission,
};
use flow_like_catalog_automation::computer::accessibility::AccessibilityNode;
use flow_like_catalog_automation::computer::window::WindowInfo;
use flow_like_types::interaction_observation::InteractionObservation;
use flow_like_types::{Bytes, Result, anyhow};

use crate::frames::{FrameKind, Shot};
use crate::input::InputEvent;
use crate::playground::Playground;

/// `<data_dir>/bots/<bot id with every character outside [A-Za-z0-9-] replaced by _>`.
pub fn bot_dir(data_dir: &Path, bot_id: &str) -> PathBuf {
    let safe: String = bot_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    data_dir.join("bots").join(safe)
}

/// Where the bot's own Chrome shows up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    /// Nowhere: Chrome runs headless.
    Hidden,
    /// As a window on the bot's virtual display, which the computer view shows whole.
    VirtualDisplay,
    /// As a window on the owner's screen (the desktop app), where the owner's own browser is
    /// at hand too.
    OwnerScreen,
}

pub struct LocalPlayground {
    root: PathBuf,
    surface: Surface,
    browsers: DashMap<String, Arc<LocalBrowser>>,
    computer: Arc<LocalComputer>,
    computer_used: AtomicBool,
}

impl LocalPlayground {
    pub fn new(data_dir: &Path, bot_id: &str, surface: Surface) -> Arc<Self> {
        Arc::new(Self {
            root: bot_dir(data_dir, bot_id),
            surface,
            browsers: DashMap::new(),
            computer: Arc::new(LocalComputer::default()),
            computer_used: AtomicBool::new(false),
        })
    }

    fn running_browsers(&self) -> Vec<Arc<LocalBrowser>> {
        let mut browsers: Vec<_> = self
            .browsers
            .iter()
            .map(|entry| entry.value().clone())
            .collect();
        browsers.sort_by_key(|browser| std::cmp::Reverse(browser.last_activity()));
        browsers
    }

    async fn browser_shot(&self) -> Option<Shot> {
        for browser in self.running_browsers() {
            let Some(running) = browser.running().await else {
                continue;
            };
            let Ok((png, observation)) = running.live_view().await else {
                continue;
            };
            let caption = running
                .location()
                .await
                .map(|(url, _)| url)
                .unwrap_or_default();
            return Some(Shot {
                png,
                kind: FrameKind::Browser,
                caption,
                observation: Some(observation),
            });
        }
        None
    }

    async fn screen_shot(&self) -> Option<Shot> {
        let screen = self.computer.inner.view().await.ok()?;
        Some(Shot {
            png: screen.png,
            kind: FrameKind::Computer,
            caption: "Screen".into(),
            observation: screen.observation,
        })
    }
}

#[async_trait]
impl Playground for LocalPlayground {
    fn browser(&self, conversation: Option<&str>) -> Arc<dyn BrowserBackend> {
        let key = conversation.unwrap_or("").to_string();
        self.browsers
            .entry(key)
            .or_insert_with(|| Arc::new(LocalBrowser::new(&self.root, self.surface)))
            .clone()
    }

    fn computer(&self) -> Arc<dyn ComputerBackend> {
        self.computer_used.store(true, Ordering::Release);
        self.computer.clone()
    }

    async fn capture(&self) -> Result<Option<Shot>> {
        let screen_visible =
            self.surface == Surface::VirtualDisplay && self.computer_used.load(Ordering::Acquire);
        if screen_visible && !self.running_browsers().is_empty() {
            return Ok(self.screen_shot().await);
        }
        let computer_activity = *self
            .computer
            .last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if computer_activity.is_some_and(|at| {
            self.running_browsers()
                .iter()
                .all(|browser| at > browser.last_activity())
        }) {
            return Ok(self.screen_shot().await);
        }
        if let Some(shot) = self.browser_shot().await {
            return Ok(Some(shot));
        }
        if self.computer_used.load(Ordering::Acquire) {
            return Ok(self.screen_shot().await);
        }
        Ok(None)
    }

    async fn inject(&self, event: &InputEvent, width: u32, height: u32) -> Result<()> {
        let input = bot_input(event, width, height)?;
        self.computer.inner.inject(input).await
    }

    async fn stop(&self) {
        self.computer.inner.stop();
        for browser in self.running_browsers() {
            browser.end().await;
        }
        self.browsers.clear();
    }

    async fn sweep(&self, idle: Duration) {
        for browser in self.running_browsers() {
            if browser.idle_for() > idle {
                browser.end().await;
            }
        }
        let entries: Vec<(String, Arc<LocalBrowser>)> = self
            .browsers
            .iter()
            .map(|entry| (entry.key().clone(), entry.value().clone()))
            .collect();
        for (key, browser) in entries {
            if browser.idle_for() > idle && browser.running().await.is_none() {
                self.browsers.remove(&key);
            }
        }
    }
}

fn pointer(button: PointerButton) -> BotPointerButton {
    match button {
        PointerButton::Left => BotPointerButton::Left,
        PointerButton::Right => BotPointerButton::Right,
        PointerButton::Middle => BotPointerButton::Middle,
    }
}

fn bot_input(event: &InputEvent, width: u32, height: u32) -> Result<BotInput> {
    let at = || {
        event
            .normalized(width, height)
            .ok_or_else(|| anyhow!("Input event {event:?} has no position"))
    };
    Ok(match event {
        InputEvent::PointerMove { .. } => {
            let (fx, fy) = at()?;
            BotInput::Move { fx, fy }
        }
        InputEvent::PointerDown { button, .. } | InputEvent::PointerUp { button, .. } => {
            let (fx, fy) = at()?;
            BotInput::Button {
                fx,
                fy,
                button: pointer(*button),
                down: matches!(event, InputEvent::PointerDown { .. }),
            }
        }
        InputEvent::Scroll { dx, dy, .. } => {
            let (fx, fy) = at()?;
            BotInput::Scroll {
                fx,
                fy,
                dx: *dx,
                dy: *dy,
            }
        }
        InputEvent::Key { chord } => BotInput::Chord(chord.clone()),
        InputEvent::Text { text } => BotInput::Text(text.clone()),
    })
}

type BrowserSlot = tokio::sync::Mutex<Option<Arc<BotBrowser>>>;

/// One browser per bot and conversation. Every bot has its own profile folder, so its own
/// Chrome never sees the owner's cookies, logins or history; its own logins survive between
/// sessions. On the owner's screen a session can also move into a tab of the owner's browser,
/// which the tools open only with the owner's approval.
pub struct LocalBrowser {
    profile_dir: PathBuf,
    download_dir: PathBuf,
    surface: Surface,
    own: BrowserSlot,
    owner_tab: BrowserSlot,
    in_owner_browser: AtomicBool,
    last_used: Mutex<Instant>,
}

impl LocalBrowser {
    fn new(root: &Path, surface: Surface) -> Self {
        Self {
            profile_dir: root.join("browser-profile"),
            download_dir: root.join("browser-downloads"),
            surface,
            own: tokio::sync::Mutex::new(None),
            owner_tab: tokio::sync::Mutex::new(None),
            in_owner_browser: AtomicBool::new(false),
            last_used: Mutex::new(Instant::now()),
        }
    }

    fn slot(&self) -> &BrowserSlot {
        if self.in_owner_browser.load(Ordering::Acquire) {
            &self.owner_tab
        } else {
            &self.own
        }
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn idle_for(&self) -> Duration {
        self.last_activity().elapsed()
    }

    fn last_activity(&self) -> Instant {
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn running(&self) -> Option<Arc<BotBrowser>> {
        self.slot().lock().await.clone().filter(|b| b.is_alive())
    }

    /// The bot's own Chrome for `options`. Human mode needs a Chrome started without the
    /// automation switches, and a proxy is a launch switch, so a running Chrome that does not
    /// fit is restarted; the profile keeps its cookies and logins. Back in standard mode the
    /// running Chrome stays as it is.
    async fn launched(&self, options: &OpenOptions) -> Result<Arc<BotBrowser>> {
        let conceal = options.mode == BrowserMode::Human;
        let proxy = options.proxy.as_deref().map(BotProxy::parse).transpose()?;
        let mut slot = self.own.lock().await;
        if let Some(browser) = slot.clone().filter(|b| b.is_alive()) {
            let flags_fit = !(conceal && browser.declares_automation());
            if flags_fit && browser.proxy() == proxy.as_ref() {
                return Ok(browser);
            }
            browser.close().await;
            *slot = None;
        }
        let browser = Arc::new(
            BotBrowser::launch(BotBrowserOptions {
                profile_dir: self.profile_dir.clone(),
                download_dir: self.download_dir.clone(),
                headless: self.surface == Surface::Hidden,
                conceal_automation: conceal,
                proxy,
            })
            .await?,
        );
        *slot = Some(browser.clone());
        Ok(browser)
    }

    /// The bot's tab in the owner's browser. Its first `open` decides whether the tab keeps the
    /// `Runtime` domain off (human mode); asking for another connection would ask the owner again.
    async fn attached(&self, mode: BrowserMode) -> Result<Arc<BotBrowser>> {
        let mut slot = self.owner_tab.lock().await;
        if let Some(browser) = slot.clone().filter(|b| b.is_alive()) {
            return Ok(browser);
        }
        let browser = Arc::new(BotBrowser::attach_owner(mode == BrowserMode::Human).await?);
        *slot = Some(browser.clone());
        Ok(browser)
    }

    async fn opened(browser: &BotBrowser, url: &str) -> Result<PageState> {
        let (url, title) = browser.goto(url).await?;
        Ok(PageState { url, title })
    }

    async fn needed(&self) -> Result<Arc<BotBrowser>> {
        self.touch();
        self.running()
            .await
            .ok_or_else(|| anyhow!("No page is open; call browser_open first"))
    }

    async fn page(browser: &BotBrowser) -> Result<PageState> {
        let (url, title) = browser.location().await?;
        Ok(PageState { url, title })
    }

    async fn end(&self) {
        for slot in [&self.own, &self.owner_tab] {
            if let Some(browser) = slot.lock().await.take() {
                browser.close().await;
            }
        }
        self.in_owner_browser.store(false, Ordering::Release);
    }
}

fn challenge_of(found: BotChallenge) -> Challenge {
    Challenge {
        pressable: found.pressable(),
        kind: found.kind,
        site_key: found.site_key,
        action: found.action,
        data: found.data,
        solved: found.solved,
        puzzle: found.puzzle,
        url: found.url,
    }
}

fn step_of(step: &BrowserStep) -> BotStep {
    match step {
        BrowserStep::Click { reference } => BotStep::Click {
            reference: reference.clone(),
        },
        BrowserStep::Type { reference, text } => BotStep::Type {
            reference: reference.clone(),
            text: text.clone(),
        },
        BrowserStep::Select { reference, value } => BotStep::Select {
            reference: reference.clone(),
            value: value.clone(),
        },
        BrowserStep::Press { reference, key } => BotStep::Press {
            reference: reference.clone(),
            key: key.clone(),
        },
        BrowserStep::Scroll {
            reference,
            direction,
        } => BotStep::Scroll {
            reference: reference.clone(),
            to: match direction {
                ScrollTo::Up => BotScroll::Up,
                ScrollTo::Down => BotScroll::Down,
                ScrollTo::Top => BotScroll::Top,
                ScrollTo::Bottom => BotScroll::Bottom,
                ScrollTo::IntoView => BotScroll::IntoView,
            },
        },
    }
}

#[async_trait]
impl BrowserBackend for LocalBrowser {
    async fn open(&self, url: &str, options: &OpenOptions) -> Result<PageState> {
        self.touch();
        let browser = self.launched(options).await?;
        browser.set_human(options.mode == BrowserMode::Human);
        let page = Self::opened(&browser, url).await?;
        self.in_owner_browser.store(false, Ordering::Release);
        Ok(page)
    }

    async fn open_in_owner_browser(&self, url: &str, options: &OpenOptions) -> Result<PageState> {
        if self.surface != Surface::OwnerScreen {
            return Err(no_owner_browser());
        }
        self.touch();
        let browser = self.attached(options.mode).await?;
        browser.set_human(options.mode == BrowserMode::Human);
        self.touch();
        let page = Self::opened(&browser, url).await?;
        self.in_owner_browser.store(true, Ordering::Release);
        Ok(page)
    }

    async fn snapshot(&self, request: SnapshotRequest) -> Result<SnapshotView> {
        let browser = self.needed().await?;
        let snapshot = browser
            .snapshot(request.interactive_only, request.max_chars)
            .await?;
        Ok(SnapshotView {
            page: PageState {
                url: snapshot.url,
                title: snapshot.title,
            },
            text: snapshot.text,
            truncated: snapshot.truncated,
            document: snapshot.document,
        })
    }

    async fn surface_events(&self) -> Result<Vec<SurfaceEvent>> {
        let Some(browser) = self.running().await else {
            return Ok(Vec::new());
        };
        Ok(browser
            .take_surface_events()
            .into_iter()
            .map(surface_event)
            .collect())
    }

    async fn act(&self, step: &BrowserStep) -> Result<PageState> {
        let browser = self.needed().await?;
        browser.act(step_of(step)).await?;
        Self::page(&browser).await
    }

    async fn screenshot(&self) -> Result<Vec<u8>> {
        self.needed().await?.screenshot().await
    }

    async fn capture(&self) -> Result<BrowserScreen> {
        let (png, observation) = self.needed().await?.screenshot_with_observation().await?;
        Ok(BrowserScreen {
            png,
            observation: Some(observation),
        })
    }

    async fn observation(&self) -> Result<Option<InteractionObservation>> {
        Ok(Some(self.needed().await?.observation().await?))
    }

    async fn current(&self) -> Result<Option<PageState>> {
        self.touch();
        match self.running().await {
            Some(browser) => Ok(Some(Self::page(&browser).await?)),
            None => Ok(None),
        }
    }

    async fn leave(&self) -> Result<()> {
        self.needed().await?.leave().await?;
        Ok(())
    }

    async fn challenge(&self) -> Result<Option<Challenge>> {
        let Some(browser) = self.running().await else {
            return Ok(None);
        };
        Ok(browser.challenge().await?.map(challenge_of))
    }

    async fn press_challenge(&self) -> Result<Option<Challenge>> {
        let pressed = self.needed().await?.press_challenge().await?;
        Ok(pressed.map(challenge_of))
    }

    async fn apply_challenge_token(&self, token: &str) -> Result<String> {
        self.needed().await?.apply_challenge_token(token).await
    }

    async fn take_downloads(&self) -> Result<Vec<Download>> {
        let Some(browser) = self.running().await else {
            return Ok(Vec::new());
        };
        let mut files = Vec::new();
        for download in browser.take_downloads().await? {
            let bytes = tokio::fs::read(&download.path).await?;
            let _ = tokio::fs::remove_file(&download.path).await;
            files.push(Download {
                name: download.name,
                bytes: Bytes::from(bytes),
            });
        }
        Ok(files)
    }

    async fn close(&self) -> Result<()> {
        self.end().await;
        Ok(())
    }
}

pub struct LocalComputer {
    inner: BotComputer,
    last_used: Mutex<Option<Instant>>,
    display: AtomicI64,
}

impl Default for LocalComputer {
    fn default() -> Self {
        Self {
            inner: BotComputer::new(),
            last_used: Mutex::new(None),
            display: AtomicI64::new(-1),
        }
    }
}

impl LocalComputer {
    fn touch(&self) {
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
}

fn direction(direction: ScrollDirection) -> BotScrollDirection {
    match direction {
        ScrollDirection::Up => BotScrollDirection::Up,
        ScrollDirection::Down => BotScrollDirection::Down,
        ScrollDirection::Left => BotScrollDirection::Left,
        ScrollDirection::Right => BotScrollDirection::Right,
    }
}

fn window_op(op: WindowOp) -> BotWindowOp {
    match op {
        WindowOp::Focus => BotWindowOp::Focus,
        WindowOp::Close => BotWindowOp::Close,
        WindowOp::Minimize => BotWindowOp::Minimize,
        WindowOp::Maximize => BotWindowOp::Maximize,
        WindowOp::Move => BotWindowOp::Move,
        WindowOp::Resize => BotWindowOp::Resize,
    }
}

fn surface_event(event: BotSurfaceEvent) -> SurfaceEvent {
    let kind = match event.kind {
        BotSurfaceKind::Navigated => SurfaceKind::Navigated,
        BotSurfaceKind::DialogOpened => SurfaceKind::DialogOpened,
        BotSurfaceKind::DialogClosed => SurfaceKind::DialogClosed,
        BotSurfaceKind::DownloadStarted => SurfaceKind::DownloadStarted,
        BotSurfaceKind::DownloadFinished => SurfaceKind::DownloadFinished,
        BotSurfaceKind::DownloadFailed => SurfaceKind::DownloadFailed,
        BotSurfaceKind::TabOpened => SurfaceKind::TabOpened,
        BotSurfaceKind::TabClosed => SurfaceKind::TabClosed,
        BotSurfaceKind::Dropped => SurfaceKind::Dropped,
    };
    SurfaceEvent::new(kind, event.detail)
}

/// An element of no known role keeps the platform's own role when it shows something, so the
/// bot still sees what kind of thing it is; an empty one stays `other` and is left out.
fn ui_node(node: AccessibilityNode) -> UiNode {
    let shows = |text: &Option<String>| text.as_deref().is_some_and(|t| !t.trim().is_empty());
    let secure = {
        let native = node.role.to_ascii_lowercase();
        native.contains("secure") || native.contains("password")
    };
    let role = match node.normalized_role.as_str() {
        "" | "other" if shows(&node.name) || shows(&node.value) => node.role,
        "" => "other".to_string(),
        normalized => normalized.to_string(),
    };
    UiNode {
        role,
        name: node.name.unwrap_or_default(),
        value: node.value,
        states: node.normalized_states,
        children: node.children.into_iter().map(ui_node).collect(),
        id: node.native_id,
        bounds: node.bounds.map(|bounds| UiBounds {
            x: bounds.x,
            y: bounds.y,
            width: bounds.width,
            height: bounds.height,
        }),
        description: node.description.filter(|text| !text.trim().is_empty()),
        actions: node.normalized_actions,
        secure,
    }
}

fn summary(window: WindowInfo) -> WindowSummary {
    WindowSummary {
        id: window.id,
        title: window.title,
        app: window.app_name,
        x: window.x,
        y: window.y,
        width: window.width,
        height: window.height,
        focused: window.is_focused,
        minimized: window.is_minimized,
        onscreen: window.is_onscreen,
    }
}

fn typed(error: flow_like_types::Error) -> flow_like_types::Error {
    match error.downcast_ref::<MissingPermission>() {
        Some(missing) => flow_like_types::Error::new(
            ToolError::new(code::PERMISSION_MISSING, missing.message.clone()).with_details(
                serde_json::json!({ "permission": missing.permission, "restart_required": missing.restart }),
            ),
        ),
        None => error,
    }
}

fn screen(shot: flow_like_catalog_automation::bot_driver::BotScreen) -> Screen {
    let mut screen = Screen::new(shot.png, shot.width, shot.height);
    screen.observation = shot.observation;
    screen
}

#[async_trait]
impl ComputerBackend for LocalComputer {
    async fn screenshot(&self) -> Result<Screen> {
        self.touch();
        let display = self.display.load(Ordering::Acquire);
        Ok(screen(
            self.inner
                .screenshot_display(display)
                .await
                .map_err(typed)?,
        ))
    }

    async fn screenshot_display(&self, display: Option<u32>) -> Result<Screen> {
        self.touch();
        let index = display.map_or(-1, i64::from);
        let shot = self.inner.screenshot_display(index).await.map_err(typed)?;
        self.display.store(index, Ordering::Release);
        Ok(screen(shot))
    }

    async fn displays(&self) -> Result<Vec<DisplaySummary>> {
        Ok(self
            .inner
            .displays()
            .await?
            .into_iter()
            .map(|display| DisplaySummary {
                index: display.index,
                x: display.x,
                y: display.y,
                width: display.width,
                height: display.height,
                primary: display.primary,
            })
            .collect())
    }

    async fn windows_listed(&self, include_offscreen: bool) -> Result<Vec<WindowSummary>> {
        self.touch();
        Ok(self
            .inner
            .listed_windows(include_offscreen)
            .await
            .map_err(typed)?
            .into_iter()
            .map(summary)
            .collect())
    }

    async fn act(&self, action: &ComputerAction) -> Result<String> {
        self.touch();
        let done = match action {
            ComputerAction::Click {
                x,
                y,
                button,
                count,
            } => self.inner.click(*x, *y, pointer(*button), *count).await,
            ComputerAction::Move { x, y } => self.inner.move_to(*x, *y).await,
            ComputerAction::Type { text } => self.inner.type_text(text).await,
            ComputerAction::Key { chord } => self.inner.press(chord).await,
            ComputerAction::Scroll {
                x,
                y,
                direction: toward,
                ticks,
            } => self.inner.scroll(*x, *y, direction(*toward), *ticks).await,
            ComputerAction::Paste { text, replace_all } => {
                self.inner.paste(text, *replace_all).await
            }
            ComputerAction::SelectAll { at } => self.inner.select_all(*at).await,
            ComputerAction::Drag { from, to, button } => {
                self.inner.drag(*from, *to, pointer(*button)).await
            }
        };
        done.map_err(|error| match typed(error) {
            error if error.downcast_ref::<ToolError>().is_some() => error,
            error => anyhow!("{error:#}"),
        })
    }

    async fn screenshot_window(&self, window: &str) -> Result<Screen> {
        self.touch();
        Ok(screen(
            self.inner.screenshot_window(window).await.map_err(typed)?,
        ))
    }

    async fn windows(&self) -> Result<Vec<WindowSummary>> {
        self.touch();
        Ok(self
            .inner
            .windows()
            .await?
            .into_iter()
            .map(summary)
            .collect())
    }

    async fn window(&self, window: &str, op: WindowOp, bounds: WindowBounds) -> Result<String> {
        self.touch();
        self.inner
            .window_action(
                window,
                window_op(op),
                bounds.x,
                bounds.y,
                bounds.width,
                bounds.height,
            )
            .await
            .map_err(typed)
    }

    async fn launch(&self, program: &str, args: &[String]) -> Result<String> {
        self.touch();
        self.inner.launch(program, args).await
    }

    async fn read_text(&self, source: TextSource, at: Option<(f64, f64)>) -> Result<ReadText> {
        self.touch();
        let read = self
            .inner
            .read_text(source == TextSource::Selection, at)
            .await
            .map_err(typed)?;
        Ok(ReadText {
            text: read.text,
            method: match read.method {
                BotTextMethod::Accessibility => TextMethod::Accessibility,
                BotTextMethod::Clipboard => TextMethod::Clipboard,
            },
        })
    }

    async fn frontmost(&self) -> Result<Option<WindowSummary>> {
        Ok(self.inner.frontmost().await.map_err(typed)?.map(summary))
    }

    async fn ui_tree(&self, window: Option<&str>, depth: usize) -> Result<UiNode> {
        self.touch();
        Ok(ui_node(
            self.inner.ui_tree(window, depth).await.map_err(typed)?,
        ))
    }

    async fn act_element(&self, element: &UiNode, op: &ElementOp) -> Result<String> {
        self.touch();
        let accessibility = |action: &'static str, value: String| async move {
            let id = element.id.as_deref().ok_or_else(|| {
                anyhow!("The element has no accessibility handle; click its position instead")
            })?;
            self.inner
                .accessibility_action(id, action, &value)
                .await
                .map_err(typed)
        };
        let click_centre = |button: PointerButton, count: u32| async move {
            let centre = element
                .bounds
                .filter(|bounds| bounds.width > 0 && bounds.height > 0)
                .map(|bounds| bounds.centre())
                .ok_or_else(|| anyhow!("The element has no position to click"))?;
            self.inner
                .click_desktop(centre, pointer(button), count)
                .await
                .map_err(typed)
        };
        match op {
            ElementOp::Press { button, count } => {
                let invokable = *button == PointerButton::Left
                    && *count == 1
                    && element.actions.iter().any(|action| action == "invoke");
                if invokable && accessibility("invoke", String::new()).await.is_ok() {
                    return Ok(format!("Pressed {} {:?}", element.role, element.name));
                }
                click_centre(*button, *count).await
            }
            ElementOp::Focus => {
                accessibility("focus", String::new()).await?;
                Ok(format!("Focused {} {:?}", element.role, element.name))
            }
            ElementOp::SetValue { text } => {
                accessibility("set_value", text.clone()).await?;
                Ok(format!(
                    "Set the value of {} {:?}",
                    element.role, element.name
                ))
            }
        }
    }

    async fn desktop_point(&self, x: f64, y: f64) -> Result<Option<(i32, i32)>> {
        Ok(self.inner.desktop_point(x, y).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_folders_keep_only_safe_characters() {
        let dir = bot_dir(Path::new("/data"), "bot/../1:x");
        assert_eq!(dir, Path::new("/data/bots/bot____1_x"));
    }

    #[test]
    fn owner_input_maps_to_fractions_of_the_screen() {
        let input = bot_input(
            &InputEvent::PointerDown {
                x: 320.0,
                y: 400.0,
                button: PointerButton::Right,
            },
            1280,
            800,
        )
        .unwrap();
        assert_eq!(
            input,
            BotInput::Button {
                fx: 0.25,
                fy: 0.5,
                button: BotPointerButton::Right,
                down: true
            }
        );
        assert_eq!(
            bot_input(
                &InputEvent::Key {
                    chord: "Enter".into()
                },
                1,
                1
            )
            .unwrap(),
            BotInput::Chord("Enter".into())
        );
    }
}
