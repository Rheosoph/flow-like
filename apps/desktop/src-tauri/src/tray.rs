use serde::{Deserialize, Serialize};
use std::time::Duration;

use flow_like_types::tokio::time::sleep;
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

use crate::functions::TauriFunctionError;
use crate::state::{TauriFlowLikeState, TauriSettingsState, TauriTrayState};

const TRAY_ID: &str = "flow_like_tray";

const MENU_OPEN: &str = "tray_open";
const MENU_STOP_RECORDING: &str = "tray_stop_recording";
const MENU_STOP_ALL_RUNS: &str = "tray_stop_all_runs";
const MENU_VIEW_FAILURES: &str = "tray_view_failures";
const MENU_UPDATE: &str = "tray_update";
const MENU_NEW_FLOW: &str = "tray_new_flow";
const MENU_OPEN_RECENT: &str = "tray_open_recent";
const MENU_SEARCH_FLOWS: &str = "tray_search_flows";
const MENU_OPEN_NOTIFICATIONS: &str = "tray_open_notifications";
const MENU_ACCOUNT: &str = "tray_account";
const MENU_OPEN_LOGS: &str = "tray_open_logs";
const MENU_REPORT_ISSUE: &str = "tray_report_issue";
const MENU_LOCK_DEVICES: &str = "tray_lock_devices";
const MENU_BOT_NOTCH: &str = "tray_bot_notch";
const MENU_QUIT: &str = "tray_quit";

const RUN_MENU_PREFIX: &str = "tray_run:";

/// Native menus cannot scroll gracefully; keep the run list short.
const MAX_RUN_ROWS: usize = 5;
const STALLED_THRESHOLD_MS: u64 = 60_000;

#[derive(Debug, Clone)]
pub struct TrayRun {
    pub run_id: String,
    pub app_id: Option<String>,
    pub board_id: String,
    pub node_id: String,
    pub elapsed_ms: Option<u64>,
    pub board_name: Option<String>,
    pub event_name: Option<String>,
    pub event_type: Option<String>,
    /// Timestamp (ms since epoch) of the last node update
    pub last_node_update_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraySyncStatus {
    pub status: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrayFailure {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TrayUpdateState {
    pub available: bool,
}

#[derive(Debug, Clone)]
pub struct TrayData {
    pub active_runs: Vec<TrayRun>,
    pub unread_count: u64,
    pub sync_status: TraySyncStatus,
    pub update_state: TrayUpdateState,
    pub background_failures: Vec<TrayFailure>,
    pub signed_in: bool,
    /// Devices whose keys the app holds for model access, local ports or transfers.
    pub unlocked_devices: usize,
    pub bot_notch_enabled: bool,
}

impl Default for TrayData {
    fn default() -> Self {
        Self {
            active_runs: Vec::new(),
            unread_count: 0,
            sync_status: TraySyncStatus {
                status: "Unknown".to_string(),
                detail: None,
            },
            update_state: TrayUpdateState::default(),
            background_failures: Vec::new(),
            signed_in: false,
            unlocked_devices: 0,
            bot_notch_enabled: crate::settings::BotNotchSettings::default().enabled,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TrayUpdate {
    pub unread_count: Option<u64>,
    pub sync_status: Option<TraySyncStatus>,
    pub update_state: Option<TrayUpdateState>,
    pub background_failures: Option<Vec<TrayFailure>>,
    pub signed_in: Option<bool>,
}

/// Menu rows and labels that are not retained as item handles. When these
/// change the menu must be rebuilt via `set_menu` (which dismisses an open
/// menu on macOS — acceptable for rare, discrete transitions). Everything
/// else is updated in place on retained item handles.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TrayMenuSignature {
    recording: bool,
    run_ids: Vec<String>,
    has_failures: bool,
    sync_degraded: bool,
    update_available: bool,
    devices_unlocked: bool,
}

struct TrayMenuHandles {
    signature: TrayMenuSignature,
    run_items: Vec<(String, MenuItem<Wry>, String)>,
    failures_item: Option<(MenuItem<Wry>, String)>,
    sync_item: Option<(MenuItem<Wry>, String)>,
    lock_devices_item: Option<(MenuItem<Wry>, String)>,
    bot_notch_item: CheckMenuItem<Wry>,
    notifications_item: (MenuItem<Wry>, String),
    account_item: (MenuItem<Wry>, String),
}

#[derive(Default)]
pub struct TrayRuntimeState {
    pub tray: Option<tauri::tray::TrayIcon>,
    pub data: TrayData,
    pub recording: bool,
    handles: Option<TrayMenuHandles>,
}

pub fn init_tray(app_handle: &AppHandle) -> tauri::Result<()> {
    let data = TrayData::default();
    let signature = menu_signature(&data, false);
    let (menu, handles) = build_tray_menu(app_handle, &data, false, signature)?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip("Flow-Like")
        .on_menu_event(|app: &AppHandle, event: MenuEvent| {
            handle_menu_event(app, event.id().as_ref());
        })
        .on_tray_icon_event(|tray: &tauri::tray::TrayIcon, event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Down,
                ..
            } = event
            {
                let app = tray.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    let is_recording = if let Some(state) = app.try_state::<TauriTrayState>() {
                        state.0.lock().await.recording
                    } else {
                        false
                    };

                    if is_recording {
                        stop_recording_from_tray(&app).await;
                    } else if let Some(main) = app.get_webview_window("main") {
                        let _ = main.show();
                        let _ = main.set_focus();
                    }
                });
            }
        });

    if let Some(icon) = app_handle.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let tray = builder.build(app_handle)?;

    if let Some(state) = app_handle.try_state::<TauriTrayState>() {
        let mut guard = state.0.blocking_lock();
        guard.tray = Some(tray);
        guard.data = data;
        guard.handles = Some(handles);
    }

    Ok(())
}

fn generate_stop_icon() -> Vec<u8> {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    let center = SIZE / 2;
    let radius = (SIZE / 2 - 1) as f64;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f64 - center as f64;
            let dy = y as f64 - center as f64;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * SIZE + x) * 4;

            if dist <= radius {
                // Red circle
                rgba[idx] = 220; // R
                rgba[idx + 1] = 50; // G
                rgba[idx + 2] = 50; // B
                // Anti-alias the edge
                let alpha = if dist > radius - 1.0 {
                    ((radius - dist).max(0.0) * 255.0) as u8
                } else {
                    255
                };
                rgba[idx + 3] = alpha;

                // White square in center (stop icon)
                let sq = (SIZE as f64 * 0.22) as usize;
                if x >= center - sq && x <= center + sq && y >= center - sq && y <= center + sq {
                    rgba[idx] = 255;
                    rgba[idx + 1] = 255;
                    rgba[idx + 2] = 255;
                    rgba[idx + 3] = alpha;
                }
            }
        }
    }
    rgba
}

pub async fn set_recording_tray_icon(app_handle: &AppHandle) {
    let Some(state) = app_handle.try_state::<TauriTrayState>() else {
        return;
    };
    let mut guard = state.0.lock().await;
    guard.recording = true;

    if let Some(ref tray) = guard.tray {
        let rgba = generate_stop_icon();
        let icon = tauri::image::Image::new_owned(rgba, 32, 32);
        let _ = tray.set_icon(Some(icon));
        let _ = tray.set_tooltip(Some("Flow-Like — Recording (click to stop)"));
        // Let left clicks reach the click handler (stop recording) instead of
        // opening the menu; macOS/Windows otherwise swallow the click event.
        let _ = tray.set_show_menu_on_left_click(false);
    }

    let _ = apply_tray_menu(app_handle, &mut guard);
}

pub async fn restore_tray_icon(app_handle: &AppHandle) {
    let Some(state) = app_handle.try_state::<TauriTrayState>() else {
        return;
    };
    let mut guard = state.0.lock().await;
    guard.recording = false;

    if let Some(ref tray) = guard.tray {
        if let Some(icon) = app_handle.default_window_icon() {
            let _ = tray.set_icon(Some(icon.clone()));
        }
        let _ = tray.set_tooltip(Some("Flow-Like"));
        let _ = tray.set_show_menu_on_left_click(true);
    }

    let _ = apply_tray_menu(app_handle, &mut guard);
}

async fn stop_recording_from_tray(app: &AppHandle) {
    if let Err(error) = crate::functions::recording::stop_recording(app.clone()).await {
        tracing::warn!("Could not stop recording: {:?}", error);
    }
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.show();
        let _ = main.unminimize();
        let _ = main.set_focus();
    }
}

pub fn spawn_tray_refresh(app_handle: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            if let Ok(runs) = fetch_active_runs(&app_handle).await {
                let _ = update_tray_data(&app_handle, move |data| {
                    data.active_runs = runs;
                })
                .await;
            }
            sleep(Duration::from_secs(5)).await;
        }
    });
}

async fn fetch_active_runs(app_handle: &AppHandle) -> anyhow::Result<Vec<TrayRun>> {
    let state = TauriFlowLikeState::construct(app_handle).await?;
    let runs = state.list_runs()?;
    let mut active: Vec<TrayRun> = runs
        .into_iter()
        .map(|(run_id, run)| TrayRun {
            run_id,
            app_id: run.app_id.as_ref().map(|s| s.to_string()),
            board_id: run.board_id.to_string(),
            node_id: run.node_id.to_string(),
            elapsed_ms: Some(run.elapsed().as_millis() as u64),
            board_name: run.board_name.as_ref().map(|s| s.to_string()),
            event_name: run.event_name.as_ref().map(|s| s.to_string()),
            event_type: run.event_type.as_ref().map(|s| s.to_string()),
            last_node_update_ms: run.get_last_node_update_ms(),
        })
        .collect();
    // DashMap iteration order is unstable; sort so identical run sets
    // produce identical signatures.
    active.sort_by(|a, b| a.run_id.cmp(&b.run_id));
    Ok(active)
}

#[tauri::command(async)]
pub async fn tray_update_state(
    app_handle: AppHandle,
    update: TrayUpdate,
) -> Result<(), TauriFunctionError> {
    update_tray_data(&app_handle, move |data| {
        if let Some(unread_count) = update.unread_count {
            data.unread_count = unread_count;
        }
        if let Some(sync_status) = update.sync_status {
            data.sync_status = sync_status;
        }
        if let Some(update_state) = update.update_state {
            data.update_state = update_state;
        }
        if let Some(background_failures) = update.background_failures {
            data.background_failures = background_failures;
        }
        if let Some(signed_in) = update.signed_in {
            data.signed_in = signed_in;
        }
    })
    .await
    .map_err(|err| TauriFunctionError::new(&err.to_string()))?;

    Ok(())
}

/// The bot notch was switched on or off; the menu shows its state.
pub fn show_bot_notch(app_handle: &AppHandle, enabled: bool) {
    let app_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let _ = update_tray_data(&app_handle, move |data| {
            data.bot_notch_enabled = enabled;
        })
        .await;
    });
}

/// The device keys the app holds changed; the menu offers "Lock All Devices" while there are any.
pub fn show_device_keys(app_handle: &AppHandle, unlocked: usize) {
    let app_handle = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let _ = update_tray_data(&app_handle, move |data| {
            data.unlocked_devices = unlocked;
        })
        .await;
    });
}

async fn update_tray_data<F>(app_handle: &AppHandle, updater: F) -> tauri::Result<()>
where
    F: FnOnce(&mut TrayData),
{
    let Some(state) = app_handle.try_state::<TauriTrayState>() else {
        return Ok(());
    };

    let mut guard = state.0.lock().await;
    updater(&mut guard.data);
    apply_tray_menu(app_handle, &mut guard)
}

/// Reconcile the native menu with `runtime.data`. Structural changes rebuild
/// the menu; label-only changes mutate retained handles in place so an open
/// menu is never dismissed (see muda#129/#173 — `set_menu` closes it).
fn apply_tray_menu(app_handle: &AppHandle, runtime: &mut TrayRuntimeState) -> tauri::Result<()> {
    let Some(tray) = runtime.tray.clone() else {
        return Ok(());
    };

    let signature = menu_signature(&runtime.data, runtime.recording);
    let structure_unchanged = runtime
        .handles
        .as_ref()
        .is_some_and(|handles| handles.signature == signature);

    if structure_unchanged {
        if let Some(handles) = runtime.handles.as_mut() {
            update_dynamic_labels(handles, &runtime.data);
        }
    } else {
        let (menu, handles) =
            build_tray_menu(app_handle, &runtime.data, runtime.recording, signature)?;
        tray.set_menu(Some(menu))?;
        runtime.handles = Some(handles);
    }

    Ok(())
}

fn menu_signature(data: &TrayData, recording: bool) -> TrayMenuSignature {
    TrayMenuSignature {
        recording,
        run_ids: data
            .active_runs
            .iter()
            .take(MAX_RUN_ROWS)
            .map(|run| run.run_id.clone())
            .collect(),
        has_failures: !data.background_failures.is_empty(),
        sync_degraded: sync_degraded(data),
        update_available: data.update_state.available,
        devices_unlocked: data.unlocked_devices > 0,
    }
}

fn sync_degraded(data: &TrayData) -> bool {
    data.sync_status.status != "Online" && data.sync_status.status != "Unknown"
}

fn current_time_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_elapsed(ms: u64) -> String {
    let mins = ms / 60_000;
    if mins == 0 {
        "<1m".to_string()
    } else if mins < 60 {
        format!("{}m", mins)
    } else {
        format!("{}h {:02}m", mins / 60, mins % 60)
    }
}

fn run_label(run: &TrayRun, now_ms: u64) -> String {
    let name = run
        .event_name
        .as_deref()
        .or(run.board_name.as_deref())
        .unwrap_or(&run.board_id);

    let type_suffix = run
        .event_type
        .as_deref()
        .map(|t| format!(" [{}]", t))
        .unwrap_or_default();

    let stalled = run.last_node_update_ms > 0
        && now_ms.saturating_sub(run.last_node_update_ms) >= STALLED_THRESHOLD_MS;
    let state = if stalled { " — stalled" } else { "" };

    match run.elapsed_ms.map(format_elapsed) {
        Some(elapsed) => format!("{}{} · {}{}", name, type_suffix, elapsed, state),
        None => format!("{}{}{}", name, type_suffix, state),
    }
}

fn notifications_label(data: &TrayData) -> String {
    if data.unread_count > 0 {
        format!("Notifications ({})…", data.unread_count)
    } else {
        "Notifications…".to_string()
    }
}

fn account_label(data: &TrayData) -> String {
    if data.signed_in {
        "Account…".to_string()
    } else {
        "Sign In…".to_string()
    }
}

fn failures_label(data: &TrayData) -> String {
    let count = data.background_failures.len();
    if count == 1 {
        "1 Background Task Failed — View Logs".to_string()
    } else {
        format!("{} Background Tasks Failed — View Logs", count)
    }
}

fn sync_label(data: &TrayData) -> String {
    match data.sync_status.detail.as_deref() {
        Some(detail) => format!("Sync: {} — {}", data.sync_status.status, detail),
        None => format!("Sync: {}", data.sync_status.status),
    }
}

fn lock_devices_label(data: &TrayData) -> String {
    format!("Lock All Devices ({} unlocked)", data.unlocked_devices)
}

fn update_dynamic_labels(handles: &mut TrayMenuHandles, data: &TrayData) {
    let now_ms = current_time_ms();

    let _ = handles.bot_notch_item.set_checked(data.bot_notch_enabled);

    if let Some((item, last_label)) = handles.lock_devices_item.as_mut() {
        let label = lock_devices_label(data);
        if &label != last_label {
            let _ = item.set_text(&label);
            *last_label = label;
        }
    }

    for (run_id, item, last_label) in handles.run_items.iter_mut() {
        if let Some(run) = data.active_runs.iter().find(|r| &r.run_id == run_id) {
            let label = run_label(run, now_ms);
            if &label != last_label {
                let _ = item.set_text(&label);
                *last_label = label;
            }
        }
    }

    if let Some((item, last_label)) = handles.failures_item.as_mut() {
        let label = failures_label(data);
        if &label != last_label {
            let _ = item.set_text(&label);
            *last_label = label;
        }
    }

    if let Some((item, last_label)) = handles.sync_item.as_mut() {
        let label = sync_label(data);
        if &label != last_label {
            let _ = item.set_text(&label);
            *last_label = label;
        }
    }

    let (item, last_label) = &mut handles.notifications_item;
    let label = notifications_label(data);
    if &label != last_label {
        let _ = item.set_text(&label);
        *last_label = label;
    }

    let (item, last_label) = &mut handles.account_item;
    let label = account_label(data);
    if &label != last_label {
        let _ = item.set_text(&label);
        *last_label = label;
    }
}

fn build_tray_menu(
    app_handle: &AppHandle,
    data: &TrayData,
    recording: bool,
    signature: TrayMenuSignature,
) -> tauri::Result<(Menu<Wry>, TrayMenuHandles)> {
    let now_ms = current_time_ms();
    let mut items: Vec<Box<dyn IsMenuItem<Wry>>> = Vec::new();

    items.push(Box::new(MenuItem::with_id(
        app_handle,
        MENU_OPEN,
        "Open Flow-Like",
        true,
        None::<&str>,
    )?));
    items.push(Box::new(PredefinedMenuItem::separator(app_handle)?));

    if recording {
        items.push(Box::new(MenuItem::with_id(
            app_handle,
            MENU_STOP_RECORDING,
            "● Recording — Stop",
            true,
            None::<&str>,
        )?));
    }

    let mut run_items = Vec::new();
    for run in data.active_runs.iter().take(MAX_RUN_ROWS) {
        let label = run_label(run, now_ms);
        let item = MenuItem::with_id(
            app_handle,
            format!("{}{}", RUN_MENU_PREFIX, run.run_id),
            &label,
            true,
            None::<&str>,
        )?;
        items.push(Box::new(item.clone()));
        run_items.push((run.run_id.clone(), item, label));
    }
    if !data.active_runs.is_empty() {
        items.push(Box::new(MenuItem::with_id(
            app_handle,
            MENU_STOP_ALL_RUNS,
            "Stop All Runs",
            true,
            None::<&str>,
        )?));
    }

    let failures_item = if data.background_failures.is_empty() {
        None
    } else {
        let label = failures_label(data);
        let item = MenuItem::with_id(app_handle, MENU_VIEW_FAILURES, &label, true, None::<&str>)?;
        items.push(Box::new(item.clone()));
        Some((item, label))
    };

    let sync_item = if signature.sync_degraded {
        let label = sync_label(data);
        let item = MenuItem::new(app_handle, &label, false, None::<&str>)?;
        items.push(Box::new(item.clone()));
        Some((item, label))
    } else {
        None
    };

    let lock_devices_item = if signature.devices_unlocked {
        let label = lock_devices_label(data);
        let item = MenuItem::with_id(app_handle, MENU_LOCK_DEVICES, &label, true, None::<&str>)?;
        items.push(Box::new(item.clone()));
        Some((item, label))
    } else {
        None
    };

    let update_label = if data.update_state.available {
        "Update Available — Install…"
    } else {
        "Check for Updates…"
    };
    items.push(Box::new(MenuItem::with_id(
        app_handle,
        MENU_UPDATE,
        update_label,
        true,
        None::<&str>,
    )?));
    items.push(Box::new(PredefinedMenuItem::separator(app_handle)?));

    items.push(Box::new(MenuItem::with_id(
        app_handle,
        MENU_NEW_FLOW,
        "New Flow",
        true,
        None::<&str>,
    )?));
    items.push(Box::new(MenuItem::with_id(
        app_handle,
        MENU_SEARCH_FLOWS,
        "Search Flows…",
        true,
        None::<&str>,
    )?));
    items.push(Box::new(MenuItem::with_id(
        app_handle,
        MENU_OPEN_RECENT,
        "Open Recent",
        true,
        None::<&str>,
    )?));
    items.push(Box::new(PredefinedMenuItem::separator(app_handle)?));

    let notifications_text = notifications_label(data);
    let notifications_item = MenuItem::with_id(
        app_handle,
        MENU_OPEN_NOTIFICATIONS,
        &notifications_text,
        true,
        None::<&str>,
    )?;
    items.push(Box::new(notifications_item.clone()));

    let account_text = account_label(data);
    let account_item =
        MenuItem::with_id(app_handle, MENU_ACCOUNT, &account_text, true, None::<&str>)?;
    items.push(Box::new(account_item.clone()));

    let bot_notch_item = CheckMenuItem::with_id(
        app_handle,
        MENU_BOT_NOTCH,
        "Bot notch",
        true,
        data.bot_notch_enabled,
        None::<&str>,
    )?;
    items.push(Box::new(bot_notch_item.clone()));
    items.push(Box::new(MenuItem::with_id(
        app_handle,
        MENU_OPEN_LOGS,
        "Open Logs",
        true,
        None::<&str>,
    )?));
    items.push(Box::new(MenuItem::with_id(
        app_handle,
        MENU_REPORT_ISSUE,
        "Report Issue…",
        true,
        None::<&str>,
    )?));
    items.push(Box::new(PredefinedMenuItem::separator(app_handle)?));
    items.push(Box::new(MenuItem::with_id(
        app_handle,
        MENU_QUIT,
        "Quit Flow-Like",
        true,
        None::<&str>,
    )?));

    let refs: Vec<&dyn IsMenuItem<Wry>> = items.iter().map(|item| item.as_ref()).collect();
    let menu = Menu::with_items(app_handle, &refs)?;

    Ok((
        menu,
        TrayMenuHandles {
            signature,
            run_items,
            failures_item,
            sync_item,
            lock_devices_item,
            bot_notch_item,
            notifications_item: (notifications_item, notifications_text),
            account_item: (account_item, account_text),
        },
    ))
}

fn handle_menu_event(app_handle: &AppHandle, id: &str) {
    if let Some(run_id) = id.strip_prefix(RUN_MENU_PREFIX) {
        open_run(app_handle, run_id.to_string());
        return;
    }

    match id {
        MENU_OPEN => {
            open_main_window(app_handle);
        }
        MENU_STOP_RECORDING => {
            let app = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                stop_recording_from_tray(&app).await;
            });
        }
        MENU_STOP_ALL_RUNS => {
            let app = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                if let Ok(state) = TauriFlowLikeState::construct(&app).await
                    && let Ok(runs) = state.list_runs()
                {
                    for (run_id, _) in runs {
                        let _ = state.remove_and_cancel_run(&run_id);
                    }
                }
            });
        }
        MENU_LOCK_DEVICES => {
            let app = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                crate::device_tunnels::lock_all_devices(&app).await;
            });
        }
        MENU_BOT_NOTCH => {
            let app = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                let enabled = crate::bot_notch::is_enabled(&app).await;
                if let Err(error) = crate::bot_notch::set_enabled(&app, !enabled).await {
                    tracing::warn!(%error, "Bot notch: the tray toggle failed");
                    show_bot_notch(&app, enabled);
                }
            });
        }
        MENU_OPEN_NOTIFICATIONS => {
            open_route(app_handle, "/notifications");
        }
        MENU_NEW_FLOW => {
            crate::utils::emit_to_ui(app_handle, "tray:open-quick-create", "new-flow");
            open_main_window(app_handle);
        }
        MENU_OPEN_RECENT => {
            open_route(app_handle, "/library/config/flows");
        }
        MENU_SEARCH_FLOWS => {
            crate::utils::emit_to_ui(app_handle, "tray:open-spotlight", "search-flows");
            open_main_window(app_handle);
        }
        MENU_UPDATE => {
            open_main_window(app_handle);
            crate::utils::emit_to_ui(app_handle, "tray:update-requested", ());
        }
        MENU_VIEW_FAILURES | MENU_OPEN_LOGS => {
            let app_handle = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                if let Ok(settings) = TauriSettingsState::construct(&app_handle).await {
                    let settings = settings.lock().await;
                    let _ = app_handle.opener().open_path(
                        settings.logs_dir.to_string_lossy().to_string(),
                        None::<&str>,
                    );
                }
            });
        }
        MENU_ACCOUNT => {
            open_route(app_handle, "/account");
        }
        MENU_REPORT_ISSUE => {
            let _ = app_handle.opener().open_url(
                "https://github.com/Rheosoph/flow-like/issues/new",
                None::<&str>,
            );
        }
        MENU_QUIT => {
            app_handle.exit(0);
        }
        _ => {}
    }
}

fn open_run(app_handle: &AppHandle, run_id: String) {
    let app = app_handle.clone();
    tauri::async_runtime::spawn(async move {
        let route = {
            let Some(state) = app.try_state::<TauriTrayState>() else {
                return;
            };
            let guard = state.0.lock().await;
            guard
                .data
                .active_runs
                .iter()
                .find(|run| run.run_id == run_id)
                .and_then(|run| {
                    run.app_id.as_ref().map(|app_id| {
                        format!(
                            "/flow?id={}&app={}&node={}",
                            run.board_id, app_id, run.node_id
                        )
                    })
                })
        };

        match route {
            Some(route) => open_route(&app, &route),
            None => open_main_window(&app),
        }
    });
}

#[cfg(target_os = "macos")]
fn main_window_shown(app_handle: &AppHandle) -> bool {
    app_handle.get_webview_window("main").is_some_and(|main| {
        main.is_visible().unwrap_or(false) && !main.is_minimized().unwrap_or(false)
    })
}

pub(crate) fn open_main_window(app_handle: &AppHandle) {
    if let Some(main) = app_handle.get_webview_window("main") {
        let _ = main.show();
        let _ = main.unminimize();
        let _ = main.set_focus();
    }
}

fn open_route(app_handle: &AppHandle, route: &str) {
    open_main_window(app_handle);
    crate::utils::emit_to_ui(app_handle, "tray:navigate", route.to_string());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAction {
    Hide,
    Close,
}

fn close_action(keep_bots_running: bool, hosted_bots: usize, reachable: bool) -> CloseAction {
    if reachable && keep_bots_running && hosted_bots > 0 {
        CloseAction::Hide
    } else {
        CloseAction::Close
    }
}

/// A hidden window is brought back from the Dock on macOS and from the tray icon elsewhere.
fn reachable_when_hidden(app_handle: &AppHandle) -> bool {
    cfg!(target_os = "macos") || app_handle.tray_by_id(TRAY_ID).is_some()
}

/// Own local bots plus the account bots this desktop last reported; a bot in both only
/// raises the sum, which is enough for "at least one".
async fn hosted_bot_count(app_handle: &AppHandle) -> usize {
    let account = app_handle
        .try_state::<crate::bot_host::AccountHost>()
        .map_or(0, |host| host.hosted_bot_count());
    account + local_bot_count(app_handle).await
}

async fn local_bot_count(app_handle: &AppHandle) -> usize {
    let Some(bots) = app_handle.try_state::<crate::functions::local_bots::LocalBots>() else {
        return 0;
    };
    match crate::functions::local_bots::on_store(&bots, |store| store.list_bots()).await {
        Ok(list) => list.iter().filter(|bot| bot.system.is_none()).count(),
        Err(error) => {
            tracing::warn!(%error, "Keep-alive: counting the bots of this device failed");
            0
        }
    }
}

/// Holds back the close of the main window; the window is then hidden or destroyed once the
/// settings and the bot count are known.
pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    let tauri::WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    if window.label() != "main" {
        return;
    }
    api.prevent_close();
    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        let app = window.app_handle().clone();
        let keep = match TauriSettingsState::construct(&app).await {
            Ok(settings) => settings.lock().await.background.keep_bots_running,
            Err(_) => false,
        };
        let hosted = if keep {
            hosted_bot_count(&app).await
        } else {
            0
        };
        match close_action(keep, hosted, reachable_when_hidden(&app)) {
            CloseAction::Hide => {
                if let Err(error) = hide_window(&window).await {
                    tracing::warn!(%error, "Keep-alive: hiding the main window failed; closing it");
                    let _ = window.destroy();
                    return;
                }
                announce_keep_alive(&app).await;
            }
            CloseAction::Close => {
                let _ = window.destroy();
            }
        }
    });
}

#[cfg(target_os = "macos")]
async fn hide_window(window: &tauri::Window) -> tauri::Result<()> {
    crate::fullscreen_hide::hide(window).await
}

#[cfg(not(target_os = "macos"))]
async fn hide_window(window: &tauri::Window) -> tauri::Result<()> {
    window.hide()
}

async fn announce_keep_alive(app_handle: &AppHandle) {
    let Ok(settings) = TauriSettingsState::construct(app_handle).await else {
        return;
    };
    {
        let mut settings = settings.lock().await;
        if settings.background.notice_shown {
            return;
        }
        settings.background.notice_shown = true;
        crate::settings::Settings::serialize(&mut settings);
    }
    let shown = app_handle
        .notification()
        .builder()
        .title("Flow-Like is still running")
        .body("Your bots keep answering. Quit Flow-Like from its tray icon to stop them.")
        .show();
    if let Err(error) = shown {
        tracing::warn!(%error, "Keep-alive: the first-hide notice could not be shown");
    }
}

#[cfg(target_os = "macos")]
pub fn on_run_event(app_handle: &AppHandle, event: &tauri::RunEvent) {
    if matches!(event, tauri::RunEvent::Reopen { .. }) && !main_window_shown(app_handle) {
        open_main_window(app_handle);
    }
}

async fn settings_state(
    app_handle: &AppHandle,
) -> Result<
    std::sync::Arc<flow_like_types::sync::Mutex<crate::settings::Settings>>,
    TauriFunctionError,
> {
    TauriSettingsState::construct(app_handle)
        .await
        .map_err(|e| TauriFunctionError::new(&format!("Settings state not found: {e}")))
}

#[tauri::command(async)]
pub async fn get_keep_bots_running(app_handle: AppHandle) -> Result<bool, TauriFunctionError> {
    let settings = settings_state(&app_handle).await?;
    Ok(settings.lock().await.background.keep_bots_running)
}

#[tauri::command(async)]
pub async fn set_keep_bots_running(
    app_handle: AppHandle,
    enabled: bool,
) -> Result<bool, TauriFunctionError> {
    let settings = settings_state(&app_handle).await?;
    let mut settings = settings.lock().await;
    settings.background.keep_bots_running = enabled;
    crate::settings::Settings::serialize(&mut settings);
    Ok(enabled)
}

/// The argument a start at login carries: the app comes up in the tray, without its window.
const HIDDEN_ARG: &str = "--hidden";
const FLOWPILOT_E2E_CLI_ARG: &str = "--flowpilot-e2e-cli";

/// A LaunchAgent on macOS, the `Run` key on Windows, an XDG autostart entry on Linux.
pub(crate) fn autostart_plugin() -> tauri::plugin::TauriPlugin<Wry> {
    tauri_plugin_autostart::Builder::new()
        .arg(HIDDEN_ARG)
        .build()
}

fn launched_hidden<S: AsRef<std::ffi::OsStr>>(mut args: impl Iterator<Item = S>) -> bool {
    args.any(|arg| arg.as_ref() == HIDDEN_ARG)
}

fn hide_main_window(windows: &mut [tauri::utils::config::WindowConfig]) {
    for window in windows.iter_mut().filter(|window| window.label == "main") {
        window.visible = false;
        window.focus = false;
    }
}

/// A start at login creates the main window hidden, so no window flashes up at login.
pub(crate) fn prepare_start(mut context: tauri::Context<Wry>) -> tauri::Context<Wry> {
    if launched_hidden(std::env::args_os()) {
        hide_main_window(&mut context.config_mut().app.windows);
    }
    context
}

/// Outside macOS a hidden window comes back only through the tray icon; without one it shows.
pub(crate) fn reveal_unreachable_hidden_start(app_handle: &AppHandle) {
    if launched_hidden(std::env::args_os()) && !reachable_when_hidden(app_handle) {
        tracing::warn!("Started hidden without a tray icon; showing the main window");
        open_main_window(app_handle);
    }
}

/// Opening the app while it runs shows its window, unless the second start is itself a start at
/// login or the FlowPilot E2E runner.
pub(crate) fn second_start_shows_window(args: &[String]) -> bool {
    !launched_hidden(args.iter()) && !args.iter().any(|arg| arg == FLOWPILOT_E2E_CLI_ARG)
}

/// Drops the start-at-login argument so a restart the person asked for comes back with its window.
pub(crate) fn without_hidden_start(args: &mut Vec<std::ffi::OsString>) -> bool {
    let before = args.len();
    args.retain(|arg| arg != HIDDEN_ARG);
    args.len() != before
}

fn start_at_login_offer_due(offered: bool, enabled: bool) -> bool {
    !offered && !enabled
}

fn autostart(
    app_handle: &AppHandle,
) -> Result<tauri::State<'_, tauri_plugin_autostart::AutoLaunchManager>, TauriFunctionError> {
    app_handle
        .try_state::<tauri_plugin_autostart::AutoLaunchManager>()
        .ok_or_else(|| {
            TauriFunctionError::new(
                "Start at login is unavailable: the autostart plugin did not start",
            )
        })
}

/// Read from the operating system each time: the person can remove the login item there.
fn start_at_login(app_handle: &AppHandle) -> Result<bool, TauriFunctionError> {
    autostart(app_handle)?.is_enabled().map_err(|error| {
        TauriFunctionError::new(&format!(
            "Reading whether Flow-Like starts at login failed: {error}"
        ))
    })
}

/// Records that the person saw the offer or decided themselves; answers whether that had happened.
async fn note_start_at_login_offered(app_handle: &AppHandle) -> Result<bool, TauriFunctionError> {
    let settings = settings_state(app_handle).await?;
    let mut settings = settings.lock().await;
    let offered = settings.background.start_at_login_offered;
    if !offered {
        settings.background.start_at_login_offered = true;
        crate::settings::Settings::serialize(&mut settings);
    }
    Ok(offered)
}

#[tauri::command(async)]
pub async fn get_start_at_login(app_handle: AppHandle) -> Result<bool, TauriFunctionError> {
    start_at_login(&app_handle)
}

/// Turns the login item on or off and answers the operating system's state afterwards.
#[tauri::command(async)]
pub async fn set_start_at_login(
    app_handle: AppHandle,
    enabled: bool,
) -> Result<bool, TauriFunctionError> {
    let autostart = autostart(&app_handle)?;
    let changed = if enabled {
        autostart.enable()
    } else {
        autostart.disable()
    };
    changed.map_err(|error| {
        TauriFunctionError::new(&format!(
            "Setting start at login to {enabled} failed: {error}"
        ))
    })?;
    note_start_at_login_offered(&app_handle).await?;
    start_at_login(&app_handle)
}

/// True once: the first time a bot on this computer gets a task while the app does not start at
/// login. Every later call answers false.
#[tauri::command(async)]
pub async fn claim_start_at_login_offer(app_handle: AppHandle) -> Result<bool, TauriFunctionError> {
    let enabled = start_at_login(&app_handle)?;
    let offered = note_start_at_login_offered(&app_handle).await?;
    Ok(start_at_login_offer_due(offered, enabled))
}

#[cfg(test)]
mod keep_alive_tests {
    use super::{CloseAction, close_action};

    #[test]
    fn hides_only_with_setting_bots_and_a_way_back() {
        assert_eq!(close_action(true, 1, true), CloseAction::Hide);
        assert_eq!(close_action(true, 3, true), CloseAction::Hide);
        assert_eq!(close_action(false, 1, true), CloseAction::Close);
        assert_eq!(close_action(true, 0, true), CloseAction::Close);
        assert_eq!(close_action(true, 1, false), CloseAction::Close);
        assert_eq!(close_action(false, 0, false), CloseAction::Close);
    }
}

#[cfg(test)]
mod start_at_login_tests {
    use super::{
        hide_main_window, launched_hidden, second_start_shows_window, start_at_login_offer_due,
        without_hidden_start,
    };
    use crate::settings::BackgroundSettings;
    use std::ffi::OsString;
    use tauri::utils::config::WindowConfig;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn only_the_hidden_argument_starts_hidden() {
        assert!(launched_hidden(
            args(&["/Applications/Flow Like.app", "--hidden"]).iter()
        ));
        assert!(!launched_hidden(
            args(&["/Applications/Flow Like.app"]).iter()
        ));
        assert!(!launched_hidden(
            args(&["flow-like", "--hidden-thing", "hidden"]).iter()
        ));
    }

    #[test]
    fn a_hidden_start_creates_only_the_main_window_hidden_and_unfocused() {
        let mut windows = vec![
            WindowConfig {
                label: "main".into(),
                ..Default::default()
            },
            WindowConfig {
                label: "window-1".into(),
                ..Default::default()
            },
        ];
        hide_main_window(&mut windows);
        assert!(!windows[0].visible);
        assert!(!windows[0].focus);
        assert!(windows[1].visible);
        assert!(windows[1].focus);
    }

    #[test]
    fn a_second_start_shows_the_window_unless_it_is_hidden_or_the_e2e_runner() {
        assert!(second_start_shows_window(&args(&["flow-like"])));
        assert!(second_start_shows_window(&args(&[
            "flow-like",
            "flow-like://open"
        ])));
        assert!(!second_start_shows_window(&args(&[
            "flow-like",
            "--hidden"
        ])));
        assert!(!second_start_shows_window(&args(&[
            "flow-like",
            "--flowpilot-e2e-cli"
        ])));
    }

    #[test]
    fn a_requested_restart_drops_only_the_hidden_argument() {
        let mut restart: Vec<OsString> = vec!["flow-like".into(), "--hidden".into(), "x".into()];
        assert!(without_hidden_start(&mut restart));
        assert_eq!(
            restart,
            vec![OsString::from("flow-like"), OsString::from("x")]
        );
        assert!(!without_hidden_start(&mut restart));
        assert_eq!(restart.len(), 2);
    }

    #[test]
    fn the_offer_is_due_once_and_never_while_already_starting_at_login() {
        assert!(start_at_login_offer_due(false, false));
        assert!(!start_at_login_offer_due(true, false));
        assert!(!start_at_login_offer_due(false, true));
        assert!(!start_at_login_offer_due(true, true));
    }

    #[test]
    fn the_offered_flag_survives_a_round_trip_and_older_files_read_as_not_offered() {
        let older: BackgroundSettings =
            serde_json::from_str(r#"{"keepBotsRunning":false,"noticeShown":true}"#).unwrap();
        assert!(!older.keep_bots_running);
        assert!(older.notice_shown);
        assert!(!older.start_at_login_offered);

        let offered = BackgroundSettings {
            start_at_login_offered: true,
            ..BackgroundSettings::default()
        };
        let json = serde_json::to_value(&offered).unwrap();
        assert_eq!(json["startAtLoginOffered"], true);
        let back: BackgroundSettings = serde_json::from_value(json).unwrap();
        assert!(back.start_at_login_offered);
        assert!(back.keep_bots_running);
        assert!(!back.notice_shown);
    }
}
