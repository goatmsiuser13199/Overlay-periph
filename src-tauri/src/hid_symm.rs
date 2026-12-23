use crate::model::DeviceView;
use hidapi::{HidApi, HidDevice};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

const VID: u16 = 0x3662;
const REPORT: u8 = 0x08;

#[derive(Default)]
pub struct SymmCache {
    last: Option<DeviceView>,
}

pub fn scan(api: &HidApi, cache: &Mutex<SymmCache>) -> Vec<DeviceView> {
    let mut opened = None;
    for info in api.device_list() {
        if info.vendor_id() != VID || info.usage_page() != 0xFF02 {
            continue;
        }
        let Ok(dev) = api.open_path(info.path()) else {
            continue;
        };
        if !supports_report(&dev) {
            continue;
        }
        opened = Some((dev, info.product_id(), info.product_string().unwrap_or("Pwnage Symm 3").to_string()));
        break;
    }
    let Some((dev, pid, name)) = opened else {
        let mut guard = cache.lock().unwrap();
        guard.last = None;
        return Vec::new();
    };
    let _ = dev.set_blocking_mode(false);
    let reading = read_mouse(&dev, pid, &name);
    let mut guard = cache.lock().unwrap();
    match reading {
        Some(view) if view.percent.is_some() => {
            guard.last = Some(view.clone());
            vec![view]
        }
        Some(view) if view.stale => {
            if let Some(prev) = guard.last.clone() {
                let mut kept = prev;
                kept.stale = true;
                kept.detail = view.detail.or(Some("Souris en veille".into()));
                vec![kept]
            } else {
                Vec::new()
            }
        }
        Some(_) => {
            if let Some(prev) = guard.last.clone() {
                let mut kept = prev;
                kept.stale = true;
                vec![kept]
            } else {
                Vec::new()
            }
        }
        None => {
            guard.last = None;
            Vec::new()
        }
    }
}

fn supports_report(dev: &HidDevice) -> bool {
    let mut desc = [0u8; 256];
    let Ok(n) = dev.get_report_descriptor(&mut desc) else {
        return false;
    };
    desc[..n].windows(2).any(|w| w == [0x85, REPORT])
}

fn read_mouse(dev: &HidDevice, pid: u16, name: &str) -> Option<DeviceView> {
    let online = query(dev, 0x03, &[])?;
    let awake = online[2] == 0 && online[6] == 1;
    let mut percent = None;
    let mut charging = false;
    if awake {
        if let Some(batt) = query_retry(dev, 0x04, &[]) {
            if batt[2] == 0 && batt[6] <= 100 {
                let mv = u16::from_be_bytes([batt[8], batt[9]]);
                if mv > 0 {
                    percent = Some(batt[6]);
                    charging = batt[7] == 1 || batt[7] == 2;
                }
            }
        }
    }
    let detail = if awake {
        None
    } else {
        Some("Souris en veille".into())
    };
    Some(DeviceView {
        id: format!("pwnage-{pid:04x}"),
        name: pretty_name(name),
        kind: "mouse".into(),
        percent,
        charging,
        full: false,
        detail,
        stale: !awake,
    })
}

fn pretty_name(name: &str) -> String {
    if name.to_lowercase().contains("symm") {
        "Pwnage Symm 3".into()
    } else {
        name.to_string()
    }
}

fn query_retry(dev: &HidDevice, cmd: u8, payload: &[u8]) -> Option<[u8; 17]> {
    for _ in 0..3 {
        if let Some(reply) = query(dev, cmd, payload) {
            return Some(reply);
        }
        thread::sleep(Duration::from_millis(40));
    }
    None
}

fn query(dev: &HidDevice, cmd: u8, payload: &[u8]) -> Option<[u8; 17]> {
    drain(dev);
    let mut pkt = [0u8; 17];
    pkt[0] = REPORT;
    pkt[1] = cmd;
    for (i, b) in payload.iter().take(14).enumerate() {
        pkt[2 + i] = *b;
    }
    pkt[16] = checksum(&pkt);
    dev.write(&pkt).ok()?;
    for _ in 0..6 {
        thread::sleep(Duration::from_millis(30));
        let mut buf = [0u8; 64];
        let n = dev.read_timeout(&mut buf, 50).ok()?;
        if n >= 17 && buf[0] == REPORT && buf[1] == cmd && checksum_ok(&buf[..17]) {
            let mut out = [0u8; 17];
            out.copy_from_slice(&buf[..17]);
            return Some(out);
        }
    }
    None
}

fn checksum(pkt: &[u8; 17]) -> u8 {
    0x55u8.wrapping_sub(pkt[..16].iter().fold(0u8, |a, b| a.wrapping_add(*b)))
}

fn checksum_ok(pkt: &[u8]) -> bool {
    pkt.len() >= 17 && pkt[..17].iter().fold(0u8, |a, b| a.wrapping_add(*b)) == 0x55
}

fn drain(dev: &HidDevice) {
    let mut buf = [0u8; 64];
    for _ in 0..6 {
        match dev.read_timeout(&mut buf, 0) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}
