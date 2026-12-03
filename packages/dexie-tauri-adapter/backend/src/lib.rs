mod commands;
mod sql;
mod store;

use sql::SqlStore;
use std::path::PathBuf;
use store::BlobStore;
use tauri::{
    AppHandle, Manager, RunEvent, Runtime, WindowEvent,
    plugin::{Builder, TauriPlugin},
    webview::PageLoadEvent,
};

pub use commands::*;
pub use store::BlobRef;

/// Closes the SQLite connections a webview's previous document left open.
/// Without this every reload leaks one connection (two fds with the WAL) per
/// IndexedDB database until the process hits its open-file limit.
fn release_sql_connections<R: Runtime>(app: &AppHandle<R>, owner: &str) {
    let Some(store) = app.try_state::<SqlStore>() else {
        return;
    };
    let released = store.detach_owned_by(owner);
    if released.is_empty() {
        return;
    }
    tracing::debug!(
        "[idb-sql] closing {} connection(s) left by webview {owner:?}",
        released.len()
    );
    tauri::async_runtime::spawn_blocking(move || drop(released));
}

pub fn init<R: Runtime>(blob_dir: Option<PathBuf>, sql_dir: Option<PathBuf>) -> TauriPlugin<R> {
    Builder::new("flow-like-dexie-blob-offload")
        .invoke_handler(tauri::generate_handler![
            commands::blob_store,
            commands::blob_get,
            commands::blob_store_batch,
            commands::blob_get_batch,
            commands::blob_delete,
            commands::blob_configure,
            commands::blob_inc_refs,
            commands::blob_dec_refs,
            commands::sql_open,
            commands::sql_exec,
            commands::sql_close,
        ])
        .setup(move |app, _api| {
            let app_data = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| PathBuf::from("."));
            let dir = blob_dir.unwrap_or_else(|| app_data.join("blob_store"));
            let store = BlobStore::new(dir.clone());
            store.load_ref_counts_sync(&dir);
            app.manage(store);

            let sql_dir = sql_dir.unwrap_or_else(|| app_data.join("idb_sqlite"));
            app.manage(SqlStore::new(sql_dir));
            Ok(())
        })
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Started {
                release_sql_connections(webview.app_handle(), webview.label());
            }
        })
        .on_event(|app, event| match event {
            RunEvent::WindowEvent {
                label,
                event: WindowEvent::Destroyed,
                ..
            } => release_sql_connections(app, label),
            RunEvent::Exit => {
                tracing::debug!("flow-like-dexie-blob-offload plugin shutting down");
            }
            _ => {}
        })
        .build()
}
