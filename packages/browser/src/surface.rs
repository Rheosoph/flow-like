//! What changed around one tab while nobody looked: its navigations, its JavaScript dialogs, its
//! downloads and the tabs it opened, recorded from the protocol's events as they arrive.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::connection::{Connection, EventHook};
use crate::event_log::Event;
use crate::types::TargetId;

const MAX_EVENTS: usize = 64;
const MAX_DOWNLOADS: usize = 64;
const MAX_DETAIL_CHARS: usize = 200;

const WATCHED: &[&str] = &[
    "Page.frameNavigated",
    "Page.navigatedWithinDocument",
    "Page.javascriptDialogOpening",
    "Page.javascriptDialogClosed",
    "Page.downloadWillBegin",
    "Page.downloadProgress",
    "Browser.downloadProgress",
    "Target.targetCreated",
    "Target.targetInfoChanged",
    "Target.targetDestroyed",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    Navigated,
    DialogOpened,
    DialogClosed,
    DownloadStarted,
    DownloadFinished,
    DownloadFailed,
    TabOpened,
    TabClosed,
    /// Older events were dropped because nobody took them in time; `detail` says how many.
    Dropped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceEvent {
    pub kind: SurfaceKind,
    pub detail: String,
}

struct Recorded {
    event: SurfaceEvent,
    tab: Option<TargetId>,
}

#[derive(Default)]
struct WatchState {
    followed: Option<TargetId>,
    opened: HashSet<TargetId>,
    downloads: HashMap<String, String>,
    events: VecDeque<Recorded>,
    dropped: usize,
}

/// Records the surface events of the followed tab. Installed once per connection; the hook lives
/// as long as the connection does.
#[derive(Default)]
pub struct SurfaceWatch {
    state: Mutex<WatchState>,
}

fn clipped(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= MAX_DETAIL_CHARS {
        return flat;
    }
    let mut cut: String = flat.chars().take(MAX_DETAIL_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn text<'a>(params: &'a Value, path: &[&str]) -> &'a str {
    path.iter()
        .fold(params, |value, key| &value[*key])
        .as_str()
        .unwrap_or_default()
}

impl SurfaceWatch {
    pub fn install(connection: &Connection) -> Arc<Self> {
        let watch = Arc::new(Self::default());
        connection.add_hook(watch.clone());
        watch
    }

    fn lock(&self) -> MutexGuard<'_, WatchState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The tab whose surface is recorded from now on.
    pub fn follow(&self, target: &TargetId) {
        let mut state = self.lock();
        if state.followed.as_ref() != Some(target) {
            state.followed = Some(target.clone());
            state.opened.remove(target);
        }
    }

    /// Everything recorded since the last call, oldest first.
    pub fn take(&self) -> Vec<SurfaceEvent> {
        let mut state = self.lock();
        let dropped = std::mem::take(&mut state.dropped);
        let mut events: Vec<SurfaceEvent> = state.events.drain(..).map(|r| r.event).collect();
        if dropped > 0 {
            events.insert(
                0,
                SurfaceEvent {
                    kind: SurfaceKind::Dropped,
                    detail: dropped.to_string(),
                },
            );
        }
        events
    }

    /// Applies one protocol event; `tab` is the target of the session it arrived on.
    pub fn record(&self, method: &str, tab: Option<&TargetId>, params: &Value) {
        let mut state = self.lock();
        let followed = tab.is_some() && tab == state.followed.as_ref();
        let ours = followed || tab.is_some_and(|tab| state.opened.contains(tab));
        match method {
            "Page.frameNavigated" if followed && params["frame"]["parentId"].is_null() => {
                let url = format!(
                    "{}{}",
                    text(params, &["frame", "url"]),
                    text(params, &["frame", "urlFragment"])
                );
                state.navigated(url);
            }
            "Page.navigatedWithinDocument"
                if followed
                    && tab.is_some_and(|tab| tab.as_str() == text(params, &["frameId"])) =>
            {
                state.navigated(text(params, &["url"]).to_string());
            }
            "Page.javascriptDialogOpening" if followed => {
                let detail = format!(
                    "{}: {}",
                    text(params, &["type"]),
                    clipped(text(params, &["message"]))
                );
                state.push(SurfaceKind::DialogOpened, detail, None);
            }
            "Page.javascriptDialogClosed" if followed => {
                let how = match params["result"].as_bool() {
                    Some(true) => "accepted",
                    _ => "dismissed",
                };
                state.push(SurfaceKind::DialogClosed, how.to_string(), None);
            }
            "Page.downloadWillBegin" if ours => {
                let name = clipped(text(params, &["suggestedFilename"]));
                if state.downloads.len() >= MAX_DOWNLOADS {
                    state.downloads.clear();
                }
                state
                    .downloads
                    .insert(text(params, &["guid"]).to_string(), name.clone());
                state.push(SurfaceKind::DownloadStarted, name, None);
            }
            "Page.downloadProgress" | "Browser.downloadProgress" => {
                let kind = match text(params, &["state"]) {
                    "completed" => SurfaceKind::DownloadFinished,
                    "canceled" => SurfaceKind::DownloadFailed,
                    _ => return,
                };
                if let Some(name) = state.downloads.remove(text(params, &["guid"])) {
                    state.push(kind, name, None);
                }
            }
            "Target.targetCreated" if tab.is_none() => {
                let info = &params["targetInfo"];
                let opener = text(info, &["openerId"]);
                let is_ours = state
                    .followed
                    .as_ref()
                    .is_some_and(|followed| followed.as_str() == opener);
                if text(info, &["type"]) == "page" && is_ours {
                    let id = TargetId::from(text(info, &["targetId"]));
                    state.opened.insert(id.clone());
                    state.push(
                        SurfaceKind::TabOpened,
                        clipped(text(info, &["url"])),
                        Some(id),
                    );
                }
            }
            "Target.targetInfoChanged" if tab.is_none() => {
                let info = &params["targetInfo"];
                let id = TargetId::from(text(info, &["targetId"]));
                let url = text(info, &["url"]);
                if state.opened.contains(&id) && !url.is_empty() && url != "about:blank" {
                    state.retitle_tab(&id, clipped(url));
                }
            }
            "Target.targetDestroyed" if tab.is_none() => {
                let id = TargetId::from(text(params, &["targetId"]));
                if state.opened.remove(&id) {
                    state.push(SurfaceKind::TabClosed, "a tab it opened".into(), None);
                } else if state.followed.as_ref() == Some(&id) {
                    state.push(SurfaceKind::TabClosed, "its own tab".into(), None);
                }
            }
            _ => {}
        }
    }
}

impl WatchState {
    fn push(&mut self, kind: SurfaceKind, detail: String, tab: Option<TargetId>) {
        while self.events.len() >= MAX_EVENTS {
            self.events.pop_front();
            self.dropped += 1;
        }
        self.events.push_back(Recorded {
            event: SurfaceEvent { kind, detail },
            tab,
        });
    }

    fn navigated(&mut self, url: String) {
        if let Some(last) = self.events.back_mut()
            && last.event.kind == SurfaceKind::Navigated
        {
            last.event.detail = clipped(&url);
            return;
        }
        self.push(SurfaceKind::Navigated, clipped(&url), None);
    }

    fn retitle_tab(&mut self, tab: &TargetId, url: String) {
        if let Some(opened) = self.events.iter_mut().rev().find(|recorded| {
            recorded.tab.as_ref() == Some(tab) && recorded.event.kind == SurfaceKind::TabOpened
        }) {
            opened.event.detail = url;
        }
    }
}

impl EventHook for SurfaceWatch {
    fn on_event(&self, connection: &Connection, event: &Event) {
        if !WATCHED.contains(&&*event.method) {
            return;
        }
        let tab = event
            .session
            .as_ref()
            .and_then(|session| connection.session_info(session))
            .map(|info| info.target.target_id);
        self.record(&event.method, tab.as_ref(), &event.params);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn watch() -> (SurfaceWatch, TargetId) {
        let watch = SurfaceWatch::default();
        let tab = TargetId::from("T1");
        watch.follow(&tab);
        (watch, tab)
    }

    fn kinds(events: &[SurfaceEvent]) -> Vec<SurfaceKind> {
        events.iter().map(|event| event.kind).collect()
    }

    #[test]
    fn main_frame_navigations_of_the_followed_tab_coalesce_to_the_latest() {
        let (watch, tab) = watch();
        let other = TargetId::from("T2");
        watch.record(
            "Page.frameNavigated",
            Some(&tab),
            &json!({"frame": {"id": "T1", "url": "https://a.example/"}}),
        );
        watch.record(
            "Page.navigatedWithinDocument",
            Some(&tab),
            &json!({"frameId": "T1", "url": "https://a.example/#b"}),
        );
        watch.record(
            "Page.frameNavigated",
            Some(&tab),
            &json!({"frame": {"id": "F2", "parentId": "T1", "url": "https://ads.example/"}}),
        );
        watch.record(
            "Page.frameNavigated",
            Some(&other),
            &json!({"frame": {"id": "T2", "url": "https://elsewhere.example/"}}),
        );
        let events = watch.take();
        assert_eq!(
            events,
            [SurfaceEvent {
                kind: SurfaceKind::Navigated,
                detail: "https://a.example/#b".into()
            }]
        );
        assert!(watch.take().is_empty());
    }

    #[test]
    fn dialogs_downloads_and_opened_tabs_are_recorded_in_order() {
        let (watch, tab) = watch();
        watch.record(
            "Page.javascriptDialogOpening",
            Some(&tab),
            &json!({"type": "confirm", "message": "Leave\n  the page?"}),
        );
        watch.record(
            "Page.javascriptDialogClosed",
            Some(&tab),
            &json!({"result": false}),
        );
        watch.record(
            "Target.targetCreated",
            None,
            &json!({"targetInfo": {"targetId": "P1", "type": "page", "url": "about:blank", "openerId": "T1"}}),
        );
        watch.record(
            "Target.targetCreated",
            None,
            &json!({"targetInfo": {"targetId": "X", "type": "page", "url": "https://x.example/"}}),
        );
        watch.record(
            "Target.targetInfoChanged",
            None,
            &json!({"targetInfo": {"targetId": "P1", "type": "page", "url": "https://pay.example/"}}),
        );
        let popup = TargetId::from("P1");
        watch.record(
            "Page.downloadWillBegin",
            Some(&popup),
            &json!({"guid": "g1", "suggestedFilename": "invoice.pdf"}),
        );
        watch.record(
            "Browser.downloadProgress",
            None,
            &json!({"guid": "g1", "state": "completed"}),
        );
        watch.record(
            "Browser.downloadProgress",
            None,
            &json!({"guid": "unknown", "state": "completed"}),
        );
        watch.record("Target.targetDestroyed", None, &json!({"targetId": "P1"}));
        watch.record("Target.targetDestroyed", None, &json!({"targetId": "X"}));
        let events = watch.take();
        assert_eq!(
            kinds(&events),
            [
                SurfaceKind::DialogOpened,
                SurfaceKind::DialogClosed,
                SurfaceKind::TabOpened,
                SurfaceKind::DownloadStarted,
                SurfaceKind::DownloadFinished,
                SurfaceKind::TabClosed,
            ]
        );
        assert_eq!(events[0].detail, "confirm: Leave the page?");
        assert_eq!(events[1].detail, "dismissed");
        assert_eq!(events[2].detail, "https://pay.example/");
        assert_eq!(events[4].detail, "invoice.pdf");
    }

    #[test]
    fn a_full_watch_drops_the_oldest_and_says_how_many() {
        let (watch, tab) = watch();
        for index in 0..MAX_EVENTS + 3 {
            watch.record(
                "Page.javascriptDialogOpening",
                Some(&tab),
                &json!({"type": "alert", "message": index.to_string()}),
            );
        }
        let events = watch.take();
        assert_eq!(events.len(), MAX_EVENTS + 1);
        assert_eq!(events[0].kind, SurfaceKind::Dropped);
        assert_eq!(events[0].detail, "3");
        assert_eq!(events[1].detail, "alert: 3");
    }

    #[test]
    fn following_another_tab_moves_the_watch() {
        let (watch, _) = watch();
        let next = TargetId::from("T9");
        watch.follow(&next);
        watch.record(
            "Page.javascriptDialogOpening",
            Some(&TargetId::from("T1")),
            &json!({"type": "alert", "message": "old"}),
        );
        watch.record(
            "Page.javascriptDialogOpening",
            Some(&next),
            &json!({"type": "alert", "message": "new"}),
        );
        let events = watch.take();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].detail, "alert: new");
    }
}
