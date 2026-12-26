use crate::model::DeviceView;
use crate::windows_bt::{classify, input_kind};
use std::collections::HashMap;
use windows::core::{GUID, PCWSTR};

pub struct PnpScan {
    pub devices: Vec<DeviceView>,
    pub live_names: HashMap<String, &'static str>,
}
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT, SP_DEVINFO_DATA,
};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_FriendlyName};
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

fn live_function(class: &str, name: &str) -> Option<&'static str> {
    let class = class.to_lowercase();
    let name = name.to_lowercase();
    match class.as_str() {
        "keyboard" => Some("keyboard"),
        "mouse" => Some("mouse"),
        "audioendpoint" => Some("audio"),
        "hidclass" if name.contains("contrôleur de jeu")
            || name.contains("controleur de jeu")
            || name.contains("game controller")
            || name.contains("gamepad") => Some("gamepad"),
        _ => None,
    }
}

fn is_bluetooth_instance(instance: &str) -> bool {
    let value = instance.to_ascii_uppercase();
    value.starts_with("BTH") || value.contains("BTHENUM") || value.contains("BTHLE")
}

pub fn scan() -> PnpScan {
    let mut devices = Vec::new();
    let mut live_names = HashMap::new();
    let mut live = HashMap::new();
    let mut input_names = HashMap::new();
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
            let mut name = read_string(set, &info, &DEVPKEY_Device_FriendlyName);
            if let Some(function) = live_function(&class, name.as_deref().unwrap_or("")) {
                if let Some(container) = read_guid(set, &info, &DEVPKEY_DEVICE_CONTAINER_ID) {
                    live.entry(container).or_insert(function);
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
                if name.is_none() {
                    name = read_string(set, &info, &DEVPKEY_Device_BusReportedDeviceDesc);
                }
                if let (Some(id), Some(label)) = (&container, &name) {
                    if class.eq_ignore_ascii_case("Bluetooth") && matches!(classify(label), "keyboard" | "mouse") {
                        input_names.entry(id.clone()).or_insert_with(|| label.clone());
                    }
                }
                pending.push((info.DevInst, name, bluetooth, container, percent));
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    for (dev_inst, name, bluetooth, container, percent) in pending {
        let function = container.as_ref().and_then(|id| live.get(id)).copied();
        if bluetooth && function.is_none() {
            continue;
        }
        if let (Some(label), Some(kind)) = (&name, function) {
            live_names.insert(label.to_lowercase(), kind);
        }
        let Some(percent) = percent else {
            continue;
        };
        let name = container.as_ref().and_then(|id| input_names.get(id)).cloned()
            .or(name).unwrap_or_else(|| "Périphérique".into());
        devices.push(DeviceView {
            id: format!("pnp-{dev_inst}-{name}"),
            name: name.clone(),
            kind: input_kind(&name, function).into(),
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
