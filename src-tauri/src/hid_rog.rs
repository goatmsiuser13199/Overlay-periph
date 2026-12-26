use crate::model::DeviceView;
use hidapi::{DeviceInfo, HidApi, HidDevice};

const ASUS: u16 = 0x0B05;
const FALCHION: u16 = 0x193E;
const FALCHION_RX: u16 = 0x1B06;
const OMNI: u16 = 0x1ACE;

fn direct_model(pid: u16) -> u16 {
    match pid {
        0x193C => FALCHION,
        0x1B04 => FALCHION_RX,
        0x1A83 => 0x1A85,
        0x1B3F => 0x1B42,
        0x1CEF => 0x1CF1,
        0x1C24 => 0x1C25,
        0x1AAE => 0x1AB0,
        0x1B78 => 0x1B7A,
        _ => pid,
    }
}

fn keyboard(pid: u16) -> Option<&'static str> {
    match pid {
        FALCHION => Some("ROG Falchion"),
        FALCHION_RX => Some("ROG Falchion RX Low Profile"),
        0x1A07 => Some("ROG Strix Scope RX TKL Wireless"),
        0x1A85 => Some("ROG Azoth"),
        0x1AB0 => Some("ROG Strix Scope II 96 Wireless"),
        0x1B42 => Some("ROG Azoth Extreme"),
        0x1B7A => Some("ROG Strix Scope II 96 RX Wireless"),
        0x1C25 => Some("ROG Azoth X"),
        0x1CF1 => Some("ROG Azoth Extreme SE"),
        0x1CEA => Some("ROG Strix Morph 96 Wireless"),
        _ => None,
    }
}

fn keyboard_port(pid: u16, interface: i32, usage: u16) -> bool {
    if pid == OMNI {
        interface == 2 && matches!(usage, 1 | 2)
    } else {
        interface == 1 && usage == 1 && keyboard(direct_model(pid)).is_some()
    }
}

pub fn scan(api: &HidApi) -> Vec<DeviceView> {
    let mut devices: Vec<DeviceView> = Vec::new();
    for reading in api
        .device_list()
        .filter(|d| d.vendor_id() == ASUS && d.usage_page() == 0xFF00)
        .filter(|d| keyboard_port(d.product_id(), d.interface_number(), d.usage()))
        .filter_map(|info| {
            let omni = info.product_id() == OMNI;
            let pid = if omni {
                if !info
                    .path()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("mi_02&col02")
                {
                    return None;
                }
                omni_keyboard(api, info).unwrap_or(OMNI)
            } else {
                direct_model(info.product_id())
            };
            let name = if pid == OMNI {
                "Clavier ROG"
            } else {
                keyboard(pid)?
            };
            let device = api.open_path(info.path()).ok()?;
            let (percent, charging) = read_battery(&device, pid, omni)?;
            Some(DeviceView {
                id: format!("rog-{pid:04x}"),
                name: name.into(),
                kind: "keyboard".into(),
                percent: Some(percent),
                charging,
                full: false,
                detail: None,
                stale: false,
            })
        })
    {
        if let Some(previous) = devices.iter_mut().find(|d| d.id == reading.id) {
            if reading.charging {
                *previous = reading;
            }
        } else {
            devices.push(reading);
        }
    }
    devices
}

fn receiver_key(path: &str) -> Option<&str> {
    path.split('#').nth(2)?.rsplit_once('&').map(|(key, _)| key)
}

fn omni_keyboard(api: &HidApi, port: &DeviceInfo) -> Option<u16> {
    let path = port.path().to_string_lossy().to_ascii_lowercase();
    let key = receiver_key(&path)?;
    let control = api.device_list().find(|d| {
        if d.vendor_id() != ASUS
            || d.product_id() != OMNI
            || d.interface_number() != 2
            || d.usage_page() != 0xFF02
            || d.usage() != 1
        {
            return false;
        }
        let path = d.path().to_string_lossy().to_ascii_lowercase();
        path.contains("mi_02&col01") && receiver_key(&path) == Some(key)
    })?;
    let device = api.open_path(control.path()).ok()?;
    let mut packet = [0u8; 64];
    packet[..2].copy_from_slice(&[1, 0xA0]);
    if device.write(&packet).ok()? < packet.len() {
        return None;
    }
    let n = device.read_timeout(&mut packet, 150).ok()?;
    paired_keyboard(&packet[..n])
}

fn paired_keyboard(reply: &[u8]) -> Option<u16> {
    if !reply.starts_with(&[1, 0xA0]) {
        return None;
    }
    let mut keyboards = reply
        .get(5..)?
        .chunks_exact(4)
        .map(|slot| u16::from_le_bytes([slot[0], slot[1]]))
        .take_while(|&pid| pid != 0)
        .filter(|&pid| keyboard(pid).is_some());
    let pid = keyboards.next()?;
    keyboards.next().is_none().then_some(pid)
}

fn read_battery(device: &HidDevice, pid: u16, omni: bool) -> Option<(u8, bool)> {
    let mut packet = [0u8; 65];
    let len = if omni { 64 } else { 65 };
    packet[..3].copy_from_slice(&[if omni { 2 } else { 0 }, 0x12, 0x01]);
    if device.write(&packet[..len]).ok()? < len {
        return None;
    }
    for _ in 0..3 {
        let n = device.read_timeout(&mut packet, 100).ok()?;
        if let Some(reading) = decode(pid, omni, &packet[..n]) {
            return Some(reading);
        }
    }
    None
}

fn decode(pid: u16, omni: bool, report: &[u8]) -> Option<(u8, bool)> {
    let data = if omni {
        report.strip_prefix(&[0x02])?
    } else {
        report.strip_prefix(&[0x00]).unwrap_or(report)
    };
    if !data.starts_with(&[0x12, 0x01]) || data.get(5..7) == Some(&[0xFF, 0xAA]) {
        return None;
    }
    let charging = *data.get(8)? == 1;
    let percent = match pid {
        FALCHION | FALCHION_RX => *data.get(10)?,
        // Sur OMNI, la jauge 0..10 du Falchion RX peut imiter un Azoth presque vide.
        OMNI if data[5] <= 10 && data[5] != *data.get(10)? => return None,
        _ => data[5],
    };
    (percent <= 100 && (percent != 0 || charging)).then_some((percent, charging))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falchion_rx_charging_over_usb_and_wireless_on_omni() {
        let usb = [0x12, 1, 0, 0, 0, 0x34, 2, 1, 1, 0x14, 0x34, 0x84, 0x0F];
        assert!(keyboard_port(0x1B04, 1, 1));
        assert!(!keyboard_port(0x1B04, 0, 1));
        assert_eq!(direct_model(0x1B04), FALCHION_RX);
        assert_eq!(decode(direct_model(0x1B04), false, &usb), Some((52, true)));
        assert!(keyboard_port(OMNI, 2, 1));
        assert!(keyboard_port(OMNI, 2, 2));
        assert!(!keyboard_port(OMNI, 2, 3));
        assert!(!keyboard_port(0xFFFF, 1, 1));
        let paired = [1, 0xA0, 0, 1, 0, 6, 0x1B, 2, 4];
        let model = paired_keyboard(&paired).unwrap();
        assert_eq!(model, direct_model(0x1B04));
        let wireless = [2, 0x12, 1, 0, 0, 0, 5, 2, 1, 0, 20, 52];
        assert_eq!(decode(model, true, &wireless), Some((52, false)));
    }

    #[test]
    fn scope_rx_tkl_with_or_without_zero_report_id() {
        let reply = [0, 0x12, 1, 0, 0, 0, 0x47, 4, 1, 0, 10, 0x47, 0x81];
        assert_eq!(decode(0x1A07, false, &reply[1..]), Some((71, false)));
        assert_eq!(decode(0x1A07, false, &reply), Some((71, false)));
        assert_eq!(decode(OMNI, true, &reply), None);
    }

    #[test]
    fn azoth_omni_requires_keyboard_report() {
        let mut reply = [2, 0x12, 1, 0, 0, 0, 0x56, 4, 0, 0, 20, 0x56, 0x47, 0x10];
        assert_eq!(decode(OMNI, true, &reply), Some((86, false)));
        assert_eq!(decode(0x1A85, false, &reply), None);
        reply[0] = 3;
        assert_eq!(decode(OMNI, true, &reply), None);
    }

    #[test]
    fn omni_identifies_keyboard_alongside_mouse() {
        let ids = [1, 0xA0, 0, 1, 0, 0x0E, 0x1C, 3, 4, 6, 0x1B, 2, 4];
        assert_eq!(paired_keyboard(&ids), Some(FALCHION_RX));
        assert_eq!(paired_keyboard(&ids[..11]), None);
        assert_eq!(paired_keyboard(&ids[1..]), None);
        assert_eq!(
            receiver_key("hid#mi_02&col01#8&abc&0&0000#{guid}"),
            Some("8&abc&0")
        );
    }

    #[test]
    fn falchion_gauge_is_not_a_percentage() {
        let mut reply = [0, 0x12, 1, 0, 0, 0, 7, 4, 0, 1, 10, 71];
        assert_eq!(decode(FALCHION, false, &reply), Some((71, true)));
        assert_eq!(decode(FALCHION, false, &reply[..11]), None);
        reply[0] = 2;
        assert_eq!(decode(OMNI, true, &reply), None);
        assert_eq!(decode(FALCHION_RX, true, &reply), Some((71, true)));
        assert_eq!(decode(0x1A85, true, &reply), Some((7, true)));
        reply[11] = 7;
        assert_eq!(decode(OMNI, true, &reply), Some((7, true)));
    }

    #[test]
    fn rejects_sleep_errors_and_truncated_reports() {
        assert_eq!(decode(OMNI, true, &[2, 0xFF, 0xAA]), None);
        assert_eq!(decode(0x1A07, false, &[0x12, 1, 0, 0, 0, 71]), None);
        let mut reply = [0x12, 1, 0, 0, 0, 0xFF, 0xAA, 0, 0, 0, 71];
        assert_eq!(decode(FALCHION, false, &reply), None);
        reply[5] = 101;
        assert_eq!(decode(0x1A07, false, &reply), None);
        reply[5] = 0;
        assert_eq!(decode(0x1A07, false, &reply), None);
        reply[8] = 1;
        assert_eq!(decode(0x1A07, false, &reply), Some((0, true)));
    }
}
