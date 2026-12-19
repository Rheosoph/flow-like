//! Downloads a page in the main window starts: `<a download>` (widget frames included) and
//! responses the webview cannot display. WebKit cancels these unless the webview has a download
//! handler, and Tauri attaches one only while it builds a webview, so the main window is built
//! here instead of from the config.
//!
//! The webview needs a destination the moment a download starts, before anyone could be asked,
//! so each file is first saved to a private staging folder. Once it is complete the desktop asks
//! where to keep it, and on iOS the page offers it through the share sheet ("Save to Files").

use std::{
    collections::{HashMap, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::Serialize;
use tauri::{Manager, Webview, Wry, webview::DownloadEvent};

const MAIN_WINDOW: &str = "main";
const STAGING_DIR: &str = "downloads";
const FINISHED_EVENT: &str = "download:finished";

/// What `file-download-notifier.tsx` hears about a download.
#[derive(Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum DownloadOutcome {
    /// Kept where the person chose.
    #[cfg(desktop)]
    Saved { name: String, path: PathBuf },
    /// Complete in the staging folder, for the page to offer through the share sheet.
    #[cfg(mobile)]
    Staged { name: String, path: PathBuf },
    Failed { name: String },
}

/// macOS reports no path when a download finishes, so each staged path is kept until then.
#[derive(Default)]
struct Destinations(Mutex<HashMap<String, VecDeque<PathBuf>>>);

impl Destinations {
    fn started(&self, url: &str, destination: PathBuf) {
        if let Ok(mut pending) = self.0.lock() {
            pending
                .entry(url.to_owned())
                .or_default()
                .push_back(destination);
        }
    }

    fn finished(&self, url: &str) -> Option<PathBuf> {
        let mut pending = self.0.lock().ok()?;
        let queue = pending.get_mut(url)?;
        let destination = queue.pop_front();
        if queue.is_empty() {
            pending.remove(url);
        }
        destination
    }
}

/// Keeps Tauri from creating the main window, so [`create_main_window`] can.
pub(crate) fn defer_main_window(mut context: tauri::Context<Wry>) -> tauri::Context<Wry> {
    for window in context
        .config_mut()
        .app
        .windows
        .iter_mut()
        .filter(|window| window.label == MAIN_WINDOW)
    {
        window.create = false;
    }
    context
}

pub(crate) fn create_main_window(app: &tauri::App<Wry>) -> tauri::Result<()> {
    let Some(config) = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == MAIN_WINDOW)
        .cloned()
    else {
        return Ok(());
    };
    // Whatever a previous run left staged was never kept.
    if let Ok(root) = staging_root(app.handle())
        && let Err(error) = remove_dir(&root)
    {
        tracing::warn!(%error, root = %root.display(), "Could not clear staged downloads");
    }
    let destinations = Destinations::default();
    tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?
        .on_download(move |webview, event| on_download(&webview, &destinations, event))
        .build()?;
    Ok(())
}

fn on_download(
    webview: &Webview<Wry>,
    destinations: &Destinations,
    event: DownloadEvent<'_>,
) -> bool {
    match event {
        DownloadEvent::Requested { url, destination } => {
            let name = file_name(destination);
            match stage(webview.app_handle(), &name) {
                Ok(staged) => {
                    tracing::info!(webview = webview.label(), %name, "Staging a download");
                    destinations.started(url.as_str(), staged.clone());
                    *destination = staged;
                    true
                }
                Err(error) => {
                    tracing::warn!(%error, %name, "Could not stage a download");
                    report(webview, DownloadOutcome::Failed { name });
                    false
                }
            }
        }
        DownloadEvent::Finished { url, success, .. } => {
            let Some(staged) = destinations.finished(url.as_str()) else {
                return true;
            };
            let name = file_name(&staged);
            if success {
                deliver(webview, staged, name);
            } else {
                tracing::warn!(webview = webview.label(), %name, "A download failed");
                discard(&staged);
                report(webview, DownloadOutcome::Failed { name });
            }
            true
        }
        _ => true,
    }
}

#[cfg(desktop)]
fn deliver(webview: &Webview<Wry>, staged: PathBuf, name: String) {
    use tauri_plugin_dialog::DialogExt;

    let app = webview.app_handle();
    let mut dialog = app
        .dialog()
        .file()
        .set_file_name(&name)
        .set_parent(&webview.window());
    if let Ok(downloads) = app.path().download_dir() {
        dialog = dialog.set_directory(downloads);
    }
    let webview = webview.clone();
    dialog.save_file(move |chosen| {
        let Some(target) = chosen.and_then(|chosen| chosen.into_path().ok()) else {
            discard(&staged);
            return;
        };
        let outcome = match keep(&staged, &target) {
            Ok(()) => DownloadOutcome::Saved {
                name: file_name(&target),
                path: target,
            },
            Err(error) => {
                tracing::warn!(%error, target = %target.display(), "Could not save a download");
                DownloadOutcome::Failed { name }
            }
        };
        discard(&staged);
        report(&webview, outcome);
    });
}

#[cfg(mobile)]
fn deliver(webview: &Webview<Wry>, staged: PathBuf, name: String) {
    report(
        webview,
        DownloadOutcome::Staged {
            name,
            path: staged,
        },
    );
}

fn report(webview: &Webview<Wry>, outcome: DownloadOutcome) {
    crate::utils::emit_to_window(
        webview.app_handle(),
        webview.label(),
        FINISHED_EVENT,
        outcome,
    );
}

fn staging_root(app: &tauri::AppHandle<Wry>) -> tauri::Result<PathBuf> {
    Ok(app.path().app_cache_dir()?.join(STAGING_DIR))
}

/// A folder of its own per download, so the file keeps the name the page gave it.
fn stage(app: &tauri::AppHandle<Wry>, name: &str) -> flow_like_types::Result<PathBuf> {
    let folder = staging_root(app)?.join(flow_like_types::create_id());
    fs::create_dir_all(&folder)?;
    Ok(folder.join(name))
}

#[cfg(desktop)]
fn keep(staged: &Path, target: &Path) -> io::Result<()> {
    // A rename cannot cross volumes; a copy can.
    fs::rename(staged, target).or_else(|_| fs::copy(staged, target).map(|_| ()))
}

fn discard(staged: &Path) {
    if let Some(folder) = staged.parent()
        && let Err(error) = remove_dir(folder)
    {
        tracing::warn!(%error, folder = %folder.display(), "Could not remove a staged download");
    }
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "download".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_download_returns_its_own_destination() {
        let destinations = Destinations::default();
        destinations.started("blob:null/a", PathBuf::from("/d/part.step"));
        destinations.started("blob:null/a", PathBuf::from("/d/part (1).step"));
        destinations.started("blob:null/b", PathBuf::from("/d/other.stl"));

        assert_eq!(
            destinations.finished("blob:null/b"),
            Some(PathBuf::from("/d/other.stl"))
        );
        assert_eq!(
            destinations.finished("blob:null/a"),
            Some(PathBuf::from("/d/part.step"))
        );
        assert_eq!(
            destinations.finished("blob:null/a"),
            Some(PathBuf::from("/d/part (1).step"))
        );
        assert_eq!(destinations.finished("blob:null/a"), None);
        assert!(destinations.0.lock().unwrap().is_empty());
    }

    #[cfg(desktop)]
    #[test]
    fn keeping_a_staged_file_moves_it_and_discarding_drops_its_folder() {
        let root = std::env::temp_dir().join(format!(
            "flow-like-downloads-test-{}",
            flow_like_types::create_id()
        ));
        let folder = root.join("staging").join("id");
        fs::create_dir_all(&folder).unwrap();
        let staged = folder.join("part.step");
        fs::write(&staged, b"solid").unwrap();
        let target = root.join("part.step");
        fs::write(&target, b"older").unwrap();

        keep(&staged, &target).unwrap();
        discard(&staged);

        assert_eq!(fs::read(&target).unwrap(), b"solid");
        assert!(!folder.exists());
        assert!(root.join("staging").exists());
        remove_dir(&root).unwrap();
    }

    #[test]
    fn a_nameless_download_still_gets_a_file_name() {
        assert_eq!(file_name(Path::new("/d/part.step")), "part.step");
        assert_eq!(file_name(Path::new("/")), "download");
    }
}
