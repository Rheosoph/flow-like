//! Changes on the surfaces a bot drives that happened between its calls: the browser's
//! navigations, dialogs, downloads and tabs, and the computer's frontmost window. Each session
//! keeps them in a bounded queue that coalesces repeats; hosts drain it at round boundaries with
//! [`drain_surface_events`].

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::BrowserBackend;
use crate::app_notes::{self, normalize_app};
use crate::computer::{ComputerBackend, WindowSummary};
use crate::env::ToolEnv;

pub const MAX_QUEUED: usize = 24;
const QUEUE_KEY: &str = "surface:queue";
const QUEUE_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    Navigated,
    DialogOpened,
    DialogClosed,
    DownloadStarted,
    DownloadFinished,
    DownloadFailed,
    TabOpened,
    TabClosed,
    /// The computer's frontmost window.
    Frontmost,
    /// The owner's notes for the app that became frontmost; `detail` is the app and its notes.
    AppNotes,
    /// `detail` earlier changes were dropped before anybody took them.
    Dropped,
}

impl SurfaceKind {
    /// Only the latest of these matters; an earlier one is replaced.
    fn latest_wins(self) -> bool {
        matches!(self, Self::Navigated | Self::Frontmost | Self::AppNotes)
    }
}

/// One change, as a backend reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceEvent {
    pub kind: SurfaceKind,
    pub detail: String,
}

impl SurfaceEvent {
    pub fn new(kind: SurfaceKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }

    /// The one-line note the model reads; `repeats` counts coalesced occurrences.
    pub fn line(&self, repeats: u32) -> String {
        let detail = &self.detail;
        let line = match self.kind {
            SurfaceKind::Navigated => format!("browser: the page navigated to {detail}"),
            SurfaceKind::DialogOpened => format!("browser: the page opened a dialog ({detail})"),
            SurfaceKind::DialogClosed => format!("browser: the dialog was {detail}"),
            SurfaceKind::DownloadStarted => format!("browser: a download started ({detail})"),
            SurfaceKind::DownloadFinished => format!("browser: a download finished ({detail})"),
            SurfaceKind::DownloadFailed => format!("browser: a download was canceled ({detail})"),
            SurfaceKind::TabOpened => format!("browser: the page opened a new tab at {detail}"),
            SurfaceKind::TabClosed => format!("browser: {detail} was closed"),
            SurfaceKind::Frontmost => format!("computer: the frontmost window is now {detail}"),
            SurfaceKind::AppNotes => format!("computer: your owner's notes for {detail}"),
            SurfaceKind::Dropped => format!("{detail} earlier surface changes were dropped"),
        };
        match (repeats, self.kind) {
            (0 | 1, _) | (_, SurfaceKind::Dropped) => line,
            (count, kind) if kind.latest_wins() => format!("{line} ({count} changes)"),
            (count, _) => format!("{line} (×{count})"),
        }
    }
}

struct Queued {
    event: SurfaceEvent,
    repeats: u32,
}

#[derive(Default)]
struct QueueInner {
    entries: VecDeque<Queued>,
    dropped: usize,
    /// The frontmost window the bot last knew; `None` until a computer tool ran.
    frontmost: Option<String>,
    /// The app whose notes were last queued, as [`normalize_app`] spells it.
    notified_app: Option<String>,
}

/// The surface changes of one session since the last drain.
#[derive(Default)]
pub struct SurfaceQueue {
    inner: Mutex<QueueInner>,
}

impl SurfaceQueue {
    fn lock(&self) -> MutexGuard<'_, QueueInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `event`. A repeat of the newest entry counts up; a navigation or focus change
    /// replaces the earlier one; past [`MAX_QUEUED`] the oldest entry is dropped.
    pub fn push(&self, event: SurfaceEvent) {
        let mut inner = self.lock();
        if event.kind == SurfaceKind::Dropped {
            inner.dropped += event.detail.parse::<usize>().unwrap_or(1);
            return;
        }
        let mut repeats = 1;
        if event.kind.latest_wins()
            && let Some(index) = inner
                .entries
                .iter()
                .position(|q| q.event.kind == event.kind)
            && let Some(earlier) = inner.entries.remove(index)
        {
            repeats += earlier.repeats;
        } else if let Some(last) = inner.entries.back_mut()
            && last.event == event
        {
            last.repeats += 1;
            return;
        }
        inner.entries.push_back(Queued { event, repeats });
        while inner.entries.len() > MAX_QUEUED {
            inner.entries.pop_front();
            inner.dropped += 1;
        }
    }

    pub fn extend(&self, events: impl IntoIterator<Item = SurfaceEvent>) {
        for event in events {
            self.push(event);
        }
    }

    /// Every queued change as one line, oldest first; the queue is empty afterwards.
    pub fn drain(&self) -> Vec<String> {
        let mut inner = self.lock();
        let dropped = std::mem::take(&mut inner.dropped);
        let mut lines = Vec::with_capacity(inner.entries.len() + 1);
        if dropped > 0 {
            lines.push(SurfaceEvent::new(SurfaceKind::Dropped, dropped.to_string()).line(1));
        }
        lines.extend(inner.entries.drain(..).map(|q| q.event.line(q.repeats)));
        lines
    }

    pub fn is_empty(&self) -> bool {
        let inner = self.lock();
        inner.entries.is_empty() && inner.dropped == 0
    }

    fn watches_computer(&self) -> bool {
        self.lock().frontmost.is_some()
    }

    /// Records `now` as the frontmost window the bot knows; the earlier one when it differs.
    fn see_frontmost(&self, now: String) -> Option<String> {
        let mut inner = self.lock();
        match inner.frontmost.replace(now.clone()) {
            Some(before) if before != now => Some(before),
            _ => None,
        }
    }
}

impl SurfaceQueue {
    /// Whether `app` differs from the one the bot last got notes for; remembers it.
    fn app_arrived(&self, app: &str) -> bool {
        let app = normalize_app(app);
        let mut inner = self.lock();
        inner.notified_app.replace(app.clone()).as_deref() != Some(app.as_str())
    }
}

/// Queues the owner's notes for the window's app when the app just became frontmost.
async fn queue_app_notes(env: &dyn ToolEnv, queue: &SurfaceQueue, window: &WindowSummary) {
    let Some(app) = window.app.as_deref().filter(|app| !app.is_empty()) else {
        return;
    };
    if queue.app_arrived(app)
        && let Some(event) = app_notes::event_for(env, app).await
    {
        queue.push(event);
    }
}

/// The session's queue; a fresh one that lives for this call when the host keeps no sessions.
pub fn queue_of(env: &dyn ToolEnv) -> Arc<SurfaceQueue> {
    let Some(sessions) = env.sessions() else {
        return Arc::new(SurfaceQueue::default());
    };
    let queue = sessions
        .get(QUEUE_KEY)
        .and_then(|value| value.downcast::<SurfaceQueue>().ok())
        .unwrap_or_default();
    sessions.put(QUEUE_KEY, queue.clone(), QUEUE_TTL);
    queue
}

/// Moves what the browser saw since its last report into the queue. A browser that cannot say
/// adds nothing: the notes are a courtesy, never a reason to fail a call.
pub(crate) async fn absorb(queue: &SurfaceQueue, browser: &dyn BrowserBackend) {
    if let Ok(events) = browser.surface_events().await {
        queue.extend(events);
    }
}

/// What the browser saw since its last report, as lines; for a call that shows them itself.
pub(crate) async fn take_lines(browser: &dyn BrowserBackend) -> Vec<String> {
    let queue = SurfaceQueue::default();
    absorb(&queue, browser).await;
    queue.drain()
}

pub(crate) fn describe_window(window: &WindowSummary) -> String {
    match window.app.as_deref().filter(|app| !app.is_empty()) {
        Some(app) => format!("'{}' ({app})", window.title),
        None => format!("'{}'", window.title),
    }
}

/// Reads the computer's frontmost window into the session's baseline after a computer call;
/// the window's description when it changed since the bot last knew it.
pub(crate) async fn note_frontmost(
    env: &dyn ToolEnv,
    computer: &dyn ComputerBackend,
) -> Option<String> {
    env.sessions()?;
    let window = computer.frontmost().await.ok().flatten()?;
    let now = describe_window(&window);
    let queue = queue_of(env);
    queue_app_notes(env, &queue, &window).await;
    queue.see_frontmost(now.clone()).map(|_| now)
}

/// Changes on the browser and computer of this bot and conversation since the last drain, as
/// one-line notes, oldest first. The browser reports navigations, dialogs, downloads and tabs it
/// opened; the computer its frontmost window, once a computer tool ran in the session. Changes the
/// bot's own calls caused and already showed are not repeated. Hosts call it at round boundaries
/// (`PlatformToolBridge::drain_surface_events`) with an env scoped like the turn's tool calls.
pub async fn drain_surface_events(env: &dyn ToolEnv) -> Vec<String> {
    let queue = queue_of(env);
    if let Some(browser) = env.browser() {
        absorb(&queue, browser.as_ref()).await;
    }
    if queue.watches_computer()
        && let Some(computer) = env.computer()
        && let Ok(Some(window)) = computer.frontmost().await
    {
        let now = describe_window(&window);
        if queue.see_frontmost(now.clone()).is_some() {
            queue.push(SurfaceEvent::new(SurfaceKind::Frontmost, now));
        }
        queue_app_notes(env, &queue, &window).await;
    }
    queue.drain()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: SurfaceKind, detail: &str) -> SurfaceEvent {
        SurfaceEvent::new(kind, detail)
    }

    #[test]
    fn repeats_coalesce_and_navigations_keep_the_latest() {
        let queue = SurfaceQueue::default();
        queue.push(event(SurfaceKind::Navigated, "https://a.example/"));
        queue.push(event(SurfaceKind::DialogOpened, "alert: Saved"));
        queue.push(event(SurfaceKind::DialogOpened, "alert: Saved"));
        queue.push(event(SurfaceKind::Navigated, "https://a.example/next"));
        queue.push(event(SurfaceKind::TabOpened, "https://pay.example/"));
        assert_eq!(
            queue.drain(),
            [
                "browser: the page opened a dialog (alert: Saved) (×2)",
                "browser: the page navigated to https://a.example/next (2 changes)",
                "browser: the page opened a new tab at https://pay.example/",
            ]
        );
        assert!(queue.is_empty());
        assert!(queue.drain().is_empty());
    }

    #[test]
    fn a_full_queue_drops_the_oldest_and_says_how_many() {
        let queue = SurfaceQueue::default();
        queue.push(event(SurfaceKind::Dropped, "2"));
        for index in 0..MAX_QUEUED + 3 {
            queue.push(event(
                SurfaceKind::DownloadFinished,
                &format!("f{index}.pdf"),
            ));
        }
        let lines = queue.drain();
        assert_eq!(lines.len(), MAX_QUEUED + 1);
        assert_eq!(lines[0], "5 earlier surface changes were dropped");
        assert_eq!(lines[1], "browser: a download finished (f3.pdf)");
        assert_eq!(
            lines.last().unwrap(),
            &format!("browser: a download finished (f{}.pdf)", MAX_QUEUED + 2)
        );
    }

    #[test]
    fn the_frontmost_window_is_reported_only_when_it_changes() {
        let queue = SurfaceQueue::default();
        assert!(!queue.watches_computer());
        assert_eq!(queue.see_frontmost("'Notes'".into()), None);
        assert!(queue.watches_computer());
        assert_eq!(queue.see_frontmost("'Notes'".into()), None);
        assert_eq!(
            queue.see_frontmost("'Mail'".into()),
            Some("'Notes'".to_string())
        );
    }
}
