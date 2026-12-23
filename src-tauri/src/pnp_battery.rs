use crate::model::DeviceView;
use std::collections::HashSet;
use windows::core::{GUID, PCWSTR};

pub struct PnpScan {
    pub devices: Vec<DeviceView>,
    pub live_names: Vec<String>,
}
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, SP_DEVINFO_DATA,
};
use windows::Win32::Devices::Properties::DEVPKEY_Device_FriendlyName;
use windows::Win32::Foundation::DEVPROPKEY;

const DEVPKEY_DEVICE_BATTERY_LEVEL: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 2,
};

const DEVPKEY_DEVICE_CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x8C7ED206_3F8A_4827_B3AB_AE9E1FAEFC6C),
    pid: 2,
};

const DEVPKEY_DEVICE_CLASS: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0xA45C254E_DF1C_4EFD_8020_67D146A850E0),
    pid: 9,
};

pub fn name_live(live_names: &[String], name: &str) -> bool {
    live_names.iter().any(|item| item.eq_ignore_ascii_case(name))
}

fn is_live_function(class: &str, name: &str) -> bool {
    let class = class.to_lowercase();
    let name = name.to_lowercase();
    if class == "keyboard" || class == "mouse" || class == "audioendpoint" {
        return true;
    }
    class == "hidclass"
        && (name.contains("contrôleur de jeu")
            || name.contains("controleur de jeu")
            || name.contains("game controller")
            || name.contains("gamepad"))
}

fn is_bluetooth_instance(instance: &str) -> bool {
    let value = instance.to_ascii_uppercase();
    value.starts_with("BTH") || value.contains("BTHENUM") || value.contains("BTHLE")
}

pub fn scan() -> PnpScan {
    let mut devices = Vec::new();
    let mut live_names = Vec::new();
    let mut live = HashSet::new();
    let mut pending = Vec::new();
    unsafe {
        let Ok(set) = SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_ALLCLASSES) else {
            return PnpScan { devices, live_names };
        };
        let mut index = 0u32;
        loop {
            let mut info = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(set, index, &mut info).is_err() {
                break;
            }
            index += 1;
            let class = read_string(set, &info, &DEVPKEY_DEVICE_CLASS).unwrap_or_default();
            let name = read_string(set, &info, &DEVPKEY_Device_FriendlyName);
            if is_live_function(&class, name.as_deref().unwrap_or("")) {
                if let Some(container) = read_guid(set, &info, &DEVPKEY_DEVICE_CONTAINER_ID) {
                    live.insert(container);
                }
            }
            let instance = read_instance(set, &info).unwrap_or_default();
            let bluetooth = is_bluetooth_instance(&instance);
            let container = if bluetooth {
                read_guid(set, &info, &DEVPKEY_DEVICE_CONTAINER_ID)
            } else {
                None
            };
            let percent = read_u8(set, &info, &DEVPKEY_DEVICE_BATTERY_LEVEL).filter(|value| *value <= 100);
            if bluetooth || percent.is_some() {
                pending.push((info.DevInst, name, bluetooth, container, percent));
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    for (dev_inst, name, bluetooth, container, percent) in pending {
        let linked = !bluetooth || container.as_ref().is_some_and(|id| live.contains(id));
        if bluetooth && linked {
            if let Some(label) = name.as_ref() {
                if !live_names.iter().any(|item| item.eq_ignore_ascii_case(label)) {
                    live_names.push(label.clone());
                }
            }
        }
        let Some(percent) = percent else {
            continue;
        };
        if !linked {
            continue;
        }
        let name = name.unwrap_or_else(|| "Périphérique".into());
        devices.push(DeviceView {
            id: format!("pnp-{dev_inst}-{name}"),
            name: name.clone(),
            kind: classify(&name).into(),
            percent: Some(percent),
            charging: false,
            full: false,
            detail: None,
            stale: false,
        });
    }
    PnpScan { devices, live_names }
}

unsafe fn read_u8(
    set: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<u8> {
    let mut kind = windows::Win32::Devices::Properties::DEVPROPTYPE(0);
    let mut buf = [0u8; 4];
    let mut needed = 0u32;
    SetupDiGetDevicePropertyW(
        set,
        info,
        key,
        &mut kind,
        Some(&mut buf),
        Some(&mut needed),
        0,
    )
    .ok()?;
    Some(buf[0])
}

unsafe fn read_instance(
    set: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &SP_DEVINFO_DATA,
) -> Option<String> {
    let mut needed = 0u32;
    let _ = SetupDiGetDeviceInstanceIdW(set, info, None, Some(&mut needed));
    if needed < 2 {
        return None;
    }
    let mut buf = vec![0u16; needed as usize];
    SetupDiGetDeviceInstanceIdW(set, info, Some(&mut buf), Some(&mut needed)).ok()?;
    let name = String::from_utf16_lossy(&buf)
        .trim_end_matches('\0')
        .to_string();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

unsafe fn read_guid(
    set: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<String> {
    let mut kind = windows::Win32::Devices::Properties::DEVPROPTYPE(0);
    let mut buf = [0u8; 16];
    let mut needed = 0u32;
    SetupDiGetDevicePropertyW(set, info, key, &mut kind, Some(&mut buf), Some(&mut needed), 0).ok()?;
    if needed < 16 {
        return None;
    }
    Some(format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        buf[3], buf[2], buf[1], buf[0], buf[5], buf[4], buf[7], buf[6], buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15]
    ))
}

unsafe fn read_string(
    set: windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<String> {
    let mut kind = windows::Win32::Devices::Properties::DEVPROPTYPE(0);
    let mut needed = 0u32;
    let _ = SetupDiGetDevicePropertyW(set, info, key, &mut kind, None, Some(&mut needed), 0);
    if needed < 2 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    SetupDiGetDevicePropertyW(set, info, key, &mut kind, Some(&mut buf), Some(&mut needed), 0).ok()?;
    let wide: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|c| *c != 0)
        .collect();
    let name = String::from_utf16_lossy(&wide);
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn classify(name: &str) -> &'static str {
    let n = name.to_lowercase();
    if n.contains("xbox") || n.contains("controller") {
        "gamepad"
    } else if n.contains("keyboard") || n.contains("clavier") {
        "keyboard"
    } else if n.contains("mouse") || n.contains("souris") {
        "mouse"
    } else if n.contains("airpods") || n.contains("buds") {
        "earbuds"
    } else if n.contains("headset") || n.contains("casque") {
        "headset"
    } else {
        "other"
    }
}