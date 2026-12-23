use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{PhysicalPosition, PhysicalSize, WebviewWindow};
use windows::core::{w, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMNCRP_DISABLED, DWMNCRP_USEWINDOWSTYLE,
    DWMNCRENDERINGPOLICY, DWMWA_BORDER_COLOR, DWMWA_CLOAKED, DWMWA_COLOR_NONE,
    DWMWA_NCRENDERING_POLICY, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, GetMonitorInfoW, MonitorFromWindow, SetWindowRgn, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCondition, TreeScope_Descendants,
    UIA_AutomationIdPropertyId,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETTASKBARPOS, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, FindWindowExW, FindWindowW, GetAncestor, GetForegroundWindow,
    GetSystemMetrics,
    GetWindowRect, GetWindowThreadProcessId, IsChild, IsWindowVisible, ShowWindow, WindowFromPoint,
    GetClassNameW, GetWindowLongW, SetWindowLongPtrW, SetWindowLongW, SetWindowPos,
    SystemParametersInfoW, GA_ROOT, SW_SHOWNOACTIVATE, GWL_EXSTYLE, GWL_STYLE, GWLP_HWNDPARENT,
    GWLP_WNDPROC, HWND_TOPMOST,
    SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOOWNERZORDER, SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_NCACTIVATE,
    WM_NCPAINT, WNDPROC, WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};
const START_MENU_WIDTH: i32 = 858;
static CHROME_PREV: AtomicIsize = AtomicIsize::new(0);
static CHROME_TASKBAR: AtomicBool = AtomicBool::new(false);
static START_VISUAL: Mutex<Option<(Instant, isize, RECT)>> = Mutex::new(None);

pub fn apply(window: &WebviewWindow, placement: &str) {
    let taskbar_mode = placement != "start";
    let _ = window.set_shadow(false);
    let _ = window.set_ignore_cursor_events(taskbar_mode);
    let _ = window.set_focusable(!taskbar_mode);
    let _ = window.set_skip_taskbar(true);
    let _ = window.set_background_color(Some(tauri::window::Color(0, 0, 0, 0)));
    strip_frame(window);
    seal_chrome(window, taskbar_mode);
    let (width, height) = if taskbar_mode {
        let taskbar = taskbar_rect();
        let bar_h = (taskbar.bottom - taskbar.top).max(32);
        (px(860), bar_h)
    } else {
        (px(320), px(460))
    };
    let _ = window.set_size(PhysicalSize::new(width as u32, height as u32));
    fit_outer(window, width, height, taskbar_mode);
    let outer = outer_size(window).unwrap_or((width, height));
    let (x, y) = position(placement, outer.0, outer.1);
    let _ = window.set_position(PhysicalPosition::new(x, y));
    clamp_taskbar(window, taskbar_mode);
    round_window(window, taskbar_mode);
    if taskbar_mode {
        clear_clip(window);
    } else {
        clip_round(window, px(8));
    }
    if taskbar_mode {
        own_taskbar(window);
    } else {
        clear_owner(window);
    }
    raise(window);
}

pub fn taskbar_apparent(overlay: Option<HWND>) -> bool {
    let Some(tray) = taskbar_hwnd() else {
        return false;
    };
    unsafe {
        if !IsWindowVisible(tray).as_bool() || window_cloaked(tray) {
            return false;
        }
        let mut tray_rect = RECT::default();
        if GetWindowRect(tray, &mut tray_rect).is_err() {
            return false;
        }
        let Some(monitor) = monitor_rect(tray) else {
            return false;
        };
        let visible_left = tray_rect.left.max(monitor.left);
        let visible_top = tray_rect.top.max(monitor.top);
        let visible_right = tray_rect.right.min(monitor.right);
        let visible_bottom = tray_rect.bottom.min(monitor.bottom);
        let visible_w = visible_right - visible_left;
        let visible_h = visible_bottom - visible_top;
        let tray_w = (tray_rect.right - tray_rect.left).max(1);
        let tray_h = (tray_rect.bottom - tray_rect.top).max(1);
        if visible_w * 2 < tray_w || visible_h * 2 < tray_h {
            return false;
        }
        let point = windows::Win32::Foundation::POINT {
            x: visible_left + visible_w / 2,
            y: visible_top + visible_h / 2,
        };
        let hit = WindowFromPoint(point);
        if hit.0.is_null() {
            return false;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let root = if root.0.is_null() { hit } else { root };
        if belongs_to_taskbar(hit, tray) || belongs_to_taskbar(root, tray) {
            return true;
        }
        overlay.is_some_and(|hwnd| hit == hwnd || root == hwnd)
    }
}

fn belongs_to_taskbar(hwnd: HWND, tray: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    if hwnd == tray || unsafe { IsChild(tray, hwnd) }.as_bool() {
        return true;
    }
    let class = window_class(hwnd);
    matches!(
        class.as_str(),
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Composition.DesktopWindowContentBridge"
            | "XamlExplorerHostIslandWindow"
            | "Windows.UI.Input.InputSite.WindowClass"
    )
}

fn window_class(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn monitor_rect(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.0.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        Some(info.rcMonitor)
    }
}

fn window_cloaked(hwnd: HWND) -> bool {
    let mut cloak = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloak as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloak != 0
    }
}

pub fn stick(window: &WebviewWindow, placement: &str) {
    let taskbar_mode = placement != "start";
    let _ = window.set_ignore_cursor_events(taskbar_mode);
    let _ = window.set_focusable(!taskbar_mode);
    let _ = window.set_skip_taskbar(true);
    strip_frame(window);
    seal_chrome(window, taskbar_mode);
    if taskbar_mode {
        if let Some((width, height)) = outer_size(window) {
            let (x, y) = position("taskbar", width, height);
            let _ = window.set_position(PhysicalPosition::new(x, y));
            clamp_taskbar(window, true);
        }
        own_taskbar(window);
    } else {
        clear_owner(window);
    }
    raise(window);
}

fn seal_chrome(window: &WebviewWindow, taskbar_mode: bool) {
    let window = window.clone();
    let scheduled = window.clone();
    let _ = scheduled.run_on_main_thread(move || {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        let hwnd = HWND(hwnd.0);
        unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let next = if taskbar_mode {
                (ex | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) & !WS_EX_APPWINDOW.0
            } else {
                (ex | WS_EX_TOOLWINDOW.0) & !(WS_EX_APPWINDOW.0 | WS_EX_NOACTIVATE.0)
            };
            if next != ex {
                SetWindowLongW(hwnd, GWL_EXSTYLE, next as i32);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
            hook_chrome(hwnd, taskbar_mode);
        }
    });
}

unsafe extern "system" fn chrome_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if CHROME_TASKBAR.load(Ordering::Relaxed) && (msg == WM_NCPAINT || msg == WM_NCACTIVATE) {
        return LRESULT(if msg == WM_NCACTIVATE { 1 } else { 0 });
    }
    let prev = CHROME_PREV.load(Ordering::Relaxed);
    if prev == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let prev_proc: WNDPROC = std::mem::transmute(prev);
    CallWindowProcW(prev_proc, hwnd, msg, wparam, lparam)
}

fn hook_chrome(hwnd: HWND, taskbar_mode: bool) {
    CHROME_TASKBAR.store(taskbar_mode, Ordering::Relaxed);
    unsafe {
        if CHROME_PREV.load(Ordering::Relaxed) == 0 {
            let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, chrome_proc as *const () as isize);
            if prev != 0 {
                CHROME_PREV.store(prev, Ordering::Relaxed);
            }
        }
        let policy = if taskbar_mode {
            DWMNCRP_DISABLED
        } else {
            DWMNCRP_USEWINDOWSTYLE
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&policy as *const DWMNCRENDERINGPOLICY).cast(),
            std::mem::size_of_val(&policy) as u32,
        );
    }
}

fn clear_clip(window: &WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    unsafe {
        let _ = SetWindowRgn(HWND(hwnd.0), None, true);
    }
}

fn clip_round(window: &WebviewWindow, radius: i32) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let mut rect = RECT::default();
    unsafe {
        if GetWindowRect(HWND(hwnd.0), &mut rect).is_err() {
            return;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let diameter = (radius * 2).max(2);
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, diameter, diameter);
        if !region.0.is_null() {
            let _ = SetWindowRgn(HWND(hwnd.0), Some(region), true);
        }
    }
}

fn round_window(window: &WebviewWindow, taskbar_mode: bool) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let preference = if taskbar_mode { DWMWCP_DONOTROUND } else { DWMWCP_ROUND };
    let dark = 1u32;
    let border = DWMWA_COLOR_NONE;
    unsafe {
        let hwnd = HWND(hwnd.0);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&preference as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of_val(&preference) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const u32).cast(),
            std::mem::size_of_val(&dark) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border as *const u32).cast(),
            std::mem::size_of_val(&border) as u32,
        );
    }
}

fn strip_frame(window: &WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let hwnd = HWND(hwnd.0);
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let next = style
            & !(WS_CAPTION.0
                | WS_BORDER.0
                | WS_DLGFRAME.0
                | WS_THICKFRAME.0
                | WS_SYSMENU.0
                | WS_MINIMIZEBOX.0
                | WS_MAXIMIZEBOX.0);
        if next != style {
            SetWindowLongW(hwnd, GWL_STYLE, next as i32);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

fn taskbar_hwnd() -> Option<HWND> {
    let hwnd = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.ok()?;
    if hwnd.0.is_null() {
        None
    } else {
        Some(hwnd)
    }
}

fn set_owner(window: &WebviewWindow, owner: isize) {
    let window = window.clone();
    let scheduled = window.clone();
    let _ = scheduled.run_on_main_thread(move || {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        unsafe {
            SetWindowLongPtrW(HWND(hwnd.0), GWLP_HWNDPARENT, owner);
        }
        raise(&window);
    });
}

fn own_taskbar(window: &WebviewWindow) {
    let Some(tray) = taskbar_hwnd() else {
        return;
    };
    set_owner(window, tray.0 as isize);
}

fn clear_owner(window: &WebviewWindow) {
    set_owner(window, 0);
}

fn fit_outer(window: &WebviewWindow, width: i32, height: i32, taskbar_mode: bool) {
    let Some((outer_w, outer_h)) = outer_size(window) else {
        return;
    };
    let extra_w = (outer_w - width).max(0);
    let extra_h = (outer_h - height).max(0);
    if extra_w == 0 && extra_h == 0 {
        return;
    }
    let next_w = (width - extra_w).max(120);
    let mut next_h = (height - extra_h).max(24);
    if taskbar_mode {
        let taskbar = taskbar_rect();
        let max_h = (taskbar.bottom - taskbar.top - 4).max(24);
        next_h = next_h.min(max_h);
    }
    let _ = window.set_size(PhysicalSize::new(next_w as u32, next_h as u32));
}

fn clamp_taskbar(window: &WebviewWindow, taskbar_mode: bool) {
    if !taskbar_mode {
        return;
    }
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let taskbar = taskbar_rect();
    let mut rect = RECT::default();
    unsafe {
        if GetWindowRect(HWND(hwnd.0), &mut rect).is_err() {
            return;
        }
        let mut y = rect.top;
        if rect.bottom > taskbar.bottom {
            y -= rect.bottom - taskbar.bottom;
        }
        if y < taskbar.top {
            y = taskbar.top;
        }
        if y != rect.top {
            let _ = SetWindowPos(
                HWND(hwnd.0),
                Some(HWND_TOPMOST),
                rect.left,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

fn outer_size(window: &WebviewWindow) -> Option<(i32, i32)> {
    let hwnd = window.hwnd().ok()?;
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(HWND(hwnd.0), &mut rect).ok()?;
    }
    Some((rect.right - rect.left, rect.bottom - rect.top))
}

pub fn is_foreground(window: &WebviewWindow) -> bool {
    let Ok(hwnd) = window.hwnd() else {
        return false;
    };
    unsafe { GetForegroundWindow() == HWND(hwnd.0) }
}

pub fn show_noactivate(window: &WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    unsafe {
        let _ = ShowWindow(HWND(hwnd.0), SW_SHOWNOACTIVATE);
    }
    raise(window);
}

pub fn raise(window: &WebviewWindow) {
    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    unsafe {
        let _ = SetWindowPos(
            HWND(hwnd.0),
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

fn position(placement: &str, width: i32, height: i32) -> (i32, i32) {
    let taskbar = taskbar_rect();
    let work = work_area();
    let gap = px(12);
    if placement == "start" {
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let menu = start_menu_rect().unwrap_or_else(|| fallback_menu_rect(screen_w));
        let right = menu.right + gap;
        let x = if right + width <= screen_w - gap {
            right
        } else {
            (menu.left - width - gap).max(gap)
        };
        let y = work.bottom - height - gap;
        return (x.max(gap), y.max(gap));
    }
    let y = taskbar.top;
    if taskbar_centered() {
        return (taskbar_left_slot(), y);
    }
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let x = ((screen_w - width) / 2).max(gap);
    (x, y)
}

pub fn taskbar_centered() -> bool {
    match reg_dword(w!("TaskbarAl")) {
        Some(0) => false,
        Some(_) => true,
        None => windows_build() >= 22000,
    }
}

fn taskbar_left_slot() -> i32 {
    widgets_right()
        .map(|right| right + px(8))
        .unwrap_or_else(|| px(12))
}

fn widgets_right() -> Option<i32> {
    let tray = taskbar_hwnd()?;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let value = VARIANT::from("WidgetsButton");
        let condition = automation
            .CreatePropertyCondition(UIA_AutomationIdPropertyId, &value)
            .ok()?;
        if let Some(right) = widget_right_in(&automation, &condition, tray) {
            return Some(right);
        }
        let mut child = HWND::default();
        loop {
            child = FindWindowExW(
                Some(tray),
                Some(child),
                w!("Windows.UI.Composition.DesktopWindowContentBridge"),
                None,
            )
            .unwrap_or_default();
            if child.0.is_null() {
                return None;
            }
            if let Some(right) = widget_right_in(&automation, &condition, child) {
                return Some(right);
            }
        }
    }
}

fn widget_right_in(
    automation: &IUIAutomation,
    condition: &IUIAutomationCondition,
    hwnd: HWND,
) -> Option<i32> {
    unsafe {
        let root = automation.ElementFromHandle(hwnd).ok()?;
        let items = root.FindAll(TreeScope_Descendants, condition).ok()?;
        let count = items.Length().ok()?;
        let taskbar = taskbar_rect();
        let mut best: Option<i32> = None;
        for index in 0..count {
            let Ok(button) = items.GetElement(index) else {
                continue;
            };
            let Ok(rect) = button.CurrentBoundingRectangle() else {
                continue;
            };
            if rect.right - rect.left < 8
                || rect.bottom <= taskbar.top
                || rect.top >= taskbar.bottom
                || rect.right <= taskbar.left
                || rect.left >= taskbar.right
            {
                continue;
            }
            best = Some(best.map_or(rect.right, |right| right.max(rect.right)));
        }
        best
    }
}

pub fn start_menu_open() -> bool {
    start_menu_rect().is_some()
}

fn start_menu_rect() -> Option<RECT> {
    let hwnd = find_start_window()?;
    if !start_window_open(hwnd) {
        return None;
    }
    if let Some(rect) = start_visual_rect(hwnd) {
        return Some(rect);
    }
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    Some(fallback_menu_rect(screen_w))
}

fn start_visual_rect(hwnd: HWND) -> Option<RECT> {
    if let Ok(cache) = START_VISUAL.lock() {
        if let Some((at, key, rect)) = *cache {
            if key == hwnd.0 as isize && at.elapsed() < Duration::from_millis(450) {
                return Some(rect);
            }
        }
    }
    let rect = measure_start_visual(hwnd)?;
    if let Ok(mut cache) = START_VISUAL.lock() {
        *cache = Some((Instant::now(), hwnd.0 as isize, rect));
    }
    Some(rect)
}

fn measure_start_visual(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let root = automation.ElementFromHandle(hwnd).ok()?;
        let condition = automation.CreateTrueCondition().ok()?;
        let items = root.FindAll(TreeScope_Descendants, &condition).ok()?;
        let count = items.Length().ok()?;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let mut menu: Option<RECT> = None;
        let mut companion_right: Option<i32> = None;
        let mut panes: Vec<RECT> = Vec::new();
        for index in 0..count {
            let Ok(item) = items.GetElement(index) else {
                continue;
            };
            let Ok(bounds) = item.CurrentBoundingRectangle() else {
                continue;
            };
            let width = bounds.right - bounds.left;
            let height = bounds.bottom - bounds.top;
            if width < 24 || height < 24 || bounds.left < -8 || bounds.right > screen_w + 8 {
                continue;
            }
            let id = item.CurrentAutomationId().unwrap_or_default().to_string();
            let class = item.CurrentClassName().unwrap_or_default().to_string();
            let rect = RECT {
                left: bounds.left,
                top: bounds.top,
                right: bounds.right,
                bottom: bounds.bottom,
            };
            if id == "TopLevelRoot"
                || id == "AppsList"
                || id == "StartMenuPinnedList"
                || id == "SearchBoxToggleButton"
            {
                menu = Some(union_rect(menu, rect));
            }
            if id.contains("Companion") || class.contains("Companion") {
                companion_right = Some(companion_right.map_or(rect.right, |right| right.max(rect.right)));
            } else if height >= 220 && (140..=520).contains(&width) {
                panes.push(rect);
            }
        }
        let mut rect = menu?;
        let menu_right = rect.right;
        if let Some(right) = companion_right {
            rect.right = rect.right.max(right);
        }
        for pane in panes {
            if pane.left >= menu_right - 28 && pane.right > rect.right {
                rect.right = pane.right;
            }
        }
        if rect.right - rect.left < 200 {
            return None;
        }
        Some(rect)
    }
}

fn union_rect(current: Option<RECT>, next: RECT) -> RECT {
    match current {
        Some(rect) => RECT {
            left: rect.left.min(next.left),
            top: rect.top.min(next.top),
            right: rect.right.max(next.right),
            bottom: rect.bottom.max(next.bottom),
        },
        None => next,
    }
}

fn fallback_menu_rect(screen_w: i32) -> RECT {
    let menu = px(START_MENU_WIDTH);
    let work = work_area();
    if taskbar_left_aligned() {
        RECT {
            left: 0,
            top: 0,
            right: menu,
            bottom: work.bottom,
        }
    } else {
        let left = ((screen_w - menu) / 2).max(0);
        RECT {
            left,
            top: 0,
            right: left + menu,
            bottom: work.bottom,
        }
    }
}

fn find_start_window() -> Option<HWND> {
    for title in [w!("Démarrer"), w!("Start")] {
        let Ok(hwnd) = (unsafe { FindWindowW(w!("Windows.UI.Core.CoreWindow"), title) }) else {
            continue;
        };
        if hwnd.0.is_null() {
            continue;
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != 0 && is_start_process(pid) {
            return Some(hwnd);
        }
    }
    None
}

fn start_window_open(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let mut cloak = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloak as *mut u32).cast(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_err()
        {
            return true;
        }
        cloak == 0
    }
}

fn is_start_process(pid: u32) -> bool {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            return false;
        }
        String::from_utf16_lossy(&buf[..len as usize])
            .to_ascii_lowercase()
            .ends_with("startmenuexperiencehost.exe")
    }
}

fn px(logical: i32) -> i32 {
    let dpi = unsafe { GetDpiForSystem() } as i32;
    let dpi = if dpi <= 0 { 96 } else { dpi };
    (logical * dpi + 48) / 96
}

fn taskbar_left_aligned() -> bool {
    !taskbar_centered()
}

fn reg_dword(name: windows::core::PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    status.is_ok().then_some(value)
}

fn windows_build() -> u32 {
    let mut value = [0u16; 16];
    let mut size = (value.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuild"),
            windows::Win32::System::Registry::RRF_RT_REG_SZ,
            None,
            Some(value.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return 0;
    }
    let len = value.iter().position(|c| *c == 0).unwrap_or(value.len());
    String::from_utf16_lossy(&value[..len]).parse().unwrap_or(0)
}

fn taskbar_rect() -> RECT {
    let mut data = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    unsafe {
        SHAppBarMessage(ABM_GETTASKBARPOS, &mut data);
    }
    if data.rc.right - data.rc.left >= 80 && data.rc.bottom - data.rc.top >= 24 {
        return data.rc;
    }
    if let Some(tray) = taskbar_hwnd() {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(tray, &mut rect) }.is_ok()
            && rect.right - rect.left >= 80
            && rect.bottom - rect.top >= 24
        {
            return rect;
        }
    }
    data.rc
}

fn work_area() -> RECT {
    let mut rect = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut rect as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    if rect.right == 0 {
        rect.right = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        rect.bottom = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    }
    rect
}
