mod curve;
mod hid_logitech;
mod hid_rog;
mod hid_symm;
mod model;
mod place;
mod pnp_battery;
mod settings;
mod startup;
mod windows_bt;

use hid_symm::SymmCache;
use hidapi::HidApi;
use model::{DeviceView, Settings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use windows::Win32::Foundation::HWND;
use windows_bt::AirpodsCache;

struct AppState {
    settings: Mutex<Settings>,
    devices: Mutex<Vec<DeviceView>>,
    symm: Mutex<SymmCache>,
    airpods: AirpodsCache,
    manual: AtomicBool,
    dismissed: AtomicBool,
    battery_item: Mutex<Option<CheckMenuItem<tauri::Wry>>>,
    startup_item: Mutex<Option<CheckMenuItem<tauri::Wry>>>,
}

#[tauri::command]
fn get_devices(state: tauri::State<AppState>) -> Vec<DeviceView> {
    state.devices.lock().map(|g| g.clone()).unwrap_or_default()
}

#[tauri::command]
fn get_settings(state: tauri::State<AppState>) -> Settings {
    state.settings.lock().map(|g| g.clone()).unwrap_or_default()
}

#[tauri::command]
fn set_placement(app: AppHandle, state: tauri::State<AppState>, placement: String) -> Result<Settings, String> {
    let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
    settings.placement = placement;
    *settings = settings.clone().normalized();
    settings::save(&app, &settings)?;
    state.dismissed.store(false, Ordering::Relaxed);
    if let Some(window) = app.get_webview_window("overlay") {
        if settings.placement == "start" {
            state.manual.store(false, Ordering::Relaxed);
            place::apply(&window, "start");
            if place::start_menu_open() {
                let _ = window.show();
                place::apply(&window, "start");
            } else {
                let _ = window.hide();
            }
        } else {
            state.manual.store(true, Ordering::Relaxed);
            show_on_taskbar(&window);
        }
    }
    let _ = app.emit("settings", settings.clone());
    Ok(settings.clone())
}

#[tauri::command]
fn set_battery_icon(app: AppHandle, state: tauri::State<AppState>, enabled: bool) -> Result<Settings, String> {
    let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
    settings.battery_icon = enabled;
    settings::save(&app, &settings)?;
    let saved = settings.clone();
    drop(settings);
    sync_battery_item(&app, saved.battery_icon);
    let _ = app.emit("settings", saved.clone());
    Ok(saved)
}

#[tauri::command]
fn set_launch_at_startup(
    app: AppHandle,
    state: tauri::State<AppState>,
    enabled: bool,
) -> Result<Settings, String> {
    startup::apply(enabled)?;
    let mut settings = state.settings.lock().map_err(|e| e.to_string())?;
    settings.launch_at_startup = enabled;
    settings::save(&app, &settings)?;
    let saved = settings.clone();
    drop(settings);
    sync_startup_item(&app, saved.launch_at_startup);
    let _ = app.emit("settings", saved.clone());
    Ok(saved)
}

fn sync_battery_item(app: &AppHandle, enabled: bool) {
    if let Ok(slot) = app.state::<AppState>().battery_item.lock() {
        if let Some(item) = slot.as_ref() {
            let _ = item.set_checked(enabled);
        }
    }
}

fn sync_startup_item(app: &AppHandle, enabled: bool) {
    if let Ok(slot) = app.state::<AppState>().startup_item.lock() {
        if let Some(item) = slot.as_ref() {
            let _ = item.set_checked(enabled);
        }
    }
}

#[tauri::command]
fn taskbar_centered() -> bool {
    place::taskbar_centered()
}

#[tauri::command]
fn get_theme() -> Theme {
    Theme {
        dark: !apps_use_light_theme(),
        accent: accent_color(),
    }
}

#[derive(serde::Serialize)]
struct Theme {
    dark: bool,
    accent: String,
}

fn apps_use_light_theme() -> bool {
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        windows::Win32::System::Registry::RegGetValueW(
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
            windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            windows::core::w!("AppsUseLightTheme"),
            windows::Win32::System::Registry::RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    status.is_ok() && value == 1
}

fn accent_color() -> String {
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        windows::Win32::System::Registry::RegGetValueW(
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
            windows::core::w!("Software\\Microsoft\\Windows\\DWM"),
            windows::core::w!("AccentColor"),
            windows::Win32::System::Registry::RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return "#60cdff".into();
    }
    format!(
        "#{:02x}{:02x}{:02x}",
        value & 0xff,
        (value >> 8) & 0xff,
        (value >> 16) & 0xff
    )
}

#[tauri::command]
fn hide_overlay(app: AppHandle) {
    let state = app.state::<AppState>();
    state.manual.store(false, Ordering::Relaxed);
    state.dismissed.store(true, Ordering::Relaxed);
    if let Some(window) = app.get_webview_window("overlay") {
        let _ = window.hide();
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            reveal(app);
        }))
        .setup(|app| {
            let settings = settings::load(app.handle());
            let airpods = AirpodsCache::default();
            windows_bt::start_airpods_watcher(airpods.clone());
            let _ = startup::apply(settings.launch_at_startup);
            app.manage(AppState {
                settings: Mutex::new(settings.clone()),
                devices: Mutex::new(Vec::new()),
                symm: Mutex::new(SymmCache::default()),
                airpods,
                manual: AtomicBool::new(settings.placement != "start"),
                dismissed: AtomicBool::new(false),
                battery_item: Mutex::new(None),
                startup_item: Mutex::new(None),
            });
            build_tray(app.handle())?;
            if let Some(window) = app.get_webview_window("overlay") {
                place::apply(&window, &settings.placement);
                if settings.placement == "start" {
                    let _ = window.hide();
                } else {
                    show_on_taskbar(&window);
                }
            }
            spawn_poller(app.handle().clone());
            spawn_start_watch(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_devices,
            get_settings,
            get_theme,
            taskbar_centered,
            set_placement,
            set_battery_icon,
            set_launch_at_startup,
            hide_overlay
        ])
        .run(tauri::generate_context!())
        .expect("periph");
}

fn reveal(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("overlay") {
        let placement = app
            .state::<AppState>()
            .settings
            .lock()
            .map(|g| g.placement.clone())
            .unwrap_or_else(|_| "taskbar".into());
        let state = app.state::<AppState>();
        state.manual.store(true, Ordering::Relaxed);
        state.dismissed.store(false, Ordering::Relaxed);
        if placement == "start" {
            place::apply(&window, &placement);
            let _ = window.show();
            place::apply(&window, &placement);
            let _ = window.set_focus();
        } else {
            show_on_taskbar(&window);
        }
    }
}

fn overlay_hwnd(window: &WebviewWindow) -> Option<HWND> {
    window.hwnd().ok().map(|hwnd| HWND(hwnd.0))
}

fn show_on_taskbar(window: &WebviewWindow) {
    if place::taskbar_apparent(overlay_hwnd(window)) {
        place::apply(window, "taskbar");
        if place::is_foreground(window) || window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        }
        let _ = window.show();
        place::show_noactivate(window);
        place::apply(window, "taskbar");
        place::show_noactivate(window);
    } else {
        let _ = window.hide();
    }
}

fn spawn_start_watch(app: AppHandle) {
    std::thread::spawn(move || {
        let mut was_open = false;
        let mut last_stick = std::time::Instant::now() - Duration::from_secs(3);
        let mut hold_until = std::time::Instant::now();
        let mut centered = place::taskbar_centered();
        loop {
            let placement = app
                .state::<AppState>()
                .settings
                .lock()
                .map(|g| g.placement.clone())
                .unwrap_or_else(|_| "taskbar".into());
            if placement == "start" {
                let open = place::start_menu_open();
                let state = app.state::<AppState>();
                if open && !was_open {
                    state.dismissed.store(false, Ordering::Relaxed);
                }
                if let Some(window) = app.get_webview_window("overlay") {
                    if open && !state.dismissed.load(Ordering::Relaxed) {
                        if !was_open || !window.is_visible().unwrap_or(false) {
                            place::apply(&window, "start");
                            let _ = window.show();
                            place::apply(&window, "start");
                        } else {
                            place::stick(&window, "start");
                        }
                    } else if !open && was_open {
                        state.manual.store(false, Ordering::Relaxed);
                        let _ = window.hide();
                    } else if !open && !state.manual.load(Ordering::Relaxed) {
                        let _ = window.hide();
                    }
                }
                was_open = open;
                std::thread::sleep(Duration::from_millis(300));
            } else {
                let open = place::start_menu_open();
                if open != was_open {
                    hold_until = std::time::Instant::now() + Duration::from_millis(1800);
                }
                was_open = open;
                let dismissed = app.state::<AppState>().dismissed.load(Ordering::Relaxed);
                let now_centered = place::taskbar_centered();
                if now_centered != centered {
                    centered = now_centered;
                    let _ = app.emit("taskbar-centered", centered);
                    if let Some(window) = app.get_webview_window("overlay") {
                        if window.is_visible().unwrap_or(false) {
                            place::apply(&window, "taskbar");
                        }
                    }
                }
                if let Some(window) = app.get_webview_window("overlay") {
                    if place::taskbar_apparent(overlay_hwnd(&window)) && !dismissed {
                        if !window.is_visible().unwrap_or(false) {
                            show_on_taskbar(&window);
                            last_stick = std::time::Instant::now();
                        } else if place::is_foreground(&window) {
                            show_on_taskbar(&window);
                            last_stick = std::time::Instant::now();
                        } else {
                            place::raise(&window);
                            if last_stick.elapsed() >= Duration::from_secs(2) {
                                place::stick(&window, "taskbar");
                                last_stick = std::time::Instant::now();
                            }
                        }
                    } else if window.is_visible().unwrap_or(false) {
                        let _ = window.hide();
                    }
                }
                let holding = std::time::Instant::now() < hold_until;
                std::thread::sleep(Duration::from_millis(if holding { 16 } else { 32 }));
            }
        }
    });
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let battery_on = app
        .state::<AppState>()
        .settings
        .lock()
        .map(|g| g.battery_icon)
        .unwrap_or(true);
    let battery = CheckMenuItem::with_id(app, "battery", "Afficher batterie", true, battery_on, None::<&str>)?;
    let startup_on = app
        .state::<AppState>()
        .settings
        .lock()
        .map(|g| g.launch_at_startup)
        .unwrap_or(true);
    let startup = CheckMenuItem::with_id(
        app,
        "startup",
        "Lancer au démarrage",
        true,
        startup_on,
        None::<&str>,
    )?;
    let taskbar = MenuItem::with_id(app, "taskbar", "Barre des tâches", true, None::<&str>)?;
    let start = MenuItem::with_id(app, "start", "Menu Windows", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quitter", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&battery, &startup, &taskbar, &start, &quit])?;
    if let Ok(mut slot) = app.state::<AppState>().battery_item.lock() {
        *slot = Some(battery);
    }
    if let Ok(mut slot) = app.state::<AppState>().startup_item.lock() {
        *slot = Some(startup);
    }
    let icon = app.default_window_icon().cloned();
    let mut tray = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("Periph")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "battery" => {
                let enabled = app
                    .state::<AppState>()
                    .settings
                    .lock()
                    .map(|g| !g.battery_icon)
                    .unwrap_or(true);
                let _ = set_battery_icon(app.clone(), app.state(), enabled);
            }
            "startup" => {
                let enabled = app
                    .state::<AppState>()
                    .settings
                    .lock()
                    .map(|g| !g.launch_at_startup)
                    .unwrap_or(true);
                let _ = set_launch_at_startup(app.clone(), app.state(), enabled);
            }
            "taskbar" => {
                let _ = set_placement(app.clone(), app.state(), "taskbar".into());
            }
            "start" => {
                let _ = set_placement(app.clone(), app.state(), "start".into());
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                reveal(tray.app_handle());
            }
        });
    if let Some(icon) = icon {
        tray = tray.icon(icon);
    }
    tray.build(app)?;
    Ok(())
}

fn spawn_poller(app: AppHandle) {
    std::thread::spawn(move || {
        let mut api = HidApi::new().ok();
        let mut previous = Vec::new();
        loop {
            if api.is_none() {
                api = HidApi::new().ok();
            }
            if let Some(api) = api.as_mut() {
                let _ = api.refresh_devices();
            }
            let devices = collect(&app, api.as_ref());
            if devices != previous {
                if let Ok(mut slot) = app.state::<AppState>().devices.lock() {
                    *slot = devices.clone();
                }
                let _ = app.emit("devices", devices.clone());
                previous = devices;
            }
            std::thread::sleep(Duration::from_secs(10));
        }
    });
}

fn collect(app: &AppHandle, api: Option<&HidApi>) -> Vec<DeviceView> {
    let state = app.state::<AppState>();
    let mut devices = Vec::new();
    if let Some(api) = api {
        devices.extend(hid_logitech::scan(api));
        devices.extend(hid_rog::scan(api));
        devices.extend(hid_symm::scan(api, &state.symm));
    }
    if let Some(pods) = state.airpods.snapshot() {
        devices.push(pods);
    }
    let pnp = pnp_battery::scan();
    for item in pnp.devices {
        merge_reading(&mut devices, item);
    }
    for item in windows_bt::paired_with_battery(&pnp.live_names, &devices) {
        merge_reading(&mut devices, item);
    }
    devices
}

fn merge_reading(devices: &mut Vec<DeviceView>, item: DeviceView) {
    if let Some(current) = devices.iter_mut().find(|d| similar(&d.name, &item.name)) {
        if current.percent.is_none() && item.percent.is_some() {
            current.percent = item.percent;
            current.detail = None;
        }
    } else {
        devices.push(item);
    }
}

fn input_name(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !matches!(*word, "logitech" | "logi" | "asus" | "keyboard" | "clavier" | "mouse" | "souris" | "wireless" | "bluetooth"))
        .collect()
}

fn similar(a: &str, b: &str) -> bool {
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    if matches!(windows_bt::classify(&a), "keyboard" | "mouse")
        || matches!(windows_bt::classify(&b), "keyboard" | "mouse")
    {
        let key = input_name(&a);
        return a == b || (!key.is_empty() && key == input_name(&b));
    }
    a == b || a.contains(&b) || b.contains(&a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_windows_names_without_merging_different_mx_models() {
        assert!(similar("Logitech MX Master 3S Mouse", "MX Master 3S"));
        assert!(similar("MX Keys S", "MX Keys S Keyboard"));
        assert!(!similar("MX Keys", "MX Keys Mini"));
        assert!(!similar("MX Master 3", "MX Master 3S"));
        assert!(!similar("Keyboard", "Keyboard K380"));
    }

    #[test]
    fn windows_percentage_complements_hid_charging_status() {
        let hid = DeviceView {
            id: "hid".into(), name: "MX Keys".into(), kind: "keyboard".into(),
            percent: None, detail: Some("Bon".into()), charging: true, full: false, stale: false,
        };
        let mut devices = vec![hid.clone()];
        merge_reading(&mut devices, DeviceView {
            name: "Logitech MX Keys Keyboard".into(), percent: Some(62), charging: false, ..hid
        });
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].percent, Some(62));
        assert_eq!(devices[0].detail, None);
        assert!(devices[0].charging);
    }
}
