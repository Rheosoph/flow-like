// Shared Tauri application implementation.
//
// The desktop binary includes this module directly, while the library target
// includes it only for mobile builds. Keeping the application code here lets
// Tauri retain its required mobile `staticlib`/`cdylib` contract without
// archiving the full desktop dependency graph into those artifacts on every
// host build.
#[cfg(target_os = "android")]
mod android_bot_runtime;
#[cfg(target_os = "android")]
mod android_mobile;
#[cfg(target_os = "android")]
mod android_tls;
mod bot_channels;
mod bot_host;
#[cfg(desktop)]
mod bot_notch;
#[cfg(desktop)]
mod bot_screens;
#[cfg(debug_assertions)]
mod custom_bit_e2e;
#[cfg(debug_assertions)]
mod custom_bit_e2e_workflows;
mod deeplink;
#[cfg(desktop)]
mod device_models;
mod device_tunnels;
#[cfg(desktop)]
mod diffusion_runtime;
#[cfg(not(target_os = "android"))]
mod downloads;
#[cfg(debug_assertions)]
mod e2e_isolation;
mod e2e_runtime;
mod event_bus;
mod event_sink;
mod execution_credentials;
mod execution_identity;
mod frontend_assets;
#[cfg(target_os = "macos")]
mod fullscreen_hide;
mod functions;
#[cfg(not(target_os = "android"))]
mod keychain_cache;
#[cfg(desktop)]
mod local_mcp;
mod local_page_actions;
#[cfg(any(test, not(debug_assertions)))]
mod logging;
mod native_auth;
mod offline_writes;
mod profile;
mod realtime;
mod run_index;
mod run_reports;
mod settings;
mod state;
#[cfg(desktop)]
mod tray;
pub mod utils;
mod widget_grants;
mod widget_protocol;
#[cfg(desktop)]
mod window_layout;

#[tauri::command]
fn execution_open_auth_session(webview: tauri::Webview) -> Result<String, String> {
    execution_credentials::open_session(webview.window().label(), webview.label())
}

#[tauri::command]
fn execution_set_auth(
    webview: tauri::Webview,
    hub: String,
    subject: Option<String>,
    token: Option<String>,
    session_id: String,
    sequence: u64,
) -> Result<(), String> {
    let before = execution_credentials::webview_account(webview.label());
    let updated = execution_credentials::update_session(
        webview.label(),
        hub,
        subject,
        token,
        session_id,
        sequence,
    );
    // A sign-out or account switch: device keys of an account no window is signed in to lock.
    #[cfg(desktop)]
    if let Some((hub, subject)) = before
        && execution_credentials::session_token(&hub, &subject).is_none()
    {
        tauri::async_runtime::spawn(device_models::drop_signed_out());
    }
    #[cfg(not(desktop))]
    let _ = before;
    updated
}

// Stub for tray_update_state on non-desktop platforms
#[cfg(not(desktop))]
#[tauri::command]
async fn tray_update_state() -> Result<(), String> {
    Ok(())
}

use flow_like::{
    flow_like_storage::{
        Path,
        databases::vector::lancedb::connect_lance,
        files::store::{FlowLikeStore, local_store::LocalObjectStore},
    },
    state::{FlowLikeConfig, FlowLikeState},
    utils::http::{HTTPClient, Refetch},
};
use flow_like_catalog::{get_catalog, initialize as initialize_catalog};
use flow_like_types::{sync::Mutex, tokio::time::interval};
use settings::Settings;
use state::TauriFlowLikeState;
#[cfg(target_os = "ios")]
use std::sync::atomic::{AtomicI64, Ordering};
use std::{sync::Arc, time::Duration};
#[cfg(debug_assertions)]
use tauri::Url;
use tauri::{AppHandle, Manager};
use tauri_plugin_deep_link::DeepLinkExt;

#[cfg(all(not(debug_assertions), not(target_os = "ios")))]
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::{deeplink::handle_deep_link, event_bus::EventBus};

#[cfg(debug_assertions)]
fn flowpilot_e2e_cli_url() -> Option<Url> {
    let url = Url::parse(&std::env::var("FLOWPILOT_E2E_CLI_URL").ok()?).ok()?;
    let cli_mode = url
        .query_pairs()
        .any(|(key, value)| key == "cli" && value == "1");
    (url.scheme() == "http"
        && url.host_str() == Some("localhost")
        && url.path() == "/developer/flowpilot-e2e"
        && cli_mode)
        .then_some(url)
}

#[cfg(target_os = "macos")]
fn disable_app_nap() {
    macos_app_nap::prevent();
}

#[cfg(not(target_os = "macos"))]
fn disable_app_nap() {}

/// Disable the WKWebView scroll view's automatic content inset adjustment.
/// Without this, iOS adds a system-level content inset on top of our CSS
/// `env(safe-area-inset-*)` padding, causing double safe-area offsets.
///
/// IMPORTANT: Must NEVER be called synchronously during `setup` — the
/// WKWebView is not fully initialised at that point and `with_webview`
/// will crash. Only call from the delayed retry loop (≥100 ms).
#[cfg(target_os = "ios")]
fn harden_ios_webview_scroll(window: &tauri::WebviewWindow) {
    if let Err(err) = window.with_webview(|webview| {
        unsafe {
            use objc2::runtime::AnyObject;

            let wk_webview: *mut AnyObject = webview.inner().cast();
            if wk_webview.is_null() {
                return;
            }

            let scroll_view: *mut AnyObject = objc2::msg_send![wk_webview, scrollView];
            if scroll_view.is_null() {
                return;
            }

            // Disable rubber-band overscroll and force no automatic inset adjustment.
            let _: () = objc2::msg_send![scroll_view, setBounces: false];
            let _: () = objc2::msg_send![scroll_view, setAlwaysBounceVertical: false];
            let _: () = objc2::msg_send![scroll_view, setAlwaysBounceHorizontal: false];
            // UIScrollViewContentInsetAdjustmentNever = 2
            let _: () = objc2::msg_send![scroll_view, setContentInsetAdjustmentBehavior: 2isize];

            // Disable link previews (3D Touch peek/pop) — avoids accidental long-press pauses
            let _: () = objc2::msg_send![wk_webview, setAllowsLinkPreview: false];

            // Disable data detectors (phone numbers, addresses, etc.) — reduces layout cost
            // on pages with lots of text content.
            let configuration: *mut AnyObject = objc2::msg_send![wk_webview, configuration];
            if !configuration.is_null() {
                // WKDataDetectorTypeNone = 0
                let _: () = objc2::msg_send![configuration, setDataDetectorTypes: 0u64];
            }
        }
        hide_ios_keyboard_accessory();
    }) {
        tracing::warn!("Failed to apply iOS webview scroll hardening: {}", err);
    }
}

/// Drops the ⌃ ⌄ ✓ form bar WebKit puts above the keyboard, which costs a chat composer ~44 pt and
/// no native app shows. `WKContentView` gets its own `inputAccessoryView` returning nil; replacing
/// the inherited `UIResponder` method instead would strip every responder's accessory.
#[cfg(target_os = "ios")]
fn hide_ios_keyboard_accessory() {
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};

    unsafe extern "C-unwind" fn no_accessory(_this: *mut AnyObject, _cmd: Sel) -> *mut AnyObject {
        std::ptr::null_mut()
    }

    static HIDDEN: std::sync::Once = std::sync::Once::new();
    HIDDEN.call_once(|| unsafe {
        let Some(class) = AnyClass::get(c"WKContentView") else {
            tracing::warn!("WKContentView not found; the keyboard keeps its form bar");
            return;
        };
        let selector = objc2::sel!(inputAccessoryView);
        let imp = std::mem::transmute::<
            unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut AnyObject,
            Imp,
        >(no_accessory);
        let class_ptr = (class as *const AnyClass).cast_mut();
        if !objc2::ffi::class_addMethod(class_ptr, selector, imp, c"@@:".as_ptr()).as_bool() {
            let own = objc2::ffi::class_getInstanceMethod(class, selector);
            if !own.is_null() {
                objc2::ffi::method_setImplementation(own.cast_mut(), imp);
            }
        }
    });
}

/// Tune the macOS WKWebView for performance.
/// Must be called after the webview is fully initialised (delayed from setup).
#[cfg(target_os = "macos")]
fn tune_macos_webview(window: &tauri::WebviewWindow) {
    if let Err(err) = window.with_webview(|webview| {
        unsafe {
            use objc2::runtime::AnyObject;

            let wk_webview: *mut AnyObject = webview.inner().cast();
            if wk_webview.is_null() {
                return;
            }

            // Disable back-forward navigation gestures — we're a SPA
            let _: () = objc2::msg_send![wk_webview, setAllowsBackForwardNavigationGestures: false];
        }
    }) {
        tracing::warn!("Failed to tune macOS webview: {}", err);
    }
}

/// Tune the Windows WebView2 for performance.
#[cfg(windows)]
fn tune_windows_webview(window: &tauri::WebviewWindow) {
    if let Err(err) = window.with_webview(|webview| {
        unsafe {
            use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings6;
            use windows::core::Interface;

            let controller = webview.controller();
            let core = controller.CoreWebView2().unwrap();

            // Disable swipe navigation (back-forward gesture) — we're a SPA
            if let Ok(settings) = core.Settings() {
                if let Ok(settings6) = settings.cast::<ICoreWebView2Settings6>() {
                    let _ = settings6.SetIsSwipeNavigationEnabled(false);
                }
            }

            // Use COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW when minimized
            // (the app regains normal budget when re-focused via our event handler)
            // Not setting this proactively; will be used via visibility change events in JS.
        }
    }) {
        tracing::warn!("Failed to tune Windows webview: {}", err);
    }
}

/// `UIEdgeInsets` — four `CGFloat`, which is `f64` on 64-bit iOS.
#[cfg(target_os = "ios")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct UIEdgeInsets {
    top: f64,
    left: f64,
    bottom: f64,
    right: f64,
}

#[cfg(target_os = "ios")]
unsafe impl objc2::Encode for UIEdgeInsets {
    const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
        "UIEdgeInsets",
        &[
            objc2::Encoding::Double,
            objc2::Encoding::Double,
            objc2::Encoding::Double,
            objc2::Encoding::Double,
        ],
    );
}

/// Latest safe-area insets measured from UIKit, in CSS px. Monotonic (`fetch_max`)
/// so a transient 0 during rotation or backgrounding can never shrink the layout.
#[cfg(target_os = "ios")]
type NativeInsets = Arc<(AtomicI64, AtomicI64)>;

/// Read the real UIKit safe-area insets into `sink`.
///
/// This is the authoritative source. CSS `env(safe-area-inset-*)` only resolves
/// to non-zero once the viewport meta carries `viewport-fit=cover` *and* WebKit
/// has completed a layout pass (WebKit #191872), so the web side can silently
/// report 0 and let the header slide under the Dynamic Island. UIKit always
/// knows. Mirrors the Android `FlowLikeInsets` bridge, which has had a real
/// native source all along.
///
/// UIKit reports points, which map 1:1 to CSS px in WKWebView — unlike Android's
/// physical pixels, these need no devicePixelRatio scaling.
#[cfg(target_os = "ios")]
fn probe_ios_native_insets(window: &tauri::WebviewWindow, sink: NativeInsets) {
    if let Err(err) = window.with_webview(move |webview| unsafe {
        use objc2::runtime::AnyObject;

        let view: *mut AnyObject = webview.inner().cast();
        if view.is_null() {
            return;
        }

        // The hosting UIWindow already reports the device insets while the
        // webview itself may still be mid-layout; fall back if not attached yet.
        let host: *mut AnyObject = objc2::msg_send![view, window];
        let target = if host.is_null() { view } else { host };

        let insets: UIEdgeInsets = objc2::msg_send![target, safeAreaInsets];
        let top = insets.top.max(0.0).ceil() as i64;
        let bottom = insets.bottom.max(0.0).ceil() as i64;

        sink.0.fetch_max(top, Ordering::Relaxed);
        sink.1.fetch_max(bottom, Ordering::Relaxed);
    }) {
        tracing::warn!("Failed to read iOS safe-area insets: {}", err);
    }
}

/// JS that folds the native insets together with CSS env(safe-area-inset-*) and
/// applies the larger of the two as CSS custom properties. Also re-syncs
/// `--fl-mobile-vvh` so the body height is correct after
/// `harden_ios_webview_scroll` changes the scroll view's content inset
/// adjustment (which affects `visualViewport.height`).
#[cfg(target_os = "ios")]
fn ios_safe_area_js(native_top: i64, native_bottom: i64) -> String {
    format!(
        concat!(
            "(function(){{",
            "var d=document.documentElement;",
            "var p=document.createElement('div');",
            "p.style.cssText='position:fixed;left:-9999px;top:0;width:1px;height:1px;",
            "padding-top:env(safe-area-inset-top,0px);",
            "padding-bottom:env(safe-area-inset-bottom,0px);",
            "visibility:hidden;pointer-events:none';",
            "(document.body||d).appendChild(p);",
            "var cs=getComputedStyle(p);",
            "var t=Math.round(parseFloat(cs.paddingTop)||0);",
            "var b=Math.round(parseFloat(cs.paddingBottom)||0);",
            "p.remove();",
            "t=Math.max(t,{native_top},window.__FL_NATIVE_SAFE_TOP||0);",
            "b=Math.max(b,{native_bottom},window.__FL_NATIVE_SAFE_BOTTOM||0);",
            "if(t>0||b>0){{",
            "d.style.setProperty('--fl-native-safe-top',t+'px');",
            "d.style.setProperty('--fl-native-safe-bottom',b+'px');",
            "window.__FL_NATIVE_SAFE_TOP=t;",
            "window.__FL_NATIVE_SAFE_BOTTOM=b;",
            "}}",
            "var vvh=Math.round((window.visualViewport?window.visualViewport.height:0)||window.innerHeight);",
            "if(vvh>0)d.style.setProperty('--fl-mobile-vvh',vvh+'px');",
            "}})();"
        ),
        native_top = native_top,
        native_bottom = native_bottom,
    )
}

// --- iOS Release logging -----------------------------------------------------
#[cfg(all(target_os = "ios", not(debug_assertions)))]
mod ios_release_logging {
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

    pub fn init() {
        use std::sync::OnceLock;
        static INIT_GUARD: OnceLock<()> = OnceLock::new();

        // If we've already run (or someone else set a global subscriber), bail quietly.
        if INIT_GUARD.set(()).is_err() {
            return;
        }

        // Prefer Apple unified logging so you can see everything in Console.app
        let oslog = tracing_oslog::OsLogger::new("com.flow-like.app", "default");

        // Don't panic if a global subscriber is already installed.
        let _ = tracing_subscriber::registry()
            .with(crate::logging::release_filter())
            .with(oslog)
            .try_init(); // <- returns Err if someone else initialized first; we ignore it.
    }
}

// On iOS Release, map println!/eprintln! to tracing so we never hit stdio.
#[cfg(all(target_os = "ios", not(debug_assertions)))]
macro_rules! println { ($($t:tt)*) => { tracing::info!($($t)*); } }
#[cfg(all(target_os = "ios", not(debug_assertions)))]
macro_rules! eprintln { ($($t:tt)*) => { tracing::error!($($t)*); } }
// ---------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
#[allow(clippy::too_many_lines, clippy::cognitive_complexity)]
pub fn run() {
    #[cfg(debug_assertions)]
    let context = std::thread::spawn(crate::application_context)
        .join()
        .expect("context thread");
    #[cfg(debug_assertions)]
    e2e_isolation::initialize(context.config()).expect("Invalid E2E isolation configuration");

    // Reference point for the anonymous `app_start` performance metric; taken
    // before any init work so the frontend can measure process start to first render.
    functions::telemetry::mark_process_start();

    // Crash buffering is armed from the settings file on disk before the hook is
    // installed, so panics between here and `init_crash_capture` are still
    // captured. Silent no-op when the file is absent or crash reports are off.
    functions::telemetry::init_crash_reporting_from_disk();

    // Ensure panics are logged with backtraces in release too.
    std::panic::set_hook(Box::new(|info| {
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        // Use write! instead of eprintln! to avoid a double-panic when stderr
        // is a broken pipe (e.g. the parent process that captured output has gone away).
        let _ = std::io::Write::write_fmt(
            &mut std::io::stderr(),
            format_args!("PANIC: {info}\n{backtrace}\n"),
        );
        // The debug devtools plugin installs a dynamic tracing layer. If that layer itself panics
        // during initialization/event dispatch, re-entering `tracing` from the panic hook can
        // trigger a second panic and abort the process before the original report is preserved.
        // Debug builds already wrote the panic/backtrace directly to stderr above; retain tracing
        // for release builds where the subscriber is stable.
        #[cfg(not(debug_assertions))]
        if let Some(location) = info.location() {
            tracing::error!(
                target: "panic",
                message = %info,
                file = location.file(),
                line = location.line(),
                "Application panic"
            );
        } else {
            tracing::error!(target: "panic", message = %info, "Application panic (no location)");
        }

        // Anonymous crash capture into the local buffer. No-ops until startup
        // wired it and whenever crash reports are declined. Unparsable
        // backtraces travel as context so the frame contract stays typed.
        let (stacktrace, context) = match functions::telemetry::parse_backtrace_frames(&backtrace) {
            Some(frames) => (Some(frames), None),
            None => (
                None,
                Some(serde_json::json!({ "backtrace": backtrace.as_str() })),
            ),
        };
        functions::telemetry::track_error_blocking(
            "panic",
            &info.to_string(),
            "fatal",
            stacktrace,
            context,
        );
    }));
    #[cfg(all(target_os = "ios", not(debug_assertions)))]
    ios_release_logging::init();
    disable_app_nap();

    // On Android, HOME & CACHE_DIR are set by MainActivity.kt before the
    // native runtime starts.  The block below acts as a safety net in case
    // Kotlin's Os.setenv did not execute (e.g. running tests without the Activity).
    #[cfg(target_os = "android")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let home_path = std::path::PathBuf::from(&home);
            println!("Android HOME: {:?}", home_path);

            // Only set CACHE_DIR if Kotlin didn't already set it.
            if std::env::var_os("CACHE_DIR").is_none() {
                let cache_parent = home_path.join(".cache");
                let _ = std::fs::create_dir_all(&cache_parent);
                // SAFETY: called once at startup before any threads access CACHE_DIR.
                unsafe {
                    std::env::set_var("CACHE_DIR", cache_parent.to_string_lossy().as_ref());
                }
            }

            // Ensure TMPDIR lives under filesDir so rename() across temp→data
            // stays on the same filesystem / SELinux context (required by LanceDB).
            if std::env::var_os("TMPDIR").is_none() {
                let tmp_dir = home_path.join("tmp");
                let _ = std::fs::create_dir_all(&tmp_dir);
                // SAFETY: called once at startup before any threads access TMPDIR.
                unsafe {
                    std::env::set_var("TMPDIR", tmp_dir.to_string_lossy().as_ref());
                }
            }
        } else {
            eprintln!("Android: HOME is NOT set — storage paths will likely fail");
        }

        println!("Android CACHE_DIR: {:?}", std::env::var_os("CACHE_DIR"));
        println!("Android TMPDIR: {:?}", std::env::var_os("TMPDIR"));
        println!(
            "Android LANCE_CACHE_DIR: {:?}",
            std::env::var_os("LANCE_CACHE_DIR")
        );
        let root = settings::mobile_storage_root();
        println!("Android mobile_storage_root: {:?}", root);
        let _ = settings::ensure_app_dirs();
    }

    // Initialize catalog runtime (ONNX execution providers, etc.)
    initialize_catalog();

    let mut settings_state = Settings::new();
    // Resolves the active profile's hub as the base URL for proxied model calls
    // before any run can start.
    let _ = settings_state.get_current_profile();
    let project_dir = settings_state.project_dir.clone();
    let logs_dir = settings_state.logs_dir.clone();
    let temporary_dir = settings_state.temporary_dir.clone();
    let local_bots_db = functions::local_bots::database_path(&project_dir);

    let mut config: FlowLikeConfig = FlowLikeConfig::new();

    // Helper to build a store with a safe fallback to in-memory on failure (prevents startup crashes on mobile)
    let build_store = |path: std::path::PathBuf| -> FlowLikeStore {
        println!("build_store: attempting path {:?}", path);
        match LocalObjectStore::new(path.clone()) {
            Ok(store) => {
                println!("build_store: success for {:?}", path);
                FlowLikeStore::Local(Arc::new(store))
            }
            Err(e) => {
                eprintln!(
                    "Failed to init LocalObjectStore at {:?}: {:?}. Attempting to create dir...",
                    path, e
                );
                let _ = std::fs::create_dir_all(&path);
                match LocalObjectStore::new(path.clone()) {
                    Ok(store) => {
                        println!("build_store: success on retry for {:?}", path);
                        FlowLikeStore::Local(Arc::new(store))
                    }
                    Err(err) => {
                        eprintln!(
                            "Re-initialization failed for {:?}: {:?}. Falling back to in-memory store.",
                            path, err
                        );
                        FlowLikeStore::Memory(Arc::new(
                            flow_like::flow_like_storage::object_store::memory::InMemory::new(),
                        ))
                    }
                }
            }
        }
    };

    config.register_bits_store(build_store(settings_state.bit_dir.clone()));

    let user_dir = settings_state.user_dir.clone();
    let blob_dir = settings_state.user_dir.join("blob_store");
    let idb_sql_dir = settings_state.user_dir.join("idb_sqlite");
    config.register_user_store(build_store(settings_state.user_dir.clone()));

    config.register_app_storage_store(build_store(project_dir.clone()));

    config.register_app_meta_store(build_store(project_dir.clone()));

    config.register_log_store(build_store(logs_dir.clone()));
    config.register_run_index(Arc::new(run_index::SqliteRunIndex::open(
        logs_dir.join("runs.db"),
    )));
    let run_report_queue = run_reports::RunReportQueue::open(logs_dir.join("runs.db"));

    config.register_temporary_store(build_store(temporary_dir.clone()));

    config.register_build_project_database(Arc::new(move |path: Path| {
        let directory = project_dir.join(path.to_string());
        let _ = std::fs::create_dir_all(&directory);
        connect_lance(directory.to_string_lossy().as_ref())
    }));

    config.register_build_user_database(Arc::new(move |path: Path| {
        let directory = user_dir.join(path.to_string());
        let _ = std::fs::create_dir_all(&directory);
        connect_lance(directory.to_string_lossy().as_ref())
    }));

    config.register_build_logs_database(Arc::new(move |path: Path| {
        let directory = logs_dir.join(path.to_string());
        let _ = std::fs::create_dir_all(&directory);
        connect_lance(directory.to_string_lossy().as_ref())
    }));

    // On Android, use a custom ObjectStore wrapper to avoid hard_link() which fails on Android SELinux
    #[cfg(target_os = "android")]
    config.register_lance_write_options(
        flow_like::flow_like_storage::android_store::android_write_options(),
    );

    settings_state.set_config(&config);
    // Wires the panic hook's crash buffer before any managed state exists, so
    // startup panics are captured too.
    functions::telemetry::init_crash_capture(&mut settings_state);
    let settings_state = Arc::new(Mutex::new(settings_state));
    let (http_client, refetch_rx) = HTTPClient::new();
    let mut state = FlowLikeState::new(config, http_client);
    state.lance_session = FlowLikeState::retained_lance_session(None);
    #[cfg(desktop)]
    {
        state.device_model_connector = Some(device_models::connector());
    }
    let state_ref = Arc::new(state);
    let registry_state = Arc::new(Mutex::new(None));

    // Package widgets are resolved from installed package manifests; without
    // this source the widget provider only ever sees project widgets.
    let widget_source_state = state_ref.clone();
    let widget_source_registry = registry_state.clone();
    tauri::async_runtime::spawn(async move {
        widget_source_state
            .register_package_widget_source(Arc::new(functions::registry::RegistryWidgetSource(
                widget_source_registry,
            )))
            .await;
    });

    let initialized_state = state_ref.clone();
    tauri::async_runtime::spawn(async move {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        flow_like_types::tokio::time::sleep(Duration::from_millis(800)).await;

        let weak_ref = Arc::downgrade(&initialized_state);
        let catalog = get_catalog();
        let registry_guard = initialized_state.node_registry.clone();
        let mut registry = registry_guard.write().await;
        registry.initialize(weak_ref);
        registry.push_nodes(catalog);
        println!("Catalog Initialized");
    });

    #[cfg(all(not(debug_assertions), not(target_os = "ios")))]
    {
        // iOS release logging is initialized above. Other platforms use stderr,
        // which a Windows release build does not have: the file in the log
        // directory is then the only record of what went wrong.
        let file_layer = settings::open_log_file().map(|file| {
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(file)
        });

        // One filter in front of both layers: INFO by default, noisy
        // dependencies at WARN, overridable through FLOW_LIKE_LOG_LEVEL.
        // The file layer goes first: the first fmt layer to see a span caches
        // its formatted fields for the others, and the file must not inherit
        // stderr's ANSI colour codes.
        tracing_subscriber::registry()
            .with(logging::release_filter())
            .with(file_layer)
            .with(tracing_subscriber::fmt::layer())
            .init();
    }

    let settings_state_for_sink = settings_state.clone();
    let shared_wasm_engine =
        state::TauriWasmEngineState::create_shared().expect("Failed to create shared WasmEngine");
    let mut builder = tauri::Builder::default()
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Started {
                #[cfg(target_os = "ios")]
                tracing::info!(webview = webview.label(), "iOS frontend navigation started");
                execution_credentials::revoke_webview(webview.label());
                device_tunnels::close_webview(webview.label());
                realtime::close_webview(webview.label());
            }
        })
        .on_window_event(|window, event| {
            #[cfg(desktop)]
            tray::on_window_event(window, event);
            if matches!(event, tauri::WindowEvent::Destroyed) {
                execution_credentials::revoke_window(window.label());
                realtime::close_window(window.label());
                if window.label() == "main" {
                    device_tunnels::close_all();
                    #[cfg(desktop)]
                    bot_notch::shutdown(window.app_handle());
                }
            }
        });

    #[cfg(target_os = "ios")]
    {
        builder = builder.on_web_content_process_terminate(|webview| {
            tracing::warn!(
                webview = webview.label(),
                "iOS web content process terminated; reloading frontend"
            );
            // Installing this hook replaces Tauri's automatic recovery.
            if let Err(error) = webview.reload() {
                tracing::error!(
                    webview = webview.label(),
                    %error,
                    "Failed to reload iOS frontend after web content process termination"
                );
            }
        });
    }

    // Tauri requires this plugin to be registered first so a secondary process exits before any
    // other plugin or application setup hook runs.
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(handle_instance));
        builder = window_layout::register(builder);
    }

    builder = widget_protocol::register(builder);

    #[cfg(target_os = "android")]
    {
        builder = builder.plugin(android_mobile::init());
    }

    builder = builder
        .manage(state::TauriSettingsState(settings_state.clone()))
        .manage(state::TauriFlowLikeState(state_ref.clone()))
        .manage(state::TauriBoardSyncState::default())
        .manage(state::TauriRegistryState::new(registry_state))
        .manage(state::TauriWasmEngineState(shared_wasm_engine))
        .manage(state::TauriRecordingState::new())
        .manage(run_report_queue)
        .manage(offline_writes::OfflineWrites::new())
        .manage(functions::inbox_e2e::PersonKeys::default())
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_remote_push::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(move |app| {
            #[cfg(not(target_os = "android"))]
            downloads::create_main_window(app)?;
            native_auth::initialize(app.handle().clone());
            functions::native::setup(app.handle());
            #[cfg(desktop)]
            diffusion_runtime::configure(app)?;
            #[cfg(desktop)]
            device_models::attach(app.handle());
            #[cfg(debug_assertions)]
            if let Some(url) = flowpilot_e2e_cli_url()
                && let Some(main) = app.get_webview_window("main")
                && let Err(error) = main.navigate(url)
            {
                tracing::error!(%error, "Failed to navigate to the FlowPilot E2E CLI runner");
            }

            let storage_cleanup_handle = app.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                flow_like_types::tokio::time::sleep(Duration::from_secs(2)).await;
                if let Err(error) = functions::storage_management::run_configured_log_cleanup(
                    &storage_cleanup_handle,
                )
                .await
                {
                    tracing::warn!(error = %error, "Automatic local log cleanup failed");
                }
            });

            // App-scoped compiled drafts (tmp/apps/{app}/compiled/drafts/)
            // are recreatable. Sweep stale drafts, including the legacy
            // tmp/compiled namespace, once per launch.
            let artifact_sweep_handle = app.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                flow_like_types::tokio::time::sleep(Duration::from_secs(10)).await;
                let Ok(state) = state::TauriFlowLikeState::construct(&artifact_sweep_handle).await
                else {
                    return;
                };
                let meta_store = {
                    let guard = state.config.read().await;
                    guard.stores.app_meta_store.clone()
                };
                let Some(meta_store) = meta_store else {
                    return;
                };
                match flow_like::flow::compiled::resolver::sweep_draft_artifacts(
                    &meta_store.as_generic(),
                    Duration::from_secs(7 * 24 * 60 * 60),
                )
                .await
                {
                    Ok(0) => {}
                    Ok(deleted) => {
                        tracing::info!(deleted, "Swept stale compiled draft artifacts")
                    }
                    Err(error) => {
                        tracing::debug!(error = %error, "Compiled draft artifact sweep failed")
                    }
                }
            });

            let telemetry_handle = app.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                functions::telemetry::track(&telemetry_handle, "app_started", None).await;
            });

            run_reports::spawn_drain(app.app_handle().clone());
            offline_writes::spawn(app.app_handle().clone());
            functions::tmp::spawn_request_files_sweep(app.app_handle().clone());

            // Start the WasmEngine epoch ticker inside the async runtime
            if let Some(wasm_state) = app.try_state::<state::TauriWasmEngineState>() {
                let engine = wasm_state.0.clone();
                tauri::async_runtime::spawn(async move {
                    engine.start_epoch_ticker();
                });
            }

            #[cfg(desktop)]
            if let Err(e) = app
                .handle()
                .plugin(tauri_plugin_updater::Builder::new().build())
            {
                eprintln!("Failed to register updater plugin: {}", e);
            }
            #[cfg(desktop)]
            if let Err(error) = app
                .handle()
                .plugin(tauri_plugin_global_shortcut::Builder::new().build())
            {
                tracing::warn!(%error, "System-wide shortcut is unavailable: the global-shortcut plugin failed");
            }
            #[cfg(desktop)]
            if let Err(error) = app.handle().plugin(tray::autostart_plugin()) {
                tracing::warn!(%error, "Start at login is unavailable: the autostart plugin failed");
            }

            // Initialize EventBus and register as managed state
            let (event_bus, mut event_receiver) = EventBus::new(app.app_handle().clone());
            app.manage(state::TauriEventBusState(event_bus));

            // Managed before the event loop runs, so no IPC call finds the store missing.
            app.manage(functions::local_bots::LocalBots::open(
                app.app_handle(),
                &local_bots_db,
            ));
            bot_host::start(app.app_handle());
            bot_channels::start(app.app_handle());
            #[cfg(desktop)]
            local_mcp::start(app.app_handle());

            // Initialize Event Sink Manager synchronously to ensure it's ready before accepting commands
            let settings_clone = settings_state_for_sink.clone();
            let manager_init_handle = app.app_handle().clone();

            // Block on initialization to ensure EventSinkManager is ready
            tauri::async_runtime::spawn(async move {
                let event_sink_db_path = settings_clone
                    .lock()
                    .await
                    .project_dir
                    .parent()
                    .unwrap()
                    .join("event_sinks.db")
                    .to_string_lossy()
                    .to_string();

                match event_sink::EventSinkManager::new(&event_sink_db_path) {
                    Ok(manager) => {
                        tracing::info!("Event Sink Manager initialized successfully");
                        manager_init_handle.manage(state::TauriEventSinkManagerState(Arc::new(
                            Mutex::new(manager),
                        )));

                        // Load existing registrations from database
                        if let Some(manager_state) =
                            manager_init_handle.try_state::<state::TauriEventSinkManagerState>()
                        {
                            let manager = manager_state.0.lock().await;
                            if let Err(e) = manager.init_from_storage(&manager_init_handle).await {
                                tracing::error!(
                                    "Failed to restore event sink registrations: {}",
                                    e
                                );
                            } else {
                                tracing::info!("Event sink registrations restored from database");
                            }
                        }
                    }
                    Err(e) => {
                        tracing::error!("Failed to initialize Event Sink Manager: {}", e);
                    }
                }
            });

            let relay_handle = app.app_handle().clone();
            let gc_handle = relay_handle.clone();
            let refetch_handle = relay_handle.clone();
            let deep_link_handle = relay_handle.clone();
            let event_bus_handle = relay_handle.clone();

            // macOS: tune WKWebView after it's fully initialised
            #[cfg(target_os = "macos")]
            {
                let macos_handle = app.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    flow_like_types::tokio::time::sleep(Duration::from_millis(200)).await;
                    if let Some(main) = macos_handle.get_webview_window("main") {
                        tune_macos_webview(&main);
                    }
                });
            }

            // Windows: tune WebView2 after it's fully initialised
            #[cfg(windows)]
            {
                let win_handle = app.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    flow_like_types::tokio::time::sleep(Duration::from_millis(200)).await;
                    if let Some(main) = win_handle.get_webview_window("main") {
                        tune_windows_webview(&main);
                    }
                });
            }

            #[cfg(target_os = "ios")]
            {
                let ios_handle = app.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    // `with_webview` dispatches to the main thread, so each tick
                    // evals the values resolved by the previous one. The extra
                    // trailing delay guarantees the run ends on an eval rather
                    // than on a read whose result is never applied.
                    let insets: NativeInsets = Arc::new((AtomicI64::new(0), AtomicI64::new(0)));

                    // Wait for the WKWebView to be fully initialised before
                    // touching ObjC properties — calling too early crashes.
                    for delay_ms in [100, 300, 700, 1500, 3000, 5000] {
                        flow_like_types::tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        if let Some(main) = ios_handle.get_webview_window("main") {
                            harden_ios_webview_scroll(&main);
                            probe_ios_native_insets(&main, insets.clone());
                            let _ = main.eval(&ios_safe_area_js(
                                insets.0.load(Ordering::Relaxed),
                                insets.1.load(Ordering::Relaxed),
                            ));
                        }
                    }
                });
            }

            // Android: retry safe-area CSS var application after page load.
            // The Kotlin MainActivity exposes insets via a JavascriptInterface
            // (FlowLikeInsets) that the page can read synchronously.  This retry
            // also reads from that bridge so it works even if the globals set by
            // evaluateJavascript were wiped during the about:blank → app page transition.
            #[cfg(target_os = "android")]
            {
                let android_handle = app.app_handle().clone();
                tauri::async_runtime::spawn(async move {
                    for delay_ms in [50, 150, 300, 700, 1500, 3000] {
                        flow_like_types::tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        if let Some(main) = android_handle.get_webview_window("main") {
                            let _ = main.eval(concat!(
                                "(function(){",
                                "var t=0,b=0;",
                                "if(typeof FlowLikeInsets!=='undefined'){",
                                "try{var dpr=window.devicePixelRatio||1;",
                                "t=Math.ceil(FlowLikeInsets.getTopPx()/dpr);",
                                "b=Math.ceil(FlowLikeInsets.getBottomPx()/dpr);",
                                "}catch(e){}",
                                "}",
                                "t=Math.max(t,window.__FL_NATIVE_SAFE_TOP||0);",
                                "b=Math.max(b,window.__FL_NATIVE_SAFE_BOTTOM||0);",
                                "if(t>0||b>0){",
                                "var d=document.documentElement;",
                                "d.style.setProperty('--fl-native-safe-top',t+'px');",
                                "d.style.setProperty('--fl-native-safe-bottom',b+'px');",
                                "window.__FL_NATIVE_SAFE_TOP=t;",
                                "window.__FL_NATIVE_SAFE_BOTTOM=b;",
                                "}",
                                "})();"
                            ));
                        }
                    }
                });
            }

            #[cfg(desktop)]
            {
                // Manage TauriTrayState for desktop platforms
                app.manage(state::TauriTrayState(Arc::new(Mutex::new(
                    tray::TrayRuntimeState::default(),
                ))));

                if let Err(err) = tray::init_tray(&relay_handle) {
                    eprintln!("Failed to initialize tray: {}", err);
                } else {
                    tray::spawn_tray_refresh(relay_handle.clone());
                }
                tray::reveal_unreachable_hidden_start(&relay_handle);
                bot_notch::init(&relay_handle);
            }

            // Linux registration shells out to `xdg-mime` (xdg-utils); a missing
            // tool must cost deep links only, never the launch.
            #[cfg(any(target_os = "linux", windows))]
            if let Err(error) = app.deep_link().register_all() {
                tracing::warn!(
                    %error,
                    "Deep links are unavailable: registering the flow-like:// URL scheme handler failed"
                );
            }

            let start_urls = app.deep_link().get_current();
            if let Ok(Some(urls)) = start_urls {
                tracing::info!(count = urls.len(), "Handling startup deep links");
                handle_deep_link(&deep_link_handle, &urls);
            }

            app.deep_link().on_open_url(move |event| {
                let deep_link_handle = deep_link_handle.clone();
                handle_deep_link(&deep_link_handle, &event.urls());
            });

            tauri::async_runtime::spawn(async move {
                #[cfg(any(target_os = "ios", target_os = "android"))]
                flow_like_types::tokio::time::sleep(Duration::from_millis(1200)).await;

                let handle = gc_handle;

                // The registry rebuild also loads developer projects. Loading them first
                // compiled each one twice and kept the registry client from existing
                // until the slowest developer package had compiled.
                if let Err(e) = functions::registry::registry_init(handle.clone(), None).await {
                    tracing::warn!("Failed to initialize WASM registry at startup: {:?}", e);
                    functions::developer::load_all_developer_nodes(&handle).await;
                }

                let (model_factory, embedding_factory) = {
                    println!("Starting GC");
                    let flow_like_state = match TauriFlowLikeState::construct(&handle).await {
                        Ok(s) => s,
                        Err(e) => {
                            eprintln!("GC init failed: {:?}", e);
                            return;
                        }
                    };

                    (
                        flow_like_state.model_factory.clone(),
                        flow_like_state.embedding_factory.clone(),
                    )
                };
                println!("GC Started");

                let mut interval = interval(Duration::from_secs(1));

                loop {
                    interval.tick().await;
                    model_factory.gc();
                    embedding_factory.gc();
                }
            });

            tauri::async_runtime::spawn(async move {
                #[cfg(any(target_os = "ios", target_os = "android"))]
                flow_like_types::tokio::time::sleep(Duration::from_millis(1200)).await;

                let mut receiver = refetch_rx;
                let handle = refetch_handle;

                let http_client = {
                    println!("Starting Refetch Handler");
                    let flow_like_state = match TauriFlowLikeState::construct(&handle).await {
                        Ok(s) => s,
                        Err(e) => {
                            eprintln!("Refetch handler init failed: {:?}", e);
                            return;
                        }
                    };
                    flow_like_state.http_client.clone()
                };

                let client = http_client.client();

                println!("Refetch Handler Started");
                while let Some(Refetch { request, accepts }) = receiver.recv().await {
                    let request_hash = http_client.quick_hash(&request);
                    let response = match client.execute(request).await {
                        Ok(response) => response,
                        Err(e) => {
                            eprintln!("Error fetching request: {:?}", e);
                            continue;
                        }
                    };

                    // An error body is still valid JSON. Caching one would
                    // replace a good hub response with a gateway's rejection
                    // until a later refetch happens to succeed.
                    if !response.status().is_success() {
                        tracing::warn!(
                            "Skipping refetch cache update, response status {}",
                            response.status()
                        );
                        continue;
                    }

                    let value = match response.json::<serde_json::Value>().await {
                        Ok(value) => value,
                        Err(e) => {
                            eprintln!("Error parsing response: {:?}", e);
                            continue;
                        }
                    };

                    if !accepts(&value) {
                        tracing::warn!(
                            "Skipping refetch cache update, response no longer matches the cached type"
                        );
                        continue;
                    }

                    match http_client.put(&request_hash, &value) {
                        Ok(result) => result,
                        Err(e) => {
                            eprintln!("Error putting value in cache: {:?}", e);
                            continue;
                        }
                    };
                }
            });

            // EventBus event processing sink
            tauri::async_runtime::spawn(async move {
                #[cfg(any(target_os = "ios", target_os = "android"))]
                flow_like_types::tokio::time::sleep(Duration::from_millis(1200)).await;

                let handle = event_bus_handle;

                println!("Starting EventBus Sink");

                let flow_like_state = match state::TauriFlowLikeState::construct(&handle).await {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("EventBus sink init failed: {:?}", e);
                        return;
                    }
                };

                println!("EventBus Sink Started");

                while let Some(event) = event_receiver.recv().await {
                    // Spawn each event execution as a separate task for parallel processing
                    let handle_clone = handle.clone();
                    let flow_like_state_clone = flow_like_state.clone();

                    tokio::spawn(async move {
                        match event.execute(&handle_clone, flow_like_state_clone).await {
                            Ok(meta) => _ = meta,
                            Err(e) => {
                                eprintln!("Error executing event: {:?}", e);
                            }
                        }
                    });
                }

                println!("EventBus Sink stopped");
            });

            Ok(())
        })
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_flow_like_dexie_blob_offload::init(
            Some(blob_dir),
            Some(idb_sql_dir),
        ))
        .invoke_handler(tauri::generate_handler![
            #[cfg(desktop)]
            device_tunnels::device_tunnel_listen,
            #[cfg(desktop)]
            device_tunnels::device_tunnel_touch,
            #[cfg(desktop)]
            device_tunnels::device_tunnel_close,
            #[cfg(desktop)]
            device_tunnels::device_keys_unlock,
            #[cfg(desktop)]
            device_tunnels::device_keys_lock,
            #[cfg(desktop)]
            device_tunnels::device_keys_keep,
            #[cfg(desktop)]
            device_tunnels::device_keys_lock_all,
            #[cfg(desktop)]
            device_tunnels::device_upload_artifact,
            #[cfg(desktop)]
            device_tunnels::device_push_model_asset,
            #[cfg(desktop)]
            device_tunnels::device_transfer_cancel,
            #[cfg(desktop)]
            device_tunnels::device_bot_view,
            #[cfg(desktop)]
            device_tunnels::device_bot_take_over,
            #[cfg(desktop)]
            device_tunnels::device_bot_hand_back,
            #[cfg(desktop)]
            device_tunnels::device_bot_stop,
            #[cfg(desktop)]
            device_tunnels::device_bot_input,
            #[cfg(desktop)]
            device_models::device_models_available,
            #[cfg(desktop)]
            device_models::device_models_prompts,
            #[cfg(desktop)]
            device_models::device_models_held,
            #[cfg(desktop)]
            device_models::device_models_unlock,
            #[cfg(desktop)]
            device_models::device_models_decline,
            e2e_runtime::attest_intake_e2e_runtime,
            e2e_runtime::read_intake_e2e_outcomes,
            e2e_runtime::intake_e2e_runtime_status,
            #[cfg(debug_assertions)]
            custom_bit_e2e::custom_bit_e2e_seed,
            #[cfg(debug_assertions)]
            custom_bit_e2e::custom_bit_e2e_run_bot,
            #[cfg(debug_assertions)]
            custom_bit_e2e::custom_bit_e2e_run_workflows,
            #[cfg(debug_assertions)]
            custom_bit_e2e::custom_bit_e2e_apply_review,
            restart_app,
            deeplink::deeplink_replay_pending,
            #[cfg(debug_assertions)]
            deeplink::deeplink_debug_dispatch,
            functions::native::native_publish_snapshot,
            functions::native_bot_input::native_bot_request,
            functions::native_bot_input::native_bot_capabilities,
            functions::native_bot_input::native_bot_cancel_request,
            functions::native_bot_input::native_bot_activity_tokens,
            functions::barcode::detect_barcodes,
            functions::native::native_clear_snapshot,
            functions::native::native_take_actions,
            functions::native::native_pending_actions,
            functions::native::native_ack_action,
            functions::native::native_publish_app_icons,
            functions::native::native_complete_action,
            functions::native::native_read_shared_file,
            functions::native::native_write_clipboard,
            functions::native::native_read_private_clipboard,
            functions::native::native_automation_current,
            functions::native::native_get_location,
            functions::native::native_background_hosting_status,
            functions::native::native_set_background_hosting,
            functions::native::native_open_background_hosting_battery_settings,
            functions::native::native_open_background_hosting_notification_settings,
            functions::native::native_open_notification_settings,
            functions::native::native_cancel_location,
            functions::native::native_geofence_permission,
            functions::file::get_path_meta,
            functions::ai::invoke::stream_chat_completion,
            functions::ai::invoke::chat_completion,
            functions::ai::invoke::find_best_model,
            functions::system::get_system_info,
            functions::system::can_host_mlx,
            functions::system::list_apps_for_file,
            functions::system::open_file_with_app,
            functions::storage_management::get_local_storage_overview,
            functions::storage_management::set_log_retention_policy,
            functions::storage_management::run_log_cleanup,
            functions::storage_management::delete_local_storage_items,
            #[cfg(desktop)]
            tray::tray_update_state,
            #[cfg(desktop)]
            local_mcp::local_mcp_status,
            #[cfg(desktop)]
            local_mcp::local_mcp_set_enabled,
            #[cfg(desktop)]
            local_mcp::local_mcp_set_port,
            #[cfg(desktop)]
            local_mcp::local_mcp_create_token,
            #[cfg(desktop)]
            local_mcp::local_mcp_revoke_token,
            #[cfg(desktop)]
            local_mcp::local_mcp_ui_respond,
            #[cfg(desktop)]
            tray::get_keep_bots_running,
            #[cfg(desktop)]
            tray::set_keep_bots_running,
            #[cfg(desktop)]
            tray::get_start_at_login,
            #[cfg(desktop)]
            tray::set_start_at_login,
            #[cfg(desktop)]
            tray::claim_start_at_login_offer,
            #[cfg(desktop)]
            bot_screens::bot_screens_host_id,
            #[cfg(desktop)]
            bot_screens::bot_screens_pairing_start,
            #[cfg(desktop)]
            bot_screens::bot_screens_paired,
            #[cfg(desktop)]
            bot_screens::bot_screens_unpair,
            #[cfg(desktop)]
            bot_notch::bot_notch_layout,
            #[cfg(desktop)]
            bot_notch::bot_notch_settings,
            #[cfg(desktop)]
            bot_notch::bot_notch_set_enabled,
            #[cfg(desktop)]
            bot_notch::bot_notch_set_hidden_bots,
            #[cfg(desktop)]
            bot_notch::bot_notch_set_visible,
            #[cfg(desktop)]
            bot_notch::bot_notch_set_hitboxes,
            #[cfg(desktop)]
            bot_notch::bot_notch_window_at,
            #[cfg(desktop)]
            bot_notch::bot_notch_active_tab,
            #[cfg(desktop)]
            bot_notch::bot_notch_set_perches,
            #[cfg(desktop)]
            bot_notch::bot_notch_focus_window,
            #[cfg(desktop)]
            bot_notch::bot_notch_host_id,
            #[cfg(not(desktop))]
            tray_update_state,
            functions::download::init::init_downloads,
            functions::download::init::get_downloads,
            functions::settings::profiles::get_profiles,
            functions::settings::profiles::get_profiles_raw,
            functions::settings::profiles::prune_missing_profile_bits,
            functions::settings::profiles::get_default_profiles,
            functions::settings::profiles::profile_update_home_layout,
            functions::settings::profiles::get_current_profile,
            functions::settings::profiles::get_current_profile_id,
            functions::settings::profiles::set_current_profile,
            functions::settings::profiles::upsert_profile,
            functions::settings::profiles::merge_synced_profile,
            functions::settings::profiles::update_profile_settings,
            functions::settings::profiles::remap_profile_id,
            functions::settings::profiles::delete_profile,
            functions::settings::profiles::add_bit,
            functions::settings::profiles::remove_bit,
            functions::settings::profiles::upsert_custom_bit,
            functions::settings::profiles::remove_custom_bit,
            functions::settings::profiles::get_custom_bits,
            functions::settings::profiles::get_bits_in_current_profile,
            functions::settings::profiles::change_profile_image,
            functions::settings::profiles::read_profile_icon,
            functions::settings::profiles::get_profile_icon_path,
            functions::settings::profiles::profile_update_app,
            functions::settings::profiles::profile_update_shortcuts,
            functions::settings::profiles::profile_update_hidden_bots,
            functions::app::app_configured,
            functions::app::upsert_board,
            functions::app::delete_app_board,
            functions::app::get_app,
            functions::app::push_app_meta,
            functions::app::push_app_media,
            functions::app::remove_app_media,
            functions::app::encode_app_media,
            functions::app::get_app_meta,
            functions::app::get_app_board,
            functions::app::get_app_boards,
            functions::app::get_app_board_summaries,
            functions::app::assess_board,
            functions::app::get_app_board_variables,
            functions::app::set_app_config,
            functions::app::get_apps,
            functions::app::get_app_size,
            functions::app::create_app,
            functions::app::update_app,
            functions::app::delete_app,
            functions::app::flowpilot_builds::read_app_build,
            functions::app::flowpilot_builds::write_app_build,
            functions::app::app_add_package,
            functions::app::app_remove_package,
            functions::app::app_get_stylesheet,
            functions::app::app_set_stylesheet,
            functions::app::app_list_packages,
            functions::app::sharing::export_app_to_file,
            functions::app::device_export::prepare_device_project_export,
            functions::app::device_export::read_device_project_export_chunk,
            functions::app::device_export::read_bit_store_chunk,
            functions::app::device_export::release_device_project_export,
            functions::app::sharing::import_app_from_file,
            functions::app::sharing::get_app_export_preflight,
            functions::app::sharing::inspect_app_archive,
            functions::app::sharing::cancel_archive_operation,
            functions::app::fork::apply_fork_bundle,
            functions::app::fork::merge_upstream,
            functions::app::fork::download_fork_files,
            functions::app::fork::summarize_local_app_bundle,
            functions::app::fork::list_local_app_content,
            functions::app::fork::upload_local_app_files,
            functions::app::duplicate::duplicate_local_app,
            functions::app::tables::db_table_names,
            functions::app::tables::db_table_names_user,
            functions::app::tables::db_table_summaries,
            functions::app::tables::db_table_summaries_user,
            functions::app::tables::db_schema,
            functions::app::tables::db_history,
            functions::app::tables::db_reference_action,
            functions::app::tables::db_compare,
            functions::app::tables::db_create_table,
            functions::app::tables::db_list,
            functions::app::tables::db_count,
            functions::app::tables::build_index,
            functions::app::tables::db_add,
            functions::app::tables::db_delete,
            functions::app::tables::db_indices,
            functions::app::tables::db_query,
            functions::app::tables::db_optimize,
            functions::app::tables::db_update,
            functions::app::tables::db_drop_columns,
            functions::app::tables::db_add_column,
            functions::app::tables::db_alter_column,
            functions::app::tables::db_set_primary_key,
            functions::app::tables::db_set_column_metadata,
            functions::app::tables::db_drop_index,
            functions::app::tables::db_drop_table,
            functions::app::graph::graph_list_overlays,
            functions::app::graph::graph_list_imports,
            functions::app::graph::graph_create_overlay,
            functions::app::graph::graph_get_overlay,
            functions::app::graph::graph_prepare_ontology_action,
            functions::app::graph::graph_update_overlay,
            functions::app::graph::graph_delete_overlay,
            functions::app::graph::graph_get_schema,
            functions::app::graph::graph_validate_overlay,
            functions::app::graph::graph_cypher,
            functions::app::graph::graph_sql,
            functions::app::graph::graph_subgraph,
            functions::app::graph::graph_search_nodes,
            functions::app::graph::graph_neighbors,
            functions::app::graph::graph_overlay_children,
            functions::app::graph::graph_sample,
            functions::app::graph::graph_upsert_nodes,
            functions::app::graph::graph_upsert_edges,
            functions::app::graph::graph_update_object,
            functions::app::graph::graph_update_relationship,
            functions::app::graph::graph_paths,
            functions::app::graph::graph_analytics,
            functions::app::saved_queries::query_saved_list,
            functions::app::saved_queries::query_saved_get,
            functions::app::saved_queries::query_saved_create,
            functions::app::saved_queries::query_saved_update,
            functions::app::saved_queries::query_saved_delete,
            functions::app::saved_queries::query_execute_sql,
            functions::app::saved_queries::query_describe_sql,
            functions::app::saved_queries::query_sql_parameter_options,
            functions::app::cross_app_query::query_execute_cross_app,
            functions::app::cross_app_query::query_describe_cross_app,
            functions::app::cross_app_query::query_cross_app_parameter_options,
            functions::app::forecasting::query_forecast,
            functions::app::forecasting::query_forecast_inspect,
            functions::app::saved_forecasts::studio_forecast_list,
            functions::app::saved_forecasts::studio_forecast_get,
            functions::app::saved_forecasts::studio_forecast_create,
            functions::app::saved_forecasts::studio_forecast_delete,
            functions::tmp::post_process_local_file,
            functions::tmp::stage_form_file,
            functions::bit::get_bit,
            functions::bit::is_bit_installed,
            functions::speech::speech_transcribe,
            functions::speech::speech_transcribe_raw,
            functions::speech::speech_warm,
            functions::speech::speech_synthesize,
            functions::bit::get_bit_size,
            functions::bit::get_pack_from_bit,
            functions::bit::search_bits,
            functions::bit::download_bit,
            functions::bit::delete_bit,
            functions::bit::get_installed_bit,
            functions::flow::storage::storage_list,
            functions::flow::storage::storage_user_list,
            functions::flow::storage::storage_add,
            functions::flow::storage::storage_user_add,
            functions::flow::storage::storage_remove,
            functions::flow::storage::storage_user_remove,
            functions::flow::storage::storage_rename,
            functions::flow::storage::storage_user_rename,
            functions::flow::storage::storage_get,
            functions::flow::storage::storage_resource_read,
            functions::flow::storage::storage_user_get,
            functions::flow::storage::storage_to_fullpath,
            functions::flow::storage::storage_user_to_fullpath,
            functions::flow::catalog::get_catalog,
            functions::flow::board::create_board_version,
            functions::flow::board::get_board_version_current,
            functions::flow::board::publish_board_version_current,
            functions::flow::board::get_board_versions,
            functions::flow::board::get_board_version_infos,
            functions::flow::board::close_board,
            functions::flow::board::get_board,
            functions::flow::board::sync_board,
            functions::flow::board::get_open_boards,
            functions::flow::board::undo_board,
            functions::flow::board::redo_board,
            functions::flow::board::execute_command,
            functions::flow::board::execute_commands,
            functions::flow::board::apply_flowscript,
            functions::flow::board::lint_flowscript,
            functions::flow::board::format_flowscript,
            functions::flow::board::redact_flowscript,
            functions::flow::board::check_flowscript_reconcile,
            functions::flow::board::get_flowscript,
            functions::flow::board::render_board_flowscript,
            functions::flow::board::get_flowscript_scoped,
            functions::flow::board::get_flowscript_file,
            functions::flow::board::get_execution_elements,
            functions::flow::board::element_demand,
            functions::flow::board::get_board_run_requirements,
            functions::flow::board::save_board,
            functions::flow::run::execute_board,
            functions::flow::run::execute_event,
            functions::flow::run::list_runs,
            functions::flow::run::get_run_payload,
            functions::flow::run::query_run,
            functions::flow::run::query_run_logs,
            functions::flow::run::count_run_logs,
            functions::flow::run::get_run_log_summary,
            functions::flow::run::cancel_execution,
            functions::flow::event::validate_event,
            functions::flow::event::get_event,
            functions::flow::event::get_events,
            functions::flow::event::get_event_versions,
            functions::flow::event::get_event_timeline,
            functions::flow::event::list_event_runs,
            functions::flow::regression::list_regression_corpus,
            functions::flow::regression::get_regression_corpus_payload,
            functions::flow::regression::promote_regression_fixture,
            functions::flow::regression::delete_regression_fixture,
            functions::flow::regression::get_regression_suite,
            functions::flow::regression::upsert_regression_suite,
            functions::flow::regression::plan_regression_suite_run,
            functions::flow::regression::persist_regression_suite_run,
            functions::flow::regression::list_regression_suite_runs,
            functions::flow::regression::get_regression_suite_run,
            functions::flow::event::upsert_event,
            functions::flow::event::local_trigger_plan,
            functions::flow::event::local_trigger_status,
            functions::flow::event::sync_local_trigger,
            functions::flow::event::verify_trigger_token,
            functions::flow::event::restore_event,
            functions::flow::event::delete_event,
            functions::flow::template::get_template,
            functions::flow::template::get_templates,
            functions::flow::template::get_template_versions,
            functions::flow::template::upsert_template,
            functions::flow::template::push_template_data,
            functions::flow::template::delete_template,
            functions::flow::template::get_template_meta,
            functions::flow::template::push_template_meta,
            functions::ai::copilot::copilot_chat,
            functions::ai::copilot::flowpilot_workflow_benchmark_cases,
            functions::ai::copilot::flowpilot_workflow_benchmark_scorecards,
            functions::ai::copilot::flowpilot_run_workflow_benchmark,
            functions::ai::copilot::cancel_copilot_chat,
            functions::ai::copilot::flowpilot_flow_ir_commit_disposition,
            functions::ai::copilot::flowpilot_create_board_edit_job,
            functions::ai::copilot::flowpilot_list_board_edit_jobs,
            functions::ai::copilot::flowpilot_get_board_edit_job,
            functions::ai::copilot::flowpilot_resolve_board_edit_job,
            functions::ai::copilot::flowpilot_claim_board_edit_job_delivery,
            functions::ai::copilot::flowpilot_ack_board_edit_job_delivery,
            functions::ai::copilot::flowpilot_apply_flow_ir_commit,
            functions::ai::copilot::flowpilot_read_flow_ir_commit_board,
            functions::ai::copilot::global_chat,
            functions::ai::native_tool_bridge::set_native_run_auto_mode,
            functions::ai::native_specialist_tools::flowpilot_capture_home_snapshot,
            functions::ai::native_specialist_tools::flowpilot_capture_widget_snapshot,
            functions::ai::native_specialist_tools::flowpilot_get_widget_proposal,
            functions::ai::native_specialist_tools::flowpilot_resolve_widget_proposal,
            functions::ai::native_specialist_tools::flowpilot_get_home_proposal,
            functions::ai::native_specialist_tools::flowpilot_resolve_home_proposal,
            functions::ai::copilot::global_chat_resume,
            functions::ai::copilot::bot_warm_turn,
            functions::ai::copilot::global_chat_steer,
            functions::ai::copilot::global_chat_take_unconsumed_steering,
            functions::ai::copilot::global_chat_memory_status,
            functions::ai::copilot::global_chat_clear_memory,
            functions::ai::copilot::global_chat_list_memories,
            functions::ai::bot_memory_admin::bot_memory_facts,
            functions::ai::bot_memory_admin::bot_memory_forget,
            functions::ai::bot_memory_admin::bot_memory_entities,
            functions::ai::bot_memory_admin::bot_memory_entity_update,
            functions::ai::bot_memory_admin::bot_memory_entity_merge,
            functions::ai::bot_memory_admin::bot_memory_entity_forget,
            functions::ai::bot_memory_admin::bot_memory_reset,
            functions::ai::copilot::global_chat_delete_memory,
            functions::ai::copilot::copilot_sdk_start,
            functions::ai::copilot::copilot_sdk_stop,
            functions::ai::copilot::copilot_sdk_is_running,
            functions::ai::copilot::copilot_sdk_list_models,
            functions::ai::copilot::copilot_sdk_get_auth_status,
            functions::ai::copilot::copilot_sdk_create_agent_session,
            functions::ai::copilot::flowpilot_agent_backend_start,
            functions::ai::copilot::flowpilot_agent_backend_stop,
            functions::ai::copilot::flowpilot_agent_backend_is_running,
            functions::ai::copilot::flowpilot_agent_backend_list_models,
            functions::ai::copilot::flowpilot_agent_backend_get_auth_status,
            functions::ai::copilot::flowpilot_agent_backend_status,
            functions::ai::copilot::flowpilot_agent_backend_list,
            functions::channel::channel_push,
            realtime::realtime_subscribe,
            realtime::realtime_unsubscribe,
            realtime::realtime_acknowledge,
            functions::a2ui::widget::get_widgets,
            functions::a2ui::widget::get_widget,
            functions::a2ui::widget::create_widget,
            functions::a2ui::widget::update_widget,
            functions::a2ui::widget::cache_widget_version,
            functions::a2ui::widget::cache_widgets,
            functions::a2ui::widget::delete_widget,
            functions::a2ui::widget::create_widget_version,
            functions::a2ui::widget::get_widget_versions,
            functions::a2ui::widget::get_open_widgets,
            functions::a2ui::widget::close_widget,
            functions::a2ui::widget::get_widget_meta,
            functions::a2ui::widget::push_widget_meta,
            functions::a2ui::page::get_pages,
            functions::a2ui::page::get_page,
            functions::a2ui::page::get_local_page_bootstrap,
            functions::a2ui::page::get_page_by_route,
            functions::a2ui::page::create_page,
            functions::a2ui::page::update_page,
            functions::a2ui::page::delete_page,
            functions::a2ui::page::get_open_pages,
            functions::a2ui::page::close_page,
            functions::a2ui::page::get_page_meta,
            functions::a2ui::page::push_page_meta,
            functions::a2ui::route::get_app_routes,
            functions::a2ui::route::get_app_route_by_path,
            functions::a2ui::route::get_default_app_route,
            functions::a2ui::route::set_app_route,
            functions::a2ui::route::set_app_routes,
            functions::a2ui::route::delete_app_route_by_path,
            functions::a2ui::route::delete_app_route_by_event,
            functions::event_sink_commands::remove_event_sink,
            functions::event_sink_commands::get_event_sink,
            functions::event_sink_commands::list_event_sinks,
            functions::event_sink_commands::is_event_sink_active,
            functions::local_bots::local_bots_list,
            functions::local_bots::local_bots_get,
            functions::local_bots::local_bots_create,
            functions::local_bots::local_bots_update,
            functions::local_bots::local_bots_delete,
            functions::local_bots::local_bots_apps,
            functions::local_bots::local_bots_attach_app,
            functions::local_bots::local_bots_detach_app,
            functions::local_bots::local_bots_app_restrictions,
            functions::local_bots::local_bots_set_app_restrictions,
            functions::local_bots::local_bots_secrets,
            functions::local_bots::local_bots_set_secret,
            functions::local_bots::local_bots_delete_secret,
            functions::local_bots::local_bots_export,
            functions::local_bots::local_bots_upload_secrets,
            functions::local_bots::local_bots_rebind,
            functions::local_bots::local_bots_forget,
            functions::local_bots::local_bots_permissions,
            functions::local_bots::local_bots_grant_permission,
            functions::local_bots::local_bots_revoke_permission,
            functions::local_bots::local_bots_clone,
            functions::local_bots::workspace::local_bots_workspace,
            functions::local_bots::moves::local_bots_check_move,
            functions::local_bots::moves::local_bots_move,
            functions::local_bots::local_inbox_conversations,
            functions::local_bots::local_inbox_conversation,
            functions::local_bots::local_inbox_create,
            functions::local_bots::local_inbox_rename,
            functions::local_bots::local_inbox_set_image,
            functions::local_bots::local_inbox_add_members,
            functions::local_bots::local_inbox_set_member_limits,
            functions::local_bots::local_inbox_remove_member,
            functions::local_bots::local_inbox_delete_conversation,
            functions::local_bots::local_inbox_entries,
            functions::local_bots::local_inbox_send,
            functions::local_bots::local_inbox_upload_file,
            functions::local_bots::local_inbox_read_file,
            functions::local_bots::local_inbox_mark_read,
            functions::local_bots::local_inbox_set_pinned,
            functions::local_bots::local_inbox_pins,
            functions::local_bots::local_inbox_pin_message,
            functions::local_bots::local_inbox_unpin_message,
            functions::local_bots::local_inbox_star,
            functions::local_bots::local_inbox_unstar,
            functions::local_bots::local_inbox_stars,
            functions::local_bots::local_inbox_forget,
            functions::local_bots::history::local_inbox_entries_by_position,
            functions::local_bots::history::local_inbox_topic,
            functions::local_bots::history::local_inbox_segments,
            functions::local_bots::notes::local_bots_notes_list,
            functions::local_bots::notes::local_bots_notes_get,
            functions::local_bots::notes::local_bots_notes_update,
            functions::local_bots::history::local_inbox_import_history,
            functions::local_bots::history::local_inbox_write_segment,
            bot_channels::bot_discord_get,
            bot_channels::bot_discord_set,
            bot_channels::bot_discord_remove,
            bot_host::commands::bot_host_turns,
            bot_host::commands::bot_host_poke,
            bot_host::commands::bot_host_e2e_status,
            bot_host::commands::bot_host_e2e_rotate_key,
            functions::inbox_e2e::inbox_e2e_key,
            functions::inbox_e2e::inbox_e2e_seal,
            functions::inbox_e2e::inbox_e2e_seal_secret,
            functions::inbox_e2e::inbox_e2e_open,
            bot_host::commands::bot_host_cancel_turn,
            bot_host::grant_commands::local_bot_tool_grants,
            bot_host::grant_commands::local_bot_put_tool_grant,
            bot_host::connector_commands::local_bot_connectors,
            bot_host::connector_commands::local_bot_create_connector,
            bot_host::connector_commands::local_bot_update_connector,
            bot_host::connector_commands::local_bot_delete_connector,
            bot_host::connector_commands::local_bot_refresh_connector,
            bot_host::mcp_sign_in::local_bot_connector_sign_in,
            bot_host::mcp_sign_in::local_bot_connector_sign_in_finish,
            bot_host::grant_commands::local_bot_delete_tool_grant,
            bot_host::grant_commands::local_bot_answer_approval,
            bot_host::task_commands::local_bot_tasks,
            bot_host::task_commands::local_bot_create_task,
            bot_host::task_commands::local_bot_update_task,
            bot_host::task_commands::local_bot_delete_task,
            bot_host::calendar::bot_calendar_events,
            bot_host::calendar::local_bot_calendar_wake,
            bot_host::calendar::local_bot_set_calendar_wake,
            bot_host::skill_commands::local_bot_skills,
            bot_host::skill_commands::local_bot_create_skill,
            bot_host::skill_commands::local_bot_update_skill,
            bot_host::skill_commands::local_bot_set_skill_status,
            bot_host::skill_commands::local_bot_delete_skill,
            bot_host::skill_commands::local_bot_import_skill,
            bot_host::skill_commands::local_bot_install_skill_package,
            functions::ai::bot_tools::view::bot_computer_view,
            functions::ai::bot_tools::view::bot_computer_stop,
            functions::ai::bot_tools::view::bot_computer_take_over,
            functions::ai::bot_tools::view::bot_computer_hand_back,
            functions::developer::developer_list_projects,
            functions::developer::developer_add_project,
            functions::developer::developer_remove_project,
            functions::developer::developer_list_local_files,
            functions::developer::developer_get_manifest,
            functions::developer::developer_save_manifest,
            functions::developer::developer_open_in_editor,
            functions::developer::developer_get_settings,
            functions::developer::developer_save_settings,
            functions::developer::developer_scaffold_project,
            functions::developer::developer_inspect_node,
            functions::developer::developer_inspect_package,
            functions::developer::developer_find_publish_wasm,
            functions::developer::developer_find_publish_artifacts,
            functions::developer::developer_upload_publish_artifact,
            functions::developer::developer_prepare_widget_preview,
            functions::developer::developer_read_manifest,
            functions::developer::developer_run_node,
            functions::developer::developer_load_into_catalog,
            functions::developer::developer_check_staleness,
            functions::registry::registry_search_packages,
            functions::registry::registry_get_package,
            functions::registry::registry_install_package,
            functions::registry::registry_uninstall_package,
            functions::registry::registry_get_installed_packages,
            functions::registry::registry_is_package_installed,
            functions::registry::registry_get_installed_version,
            functions::registry::registry_update_package,
            functions::registry::registry_check_for_updates,
            functions::registry::registry_load_local,
            functions::registry::registry_init,
            functions::registry::registry_set_auth_token,
            execution_open_auth_session,
            execution_set_auth,
            native_auth::native_auth_read,
            native_auth::native_auth_context,
            native_auth::native_auth_complete_onboarding,
            native_auth::native_auth_write,
            native_auth::native_auth_clear,
            native_auth::native_auth_refresh,
            native_auth::begin_login,
            native_auth::native_auth_logout,
            native_auth::oauth::native_oauth_sync,
            native_auth::oauth::native_oauth_list,
            native_auth::recovery::native_auth_recover_background_work,
            offline_writes::commands::offline_writes_overview,
            offline_writes::commands::offline_writes_set_table,
            offline_writes::commands::offline_writes_remove_table,
            offline_writes::commands::offline_writes_set_prefetch,
            offline_writes::commands::offline_writes_set_limits,
            offline_writes::commands::offline_writes_operations,
            offline_writes::commands::offline_writes_operation_state,
            offline_writes::commands::offline_writes_retry,
            offline_writes::commands::offline_writes_skip,
            offline_writes::commands::offline_writes_keep_both,
            offline_writes::commands::offline_writes_sync_now,
            offline_writes::commands::offline_writes_table_route,
            offline_writes::commands::offline_writes_forget_app,
            functions::registry::registry_cache_widget_bundle,
            functions::registry::registry_describe_widget_policy,
            functions::registry::registry_mint_widget_grant,
            functions::registry::registry_revoke_widget_grants,
            functions::permissions::check_rpa_permissions,
            functions::permissions::request_rpa_permission,
            functions::automation_approval::get_rpa_requirements,
            functions::automation_approval::grant_rpa_automation,
            functions::recording::start_recording,
            functions::recording::pause_recording,
            functions::recording::resume_recording,
            functions::recording::stop_recording,
            functions::recording::get_recording_status,
            functions::recording::get_recorded_actions,
            functions::recording::clear_recorded_actions,
            functions::recording::insert_recording_to_board,
            #[cfg(desktop)]
            functions::browser_engine::browser_engine_status,
            #[cfg(desktop)]
            functions::browser_engine::browser_engine_install_cft,
            #[cfg(desktop)]
            functions::browser_engine::browser_engine_latest_cft,
            #[cfg(desktop)]
            functions::browser_engine::browser_engine_remove_cft,
            functions::statistics::get_board_statistics,
            functions::statistics::get_cached_statistics,
            functions::notifications::get_pending_notification_tap,
            functions::notifications::get_remote_push_token,
            functions::notifications::prepare_notification_attachment,
            functions::device_id::get_stable_device_id,
            functions::feedback::upsert_offline_feedback,
            functions::feedback::get_offline_feedback,
            functions::feedback::get_offline_feedback_stats,
            functions::feedback::delete_offline_feedback,
            functions::telemetry::get_telemetry_settings,
            functions::telemetry::set_telemetry_enabled,
            functions::telemetry::queue_telemetry_event,
            functions::telemetry::queue_updater_interruption,
            functions::telemetry::drain_telemetry_events,
            functions::telemetry::ack_telemetry_events,
            functions::telemetry::set_crash_reports_enabled,
            functions::telemetry::drain_telemetry_errors,
            functions::telemetry::ack_telemetry_errors,
            functions::telemetry::app_start_elapsed_ms,
        ]);

    #[cfg(all(debug_assertions, feature = "devtools"))]
    {
        // The Cargo feature keeps Tauri's synchronous tracing dispatch out of default builds.
        // Retain the runtime opt-in because devtools filter initialization can abort on macOS.
        if std::env::var_os("FLOW_LIKE_ENABLE_DEVTOOLS_PLUGIN").is_some() {
            builder = builder.plugin(tauri_plugin_devtools::init());
        }
    }

    #[cfg(not(debug_assertions))]
    let context = std::thread::spawn(crate::application_context)
        .join()
        .expect("context thread");

    #[cfg(all(debug_assertions, desktop))]
    if tauri::is_dev()
        && let Some(url) = context.config().build.dev_url.as_ref()
    {
        // Tauri's CLI checks the TCP port before launching. Next can accept
        // connections while its first compile exceeds WebKit's navigation timeout.
        eprintln!("Waiting for the desktop frontend at {url}...");
        match prepare_dev_frontend(url) {
            Ok(status) => eprintln!("Desktop frontend responded with {status}"),
            Err(error) => eprintln!("Could not prepare the desktop frontend: {error}"),
        }
    }

    #[cfg(desktop)]
    let context = tray::prepare_start(context);
    #[cfg(not(target_os = "android"))]
    let context = downloads::defer_main_window(context);

    let app = frontend_assets::register(builder, &context)
        .build(context)
        .expect("error while building tauri application");

    #[cfg(target_os = "ios")]
    unsafe {
        unsafe extern "C" {
            fn flow_like_install_ios_app_delegate_callbacks();
        }
        // SAFETY: Tao has created AppDelegate and this is still the main thread.
        // Install push methods before run() enters UIApplicationMain, so UIKit
        // sees them without resetting and releasing its delegate during launch.
        flow_like_install_ios_app_delegate_callbacks();
    }

    app.run(|_app, _event| {
        if matches!(_event, tauri::RunEvent::Exit) {
            device_tunnels::close_all();
            bot_host::withdraw_before_exit(_app);
            #[cfg(desktop)]
            device_models::lock_all();
        }
        #[cfg(desktop)]
        window_layout::on_event(_app, &_event);
        #[cfg(target_os = "macos")]
        tray::on_run_event(_app, &_event);
    });
}

#[cfg(all(debug_assertions, desktop))]
fn prepare_dev_frontend(url: &tauri::Url) -> reqwest::Result<reqwest::StatusCode> {
    let response = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(180))
        .build()?
        .get(url.clone())
        .send()?;
    let status = response.status();
    // Next streams HTML, so headers alone do not mean the page is ready.
    response.bytes()?;
    Ok(status)
}

pub(crate) fn application_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

#[cfg(desktop)]
fn handle_instance(app: &AppHandle, args: Vec<String>, _cwd: String) {
    if tray::second_start_shows_window(&args) {
        tray::open_main_window(app);
    }

    println!(
        "a new app instance was opened with {} argument(s); the deep link event was already triggered",
        args.len()
    );
}

#[cfg(desktop)]
#[tauri::command]
fn restart_app(app_handle: AppHandle) {
    let mut env = app_handle.env();
    if tray::without_hidden_start(&mut env.args_os) {
        app_handle.cleanup_before_exit();
        tauri::process::restart(&env);
    }
    app_handle.restart();
}

#[cfg(not(desktop))]
#[tauri::command]
fn restart_app(_app_handle: AppHandle) {
    // The updater is not registered on mobile targets.
}
