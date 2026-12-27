#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;
mod proto;
mod store;
mod win;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, RunEvent, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_dialog::DialogExt;

use engine::{Engine, Event, Snapshot};

static AUTOSTART: AtomicBool = AtomicBool::new(false);
static LAST_POSITION: Mutex<Option<PhysicalPosition<i32>>> = Mutex::new(None);

#[derive(Serialize)]
struct UiState {
    #[serde(flatten)]
    snapshot: Snapshot,
    autostart: bool,
    version: &'static str,
}

fn ui_state(engine: &Engine) -> serde_json::Value {
    serde_json::to_value(UiState {
        snapshot: engine.snapshot(),
        autostart: AUTOSTART.load(Ordering::Relaxed),
        version: env!("CARGO_PKG_VERSION"),
    })
    .unwrap_or_default()
}

// ------------------------------------------------------------------ window

fn show_window(app: &AppHandle) {
    // Whoever opens the window wants to see the truth: check the connections now.
    if let Some(engine) = app.try_state::<Arc<Engine>>() {
        engine.refresh();
    }
    let app = app.clone();
    let _ = app.clone().run_on_main_thread(move || {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
            return;
        }
        let built = WebviewWindowBuilder::new(&app, "main", WebviewUrl::App("index.html".into()))
            .title("Harbor")
            .inner_size(400.0, 660.0)
            .resizable(false)
            .maximizable(false)
            .decorations(false)
            .shadow(true)
            .center()
            .visible(false)
            .build();
        let Ok(w) = built else { return };
        if let Some(pos) = *LAST_POSITION.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = w.set_position(pos);
        }
        let engine = app.state::<Arc<Engine>>().inner().clone();
        w.on_window_event(move |e| match e {
            WindowEvent::Moved(pos) => {
                // A minimised window reports a far-away position; ignore it.
                if pos.x > -10000 && pos.y > -10000 {
                    *LAST_POSITION.lock().unwrap_or_else(|e| e.into_inner()) = Some(*pos);
                }
            }
            // With the window gone nobody is looking at the Add device screen.
            WindowEvent::Destroyed => engine.set_pairing_mode(false),
            _ => {}
        });
        // The page shows the window once it has drawn; this is the safety net.
        let fallback = w.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(1500));
            let _ = fallback.show();
        });
    });
}

/// Handles a launch (first or repeated): `[--tray] [--to <device id>] [files…]`.
fn handle_launch(app: &AppHandle, args: &[String]) {
    let engine = app.state::<Arc<Engine>>().inner().clone();
    let mut tray = false;
    let mut to = None;
    let mut paths = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tray" => tray = true,
            "--to" => to = it.next().cloned(),
            #[cfg(debug_assertions)]
            "--do" => {
                let action = it.next().cloned().unwrap_or_default();
                debug_do(app, &engine, &action, it.next().map(String::as_str));
                tray = true;
            }
            other => {
                let p = PathBuf::from(other);
                if p.exists() {
                    paths.push(p);
                }
            }
        }
    }
    if !paths.is_empty() {
        let target = to.or_else(|| engine.snapshot().target);
        if let Some(target) = target {
            engine.send(&target, paths);
        }
        show_window(app);
    } else if !tray {
        show_window(app);
    }
}

/// Scripted control for testing a development build: `--do <action> [argument]`.
#[cfg(debug_assertions)]
fn debug_do(app: &AppHandle, engine: &Arc<Engine>, action: &str, arg: Option<&str>) {
    let snapshot = engine.snapshot();
    let first_or = |list: Vec<String>| match arg {
        Some(a) if a != "first" => Some(a.to_string()),
        _ => list.into_iter().next(),
    };
    match action {
        "show" => show_window(app),
        "page" => {
            let _ = app.emit("goto", arg.unwrap_or("home"));
        }
        "pairing-on" => engine.set_pairing_mode(true),
        "pairing-off" => engine.set_pairing_mode(false),
        "pair" => {
            if let Some(id) = first_or(snapshot.nearby.iter().map(|n| n.id.clone()).collect()) {
                engine.start_pairing(&id);
            }
        }
        "cancel-pair" => engine.cancel_pairing(),
        "accept-pair" => engine.answer_pairing(true),
        "decline-pair" => engine.answer_pairing(false),
        "remove" => {
            if let Some(id) = first_or(snapshot.devices.iter().map(|d| d.id.clone()).collect()) {
                engine.remove_device(&id);
            }
        }
        "cancel" => {
            if let Some(id) = first_or(snapshot.transfers.iter().map(|t| t.id.clone()).collect()) {
                engine.cancel_transfer(&id);
            }
        }
        "dump" => {
            if let Some(path) = arg {
                let _ = std::fs::write(path, ui_state(engine).to_string());
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- commands

type Eng<'a> = State<'a, Arc<Engine>>;

#[tauri::command]
fn get_state(engine: Eng) -> serde_json::Value {
    ui_state(&engine)
}

#[tauri::command]
fn ready(window: WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

#[tauri::command]
fn minimize(window: WebviewWindow) {
    let _ = window.minimize();
}

#[tauri::command]
fn close(window: WebviewWindow) {
    let _ = window.close();
}

#[tauri::command]
fn set_pairing_mode(engine: Eng, on: bool) {
    engine.set_pairing_mode(on);
}

#[tauri::command]
fn start_pairing(engine: Eng, id: String) {
    engine.start_pairing(&id);
}

#[tauri::command]
fn cancel_pairing(engine: Eng) {
    engine.cancel_pairing();
}

#[tauri::command]
fn answer_pairing(engine: Eng, accept: bool) {
    engine.answer_pairing(accept);
}

#[tauri::command]
fn set_target(engine: Eng, id: String) {
    engine.set_target(&id);
}

#[tauri::command]
fn send_paths(engine: Eng, device: String, paths: Vec<String>) {
    engine.send(&device, paths.into_iter().map(PathBuf::from).collect());
}

#[tauri::command]
fn send_clipboard(engine: Eng, device: String) -> bool {
    let files = win::clipboard_files();
    let any = !files.is_empty();
    engine.send(&device, files);
    any
}

#[tauri::command]
fn pick_files(app: AppHandle, window: WebviewWindow, engine: Eng, device: String) {
    let engine = engine.inner().clone();
    app.dialog().file().set_parent(&window).set_title("Send files").pick_files(move |picked| {
        if let Some(files) = picked {
            engine.send(&device, files.into_iter().filter_map(|f| f.into_path().ok()).collect());
        }
    });
}

#[tauri::command]
fn pick_folder(app: AppHandle, window: WebviewWindow, engine: Eng, device: String) {
    let engine = engine.inner().clone();
    app.dialog().file().set_parent(&window).set_title("Send a folder").pick_folders(move |picked| {
        if let Some(folders) = picked {
            engine.send(&device, folders.into_iter().filter_map(|f| f.into_path().ok()).collect());
        }
    });
}

#[tauri::command]
fn cancel_transfer(engine: Eng, id: String) {
    engine.cancel_transfer(&id);
}

#[tauri::command]
fn open_transfer(engine: Eng, id: String) {
    if let Some(path) = engine.transfer_path(&id) {
        if path.exists() {
            let _ = tauri_plugin_opener::open_path(path, None::<&str>);
        }
    }
}

#[tauri::command]
fn reveal_transfer(engine: Eng, id: String) {
    match engine.transfer_path(&id) {
        Some(path) if path.exists() => {
            let _ = tauri_plugin_opener::reveal_item_in_dir(path);
        }
        _ => {
            let _ = tauri_plugin_opener::open_path(engine.download_dir(), None::<&str>);
        }
    }
}

#[tauri::command]
fn open_downloads(engine: Eng) {
    let dir = engine.download_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = tauri_plugin_opener::open_path(dir, None::<&str>);
}

#[tauri::command]
fn clear_history(engine: Eng) {
    engine.clear_history();
}

#[tauri::command]
fn remove_device(engine: Eng, id: String) {
    engine.remove_device(&id);
}

#[tauri::command]
fn set_name(engine: Eng, name: String) {
    engine.set_name(&name);
}

#[tauri::command]
fn choose_download_dir(app: AppHandle, window: WebviewWindow, engine: Eng) {
    let engine = engine.inner().clone();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("Where should received files go?")
        .set_directory(engine.download_dir())
        .pick_folder(move |picked| {
            if let Some(Ok(dir)) = picked.map(|f| f.into_path()) {
                engine.set_download_dir(Some(dir.to_string_lossy().into_owned()));
            }
        });
}

#[tauri::command]
fn set_autostart(app: AppHandle, engine: Eng, on: bool) {
    win::set_autostart(on);
    AUTOSTART.store(win::autostart(), Ordering::Relaxed);
    let _ = app.emit("state", ui_state(&engine));
}

// -------------------------------------------------------------------- main

enum Ui {
    State,
    Devices,
    Received { name: String, from: String, items: u64, path: Option<String> },
    PairRequest,
}

/// Turns engine events into window updates, shell updates and notifications.
fn ui_loop(app: AppHandle, engine: Arc<Engine>, rx: mpsc::Receiver<Ui>) {
    while let Ok(first) = rx.recv() {
        let mut state = false;
        let mut pending = vec![first];
        pending.extend(rx.try_iter());
        for ev in pending {
            match ev {
                Ui::State => state = true,
                Ui::Devices => win::sync_send_to(&engine.devices()),
                // A phone or tablet asks to pair: bring the question to the user.
                Ui::PairRequest => {
                    state = true;
                    show_window(&app);
                }
                Ui::Received { name, from, items, path } => {
                    let title = if items > 1 { format!("{name} + {} more", items - 1) } else { name };
                    let folder = engine.download_dir();
                    win::toast(&title, &format!("From {from}"), move || match &path {
                        Some(p) if PathBuf::from(p).exists() => {
                            let _ = tauri_plugin_opener::reveal_item_in_dir(p);
                        }
                        _ => {
                            let _ = tauri_plugin_opener::open_path(&folder, None::<&str>);
                        }
                    });
                }
            }
        }
        if state && app.get_webview_window("main").is_some() {
            let _ = app.emit("state", ui_state(&engine));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "open", "Open Harbor", true, None::<&str>)?,
            &MenuItem::with_id(app, "folder", "Open received files", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "quit", "Quit Harbor", true, None::<&str>)?,
        ],
    )?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Harbor")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id.as_ref() {
            "open" => show_window(app),
            "folder" => {
                let dir = app.state::<Arc<Engine>>().download_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = tauri_plugin_opener::open_path(dir, None::<&str>);
            }
            "quit" => {
                app.state::<Arc<Engine>>().shutdown();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            handle_launch(app, argv.get(1..).unwrap_or(&[]));
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            get_state,
            ready,
            minimize,
            close,
            set_pairing_mode,
            start_pairing,
            cancel_pairing,
            answer_pairing,
            set_target,
            send_paths,
            send_clipboard,
            pick_files,
            pick_folder,
            cancel_transfer,
            open_transfer,
            reveal_transfer,
            open_downloads,
            clear_history,
            remove_device,
            set_name,
            choose_download_dir,
            set_autostart,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let (tx, rx) = mpsc::channel::<Ui>();
            let tx: Mutex<Sender<Ui>> = Mutex::new(tx);
            let engine = Engine::new(Box::new(move |ev| {
                let msg = match ev {
                    Event::State => Ui::State,
                    Event::Devices => Ui::Devices,
                    Event::PairRequest => Ui::PairRequest,
                    Event::Received { name, from, items, path } => Ui::Received { name, from, items, path },
                };
                let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(msg);
            }));
            app.manage(engine.clone());

            if win::shell_integration() {
                if !cfg!(debug_assertions) {
                    if engine.autostart_decided() {
                        win::refresh_autostart();
                    } else {
                        win::set_autostart(true);
                    }
                }
                let icon = store::data_dir().join("icon.png");
                let _ = std::fs::create_dir_all(store::data_dir());
                let _ = std::fs::write(&icon, include_bytes!("../icons/128x128.png"));
                win::register_for_notifications(&icon);
                win::sync_send_to(&engine.devices());
            }
            AUTOSTART.store(win::autostart(), Ordering::Relaxed);

            setup_tray(&handle)?;
            let (h, e) = (handle.clone(), engine.clone());
            thread::spawn(move || ui_loop(h, e, rx));
            engine.start();
            handle_launch(&handle, &args);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to start Harbor")
        .run(|_app, event| {
            if let RunEvent::ExitRequested { api, code, .. } = event {
                // Closing the window keeps Harbor running in the tray.
                if code.is_none() {
                    api.prevent_exit();
                }
            }
        });
}
