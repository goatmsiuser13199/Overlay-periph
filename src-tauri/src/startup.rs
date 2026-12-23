use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_BINARY, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APPROVED_KEY: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const VALUE: &str = "Periph";

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|_| "exe introuvable".to_string())?;
    let mut path = exe.to_string_lossy().into_owned();
    if let Some(stripped) = path.strip_prefix(r"\\?\") {
        path = stripped.to_string();
    }
    Ok(format!("\"{path}\""))
}

fn set_sz(key: &str, data: &str) -> Result<(), String> {
    let key = wide(key);
    let name = wide(VALUE);
    let data = wide(data);
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            REG_SZ.0,
            Some(data.as_ptr() as *const core::ffi::c_void),
            (data.len() * 2) as u32,
        )
    };
    status.ok().map_err(|_| "démarrage indisponible".to_string())
}

fn set_approved() -> Result<(), String> {
    let key = wide(APPROVED_KEY);
    let name = wide(VALUE);
    let data = [2u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            REG_BINARY.0,
            Some(data.as_ptr() as *const core::ffi::c_void),
            data.len() as u32,
        )
    };
    status.ok().map_err(|_| "démarrage indisponible".to_string())
}

fn delete_value(key: &str) {
    let key = wide(key);
    let name = wide(VALUE);
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr()), PCWSTR(name.as_ptr()));
    }
}

pub fn apply(enabled: bool) -> Result<(), String> {
    if cfg!(debug_assertions) {
        return Ok(());
    }
    if enabled {
        set_sz(RUN_KEY, &command()?)?;
        set_approved()
    } else {
        delete_value(RUN_KEY);
        delete_value(APPROVED_KEY);
        Ok(())
    }
}
