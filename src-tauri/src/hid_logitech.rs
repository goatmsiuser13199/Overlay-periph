use crate::curve::voltage_percent;
use crate::model::DeviceView;
use hidapi::{BusType, HidApi, HidDevice};
use std::collections::{hash_map::DefaultHasher, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const LOGITECH: u16 = 0x046D;
const SW: u8 = 0x0A;
const DEVICE_NAME: u16 = 0x0005;
const BATTERY_STATUS: u16 = 0x1000;
const BATTERY_VOLTAGE: u16 = 0x1001;
const UNIFIED_BATTERY: u16 = 0x1004;
const ADC_BATTERY: u16 = 0x1F20;
const RECEIVER_SLOTS: &[u8] = &[1, 2, 3, 4, 5, 6];

type Query<'a> = dyn FnMut(u8, u8, &[u8]) -> Option<[u8; 16]> + 'a;
type Percentage = (u8, bool, bool);

#[derive(Debug, PartialEq)]
struct Battery {
    percent: Option<u8>,
    detail: Option<&'static str>,
    charging: bool,
    full: bool,
}

impl Battery {
    fn percentage((percent, charging, full): Percentage) -> Self {
        Self {
            percent: Some(percent),
            detail: None,
            charging,
            full,
        }
    }

    fn level(label: &'static str, charging: bool, full: bool) -> Self {
        Self {
            percent: None,
            detail: Some(label),
            charging,
            full,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Source {
    method: u16,
    feature: u8,
    capabilities: Option<[u8; 2]>,
}

struct Slot {
    source: Source,
    name: String,
    kind: &'static str,
}

type Slots = HashMap<(String, u8), Slot>;

fn multi_receiver(pid: u16) -> bool {
    matches!(pid, 0xC52B | 0xC532 | 0xC548)
}

fn lightspeed_receiver(pid: u16) -> bool {
    matches!(pid, 0xC539 | 0xC53F | 0xC543 | 0xC547 | 0xC54D)
}

fn is_g502(name: &str) -> bool {
    name.to_ascii_lowercase().contains("g502")
}

fn device_indices(
    pid: u16,
    product: Option<&str>,
    page: u16,
    usage: u16,
    bluetooth: bool,
) -> &'static [u8] {
    if !matches!(page, 0xFF43 | 0xFF00..=0xFF02) {
        return &[];
    }
    if (multi_receiver(pid) || lightspeed_receiver(pid) || product.is_some_and(is_g502))
        && (page, usage) != (0xFF00, 0x02)
    {
        return &[];
    }
    if multi_receiver(pid) {
        return RECEIVER_SLOTS;
    }
    if lightspeed_receiver(pid) {
        return &[0x01];
    }
    if bluetooth {
        return &[0xFF];
    }
    &[0xFF, 0x01, 0x00]
}

pub fn scan(api: &HidApi) -> Vec<DeviceView> {
    static CACHE: OnceLock<Mutex<Slots>> = OnceLock::new();
    let cache = CACHE.get_or_init(Mutex::default);
    let mut previous = cache
        .lock()
        .map(|mut c| std::mem::take(&mut *c))
        .unwrap_or_default();
    let mut current = Slots::new();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for info in api.device_list() {
        if info.vendor_id() != LOGITECH {
            continue;
        }
        let pid = info.product_id();
        let bluetooth = matches!(info.bus_type(), BusType::Bluetooth);
        let product = info.product_string();
        let indices = device_indices(pid, product, info.usage_page(), info.usage(), bluetooth);
        if indices.is_empty() {
            continue;
        }
        let path = info.path().to_string_lossy().into_owned();
        let multi = multi_receiver(pid);
        let key = (pid, if multi { Some(info.path()) } else { None });
        if seen.contains(&key) {
            continue;
        }
        let Ok(dev) = api.open_path(info.path()) else {
            continue;
        };
        let standard = (info.usage_page(), info.usage()) == (0xFF00, 2);
        if !standard && !is_g733(pid, product) {
            let mut descriptor = [0u8; hidapi::MAX_REPORT_DESCRIPTOR_SIZE];
            let Ok(n) = dev.get_report_descriptor(&mut descriptor) else {
                continue;
            };
            if !descriptor[..n].windows(2).any(|w| w == [0x85, 0x11]) {
                continue;
            }
        }
        let timeout = Duration::from_millis(if bluetooth { 250 } else { 100 });
        for &index in indices {
            let slot_key = (path.clone(), index);
            let mut query =
                |feat, func, params: &[u8]| request(&dev, index, feat, func, params, timeout);
            let Some((slot, battery)) =
                read_slot(&mut query, previous.remove(&slot_key), pid, product)
            else {
                continue;
            };
            let id = if multi {
                let mut hasher = DefaultHasher::new();
                path.hash(&mut hasher);
                format!("logi-{pid:04x}-{index:02x}-{:016x}", hasher.finish())
            } else {
                format!("logi-{pid:04x}-{index:02x}")
            };
            let unnamed = multi && slot.name == "Logitech";
            out.push(DeviceView {
                id,
                name: if unnamed {
                    format!("Logitech {index}")
                } else {
                    slot.name.clone()
                },
                kind: slot.kind.into(),
                percent: battery.percent,
                charging: battery.charging,
                full: battery.full,
                stale: false,
                detail: battery.detail.map(str::to_owned),
            });
            if !unnamed {
                current.insert(slot_key, slot);
            }
            seen.insert(key);
            if !multi {
                break;
            }
        }
    }
    if let Ok(mut cache) = cache.lock() {
        *cache = current;
    }
    out
}

fn is_g733(pid: u16, product: Option<&str>) -> bool {
    pid == 0x0AB5 || product.is_some_and(|s| s.to_ascii_lowercase().contains("g733"))
}

fn read_slot(
    query: &mut Query<'_>,
    previous: Option<Slot>,
    pid: u16,
    product: Option<&str>,
) -> Option<(Slot, Battery)> {
    let mut methods = [
        UNIFIED_BATTERY,
        BATTERY_STATUS,
        BATTERY_VOLTAGE,
        ADC_BATTERY,
    ];
    let preferred = previous
        .as_ref()
        .map(|s| s.source.method)
        .unwrap_or_else(|| {
            if is_g733(pid, product) {
                ADC_BATTERY
            } else {
                UNIFIED_BATTERY
            }
        });
    if let Some(i) = methods.iter().position(|&id| id == preferred) {
        methods[..=i].rotate_right(1);
    }
    let mut selected = None;
    for method in methods {
        if selected.is_some() && matches!(method, BATTERY_VOLTAGE | ADC_BATTERY) {
            break;
        }
        let Some([feature, ..]) = query(0, 0, &method.to_be_bytes()) else {
            break;
        };
        if feature == 0 {
            continue;
        }
        let cached = previous
            .as_ref()
            .map(|s| s.source)
            .filter(|s| s.method == method && s.feature == feature);
        let mut source = cached.unwrap_or(Source {
            method,
            feature,
            capabilities: None,
        });
        let battery = match method {
            UNIFIED_BATTERY => {
                let Some(caps) = source
                    .capabilities
                    .or_else(|| query(feature, 0, &[]).map(|r| [r[0], r[1]]))
                else {
                    continue;
                };
                source.capabilities = Some(caps);
                let Some(status) = query(feature, 1, &[]) else {
                    continue;
                };
                unified_reading(caps, &status)
            }
            BATTERY_STATUS => {
                let Some(status) = query(feature, 0, &[]) else {
                    continue;
                };
                source.capabilities = source
                    .capabilities
                    .or_else(|| query(feature, 1, &[]).map(|r| [r[0], r[1]]));
                status_reading(source.capabilities, &status)
            }
            BATTERY_VOLTAGE | ADC_BATTERY => {
                decode_voltage(method, &query(feature, 0, &[])?).map(Battery::percentage)
            }
            _ => return None,
        };
        let Some(battery) = battery else { continue };
        if battery.percent.is_some() || cached.is_some() {
            selected = Some((source, battery));
            break;
        }
        selected.get_or_insert((source, battery));
    }
    let (source, battery) = selected?;
    if let Some(slot) = previous.filter(|s| s.source == source) {
        return Some((slot, battery));
    }
    let (name, kind) = device_identity(query).unwrap_or_else(|| {
        let name = if multi_receiver(pid) {
            "Logitech"
        } else {
            product.unwrap_or("Logitech")
        };
        (name.to_owned(), classify(name))
    });
    Some((Slot { source, name, kind }, battery))
}

fn classify(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    if name.contains("headset") || name.contains("g733") || name.contains("casque") {
        "headset"
    } else if name.contains("keyboard") || name.contains("clavier") || name.contains("mx keys") {
        "keyboard"
    } else if name.contains("g502")
        || name.contains("mouse")
        || name.contains("souris")
        || name.contains("mx master")
        || name.contains("mx anywhere")
        || name.contains("anywhere mx")
    {
        "mouse"
    } else {
        "other"
    }
}

fn supports_percentage(capabilities: &[u8]) -> bool {
    capabilities.get(1).is_some_and(|flags| flags & 0x02 != 0)
}

fn unified_reading(caps: [u8; 2], params: &[u8]) -> Option<Battery> {
    if supports_percentage(&caps) {
        return decode_unified_battery(params).map(Battery::percentage);
    }
    let &[_, level, status, _, ..] = params else {
        return None;
    };
    let label = match level & caps[0] & 0x0F {
        8..=15 => "Plein",
        4..=7 => "Bon",
        2..=3 => "Faible",
        1 => "Critique",
        _ => return None,
    };
    Some(Battery::level(label, matches!(status, 1 | 2), status == 3))
}

fn status_reading(caps: Option<[u8; 2]>, params: &[u8]) -> Option<Battery> {
    if caps.is_some_and(|[count, flags]| count >= 10 && flags & 2 != 0) {
        return decode_battery_status(params).map(Battery::percentage);
    }
    let &[level @ 0..=100, _, status, ..] = params else {
        return None;
    };
    let label = match level {
        _ if status == 3 => "Plein",
        0 => return None,
        1..=10 => "Critique",
        11..=29 => "Faible",
        30..=80 => "Bon",
        _ => "Plein",
    };
    Some(Battery::level(
        label,
        matches!(status, 1 | 2 | 4),
        status == 3,
    ))
}

fn decode_unified_battery(params: &[u8]) -> Option<Percentage> {
    let &[percent @ 0..=100, _, status, _, ..] = params else {
        return None;
    };
    match status {
        1 | 2 => Some((percent.min(99), true, false)),
        3 => Some((100, false, true)),
        _ => Some((percent, false, false)),
    }
}

fn decode_battery_status(params: &[u8]) -> Option<Percentage> {
    let &[percent @ 0..=100, _, status, ..] = params else {
        return None;
    };
    match status {
        3 => Some((100, false, true)),
        _ if percent == 0 => None,
        1 | 2 | 4 => Some((percent.min(99), true, false)),
        _ => Some((percent, false, false)),
    }
}

fn decode_voltage(method: u16, params: &[u8]) -> Option<Percentage> {
    let &[hi, lo, flags, ..] = params else {
        return None;
    };
    let mv = i32::from(u16::from_be_bytes([hi, lo]));
    if !(3000..=4500).contains(&mv) {
        return None;
    }
    let (charging, full) = if method == ADC_BATTERY {
        if flags & 1 == 0 {
            return None;
        }
        (flags & 2 != 0, flags & 4 != 0)
    } else {
        (flags & 0x87 == 0x80, flags & 0x87 == 0x81)
    };
    if full {
        Some((100, false, true))
    } else if charging {
        Some((voltage_percent(mv).min(99), true, false))
    } else {
        Some((voltage_percent(mv), false, false))
    }
}

fn device_identity(query: &mut Query<'_>) -> Option<(String, &'static str)> {
    let feature = query(0, 0, &DEVICE_NAME.to_be_bytes())?[0];
    if feature == 0 {
        return None;
    }
    let len = usize::from(query(feature, 0, &[])?[0]);
    if !(1..=64).contains(&len) {
        return None;
    }
    let mut bytes = Vec::with_capacity(len);
    for offset in (0..len).step_by(16) {
        let chunk = query(feature, 1, &[offset as u8])?;
        bytes.extend_from_slice(&chunk[..(len - offset).min(16)]);
    }
    let name = std::str::from_utf8(&bytes).ok()?.trim_matches('\0').trim();
    if name.is_empty() {
        return None;
    }
    let kind = match classify(name) {
        "other" => match query(feature, 2, &[]).map(|reply| reply[0]) {
            Some(0 | 2) => "keyboard",
            Some(3 | 5) => "mouse",
            _ => "other",
        },
        kind => kind,
    };
    Some((name.to_owned(), kind))
}

fn request(
    dev: &HidDevice,
    index: u8,
    feature: u8,
    func: u8,
    params: &[u8],
    timeout: Duration,
) -> Option<[u8; 16]> {
    drain(dev);
    let mut pkt = [0u8; 20];
    pkt[0] = 0x11;
    pkt[1] = index;
    pkt[2] = feature;
    pkt[3] = (func << 4) | SW;
    pkt[4..4 + params.len()].copy_from_slice(params);
    dev.write(&pkt).ok()?;
    let deadline = Instant::now() + timeout;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let mut buf = [0u8; 64];
        let n = dev
            .read_timeout(&mut buf, remaining.as_millis() as i32)
            .ok()?;
        if n == 0 {
            return None;
        }
        if n < 7 || !matches!(buf[0], 0x10 | 0x11) || !matches_index(index, buf[1]) {
            continue;
        }
        if n >= 20 && buf[0] == 0x11 && buf[2..4] == pkt[2..4] {
            return buf[4..20].try_into().ok();
        }
        if matches!(buf[2], 0x8F | 0xFF) && buf[3..5] == pkt[2..4] {
            return None;
        }
    }
    None
}

fn matches_index(requested: u8, received: u8) -> bool {
    requested == received || (requested == 0xFF && received == 0)
}

fn drain(dev: &HidDevice) {
    let mut buf = [0u8; 64];
    for _ in 0..8 {
        match dev.read_timeout(&mut buf, 0) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(bytes: &[u8]) -> Option<[u8; 16]> {
        let mut data = [0; 16];
        data[..bytes.len()].copy_from_slice(bytes);
        Some(data)
    }

    #[test]
    fn selects_long_report_and_mouse_index() {
        assert_eq!(device_indices(0xC547, None, 0xFF00, 2, false), &[1]);
        assert!(device_indices(0xC547, None, 0xFF00, 1, false).is_empty());
        assert!(device_indices(0xC547, None, 0xFF00, 4, false).is_empty());
        assert_eq!(
            device_indices(0, Some("G502 X LIGHTSPEED"), 0xFF00, 2, false)[0],
            0xFF
        );
        assert_eq!(
            device_indices(0x0AB5, Some("G733"), 0xFF43, 1, false),
            &[0xFF, 1, 0]
        );
    }

    #[test]
    fn unifying_and_bolt_probe_all_slots_only_on_long_collection() {
        for pid in [0xC52B, 0xC532, 0xC548] {
            assert_eq!(
                device_indices(pid, None, 0xFF00, 2, false),
                &[1, 2, 3, 4, 5, 6]
            );
            assert!(device_indices(pid, None, 0xFF00, 1, false).is_empty());
            assert!(device_indices(pid, None, 0xFF00, 4, false).is_empty());
        }
        assert!(!multi_receiver(0xC52F));
    }

    #[test]
    fn bluetooth_accepts_zero_index_without_matching_other_slots() {
        assert_eq!(device_indices(0xB35B, None, 0xFF00, 2, true), &[0xFF]);
        assert!(matches_index(0xFF, 0));
        assert!(matches_index(3, 3));
        assert!(!matches_index(1, 0));
        assert!(!matches_index(2, 3));
    }

    #[test]
    fn unavailable_unified_status_falls_back_to_legacy_percentage() {
        let mut query = |feature, function, params: &[u8]| match (feature, function, params) {
            (0, 0, [0x10, 4]) => reply(&[8]),
            (8, 0, []) => reply(&[0, 3]),
            (0, 0, [0x10, 0]) => reply(&[9]),
            (9, 0, []) => reply(&[63, 62, 0]),
            (9, 1, []) => reply(&[100, 2]),
            _ => None,
        };
        let (_, battery) = read_slot(&mut query, None, 0xC52B, None).unwrap();
        assert_eq!(battery.percent, Some(63));
    }

    #[test]
    fn silent_slots_stop_on_first_request_without_hiding_later_devices() {
        let mut devices = Vec::new();
        let mut silent = Vec::new();
        for &index in device_indices(0xC548, None, 0xFF00, 2, false) {
            let name: &[u8] = if index == 2 {
                b"MX Keys S"
            } else {
                b"MX Master 3S"
            };
            let mut query = |feature, function, params: &[u8]| {
                if !matches!(index, 2 | 6) {
                    silent.push(index);
                    return None;
                }
                match (feature, function, params) {
                    (0, 0, [0x10, 4]) => reply(&[8]),
                    (8, 0, []) => reply(&[0, 3]),
                    (8, 1, []) => reply(&[70 + index, 4, 0, 0]),
                    (0, 0, [0, 5]) => reply(&[3]),
                    (3, 0, []) => reply(&[name.len() as u8]),
                    (3, 1, [0]) => reply(name),
                    _ => panic!("unexpected request"),
                }
            };
            if let Some((slot, battery)) = read_slot(&mut query, None, 0xC548, None) {
                devices.push((index, slot.kind, battery.percent));
            }
        }
        assert_eq!(silent, [1, 3, 4, 5]);
        assert_eq!(devices, [(2, "keyboard", Some(72)), (6, "mouse", Some(76))]);
    }

    #[test]
    fn cached_method_revalidates_index_and_stops_on_disconnect() {
        let mut query = |feature, function, params: &[u8]| match (feature, function, params) {
            (0, 0, [0x10, 1]) => reply(&[7]),
            (7, 0, []) => reply(&[0x0E, 0xE3, 0]),
            _ => panic!("unexpected request"),
        };
        let old = Slot {
            source: Source {
                method: BATTERY_VOLTAGE,
                feature: 7,
                capabilities: None,
            },
            name: "MX Anywhere 2".into(),
            kind: "mouse",
        };
        let (slot, _) = read_slot(&mut query, Some(old), 0xC52B, None).unwrap();
        let mut calls = 0;
        assert!(read_slot(
            &mut |_, _, _| {
                calls += 1;
                None
            },
            Some(slot),
            0xC52B,
            None
        )
        .is_none());
        assert_eq!(calls, 1);
        assert_eq!(classify("MX Anywhere 3S"), "mouse");
    }

    #[test]
    fn level_only_features_never_produce_a_percentage() {
        let mut query = |feature, function, params: &[u8]| match (feature, function, params) {
            (0, 0, [0x10, 4]) => reply(&[8]),
            (8, 0, []) => reply(&[15, 1]),
            (8, 1, []) => reply(&[0, 4, 1, 1]),
            (0, 0, [0x10, 0]) => reply(&[9]),
            (9, 0, []) => reply(&[50, 20, 1]),
            (9, 1, []) => reply(&[4, 2]),
            (0, 0, [0, 5]) => reply(&[0]),
            _ => panic!("unexpected request"),
        };
        let (slot, reading) = read_slot(&mut query, None, 0xC52B, None).unwrap();
        assert_eq!(reading, Battery::level("Bon", true, false));
        assert_eq!(slot.source.method, UNIFIED_BATTERY);
        let mut cached = |feature, function, params: &[u8]| match (feature, function, params) {
            (0, 0, [0x10, 4]) => reply(&[8]),
            (8, 1, []) => reply(&[0, 8, 3, 1]),
            _ => panic!("unexpected request"),
        };
        let (_, charged) = read_slot(&mut cached, Some(slot), 0xC52B, None).unwrap();
        assert_eq!(charged, Battery::level("Plein", false, true));
        assert_eq!(decode_battery_status(&[0, 0, 1]), None);
        assert_eq!(decode_battery_status(&[50, 40, 4]), Some((50, true, false)));
    }

    #[test]
    fn unified_levels_require_supported_bits_and_ignore_percentage_field() {
        for (bits, label) in [(1, "Critique"), (2, "Faible"), (4, "Bon"), (8, "Plein")] {
            let reading = unified_reading([15, 0], &[97, bits, 0, 0]).unwrap();
            assert_eq!(reading.percent, None);
            assert_eq!(reading.detail, Some(label));
            assert!(!reading.charging && !reading.full);
        }
        assert_eq!(unified_reading([3, 0], &[0, 4, 0, 0]), None);
        assert_eq!(unified_reading([15, 0], &[0, 0, 0, 0]), None);
        assert_eq!(unified_reading([15, 0], &[0, 4, 0]), None);
        assert_eq!(
            unified_reading([15, 2], &[42, 4, 0, 0]),
            Some(Battery::percentage((42, false, false)))
        );
    }

    #[test]
    fn status_levels_follow_linux_thresholds_and_report_charging_separately() {
        for (level, label) in [
            (1, "Critique"),
            (10, "Critique"),
            (11, "Faible"),
            (29, "Faible"),
            (30, "Bon"),
            (80, "Bon"),
            (81, "Plein"),
            (100, "Plein"),
        ] {
            assert_eq!(
                status_reading(Some([4, 2]), &[level, 0, 4]),
                Some(Battery::level(label, true, false))
            );
        }
        assert_eq!(
            status_reading(Some([100, 0]), &[30, 10, 0]),
            Some(Battery::level("Bon", false, false))
        );
        assert_eq!(
            status_reading(None, &[0, 0, 3]),
            Some(Battery::level("Plein", false, true))
        );
        assert_eq!(status_reading(None, &[0, 0, 0]), None);
        assert_eq!(status_reading(None, &[101, 0, 0]), None);
    }

    #[test]
    fn mx_status_survives_a_missing_optional_capability_reply() {
        let mut query = |feature, function, params: &[u8]| match (feature, function, params) {
            (0, 0, [0x10, 4]) => reply(&[0]),
            (0, 0, [0x10, 0]) => reply(&[7]),
            (7, 0, []) => reply(&[50, 20, 0]),
            (7, 1, []) => None,
            (0, 0, [0, 5]) => reply(&[0]),
            _ => panic!("unexpected request"),
        };
        let (slot, reading) = read_slot(&mut query, None, 0xB019, Some("MX Master 2S")).unwrap();
        assert_eq!(slot.kind, "mouse");
        assert_eq!(reading, Battery::level("Bon", false, false));
    }

    #[test]
    fn exact_battery_status_wins_over_unified_levels() {
        let mut query = |feature, function, params: &[u8]| match (feature, function, params) {
            (0, 0, [0x10, 4]) => reply(&[8]),
            (8, 0, []) => reply(&[15, 1]),
            (8, 1, []) => reply(&[0, 4, 0, 0]),
            (0, 0, [0x10, 0]) => reply(&[9]),
            (9, 0, []) => reply(&[64, 63, 0]),
            (9, 1, []) => reply(&[100, 2]),
            (0, 0, [0, 5]) => reply(&[0]),
            _ => panic!("unexpected request"),
        };
        let (_, reading) = read_slot(&mut query, None, 0xC548, None).unwrap();
        assert_eq!(reading.percent, Some(64));
        assert_eq!(reading.detail, None);
    }

    #[test]
    fn keyboard_type_and_name_are_read_across_fragments() {
        let mut query = |feature, function, params: &[u8]| match (feature, function, params) {
            (0, 0, [0, 5]) => reply(&[3]),
            (3, 0, []) => reply(&[20]),
            (3, 1, [0]) => reply(b"Logitech Pebble "),
            (3, 1, [16]) => reply(b"K380"),
            (3, 2, []) => reply(&[0]),
            _ => panic!("unexpected request"),
        };
        assert_eq!(
            device_identity(&mut query),
            Some(("Logitech Pebble K380".into(), "keyboard"))
        );
    }

    #[test]
    fn g733_adc_requires_link_and_distinguishes_charging_from_full() {
        let adc = |flags| decode_voltage(ADC_BATTERY, &[0x10, 0x5A, flags]);
        assert_eq!(adc(0), None);
        assert_eq!(adc(3), Some((99, true, false)));
        assert_eq!(adc(7), Some((100, false, true)));
    }

    #[test]
    fn unified_requires_state_of_charge_support() {
        assert!(supports_percentage(&[0, 3]));
        assert!(!supports_percentage(&[0x0F, 1]));
        assert!(!supports_percentage(&[2]));
    }

    #[test]
    fn unified_uses_charge_percentage_not_level_or_external_power() {
        assert_eq!(
            decode_unified_battery(&[67, 4, 0, 1]),
            Some((67, false, false))
        );
        assert_eq!(
            decode_unified_battery(&[0, 1, 0, 0]),
            Some((0, false, false))
        );
        assert_eq!(
            decode_unified_battery(&[32, 2, 4, 1]),
            Some((32, false, false))
        );
    }

    #[test]
    fn unified_distinguishes_charging_and_complete() {
        assert_eq!(
            decode_unified_battery(&[50, 4, 1, 1]),
            Some((50, true, false))
        );
        assert_eq!(
            decode_unified_battery(&[100, 8, 2, 1]),
            Some((99, true, false))
        );
        assert_eq!(
            decode_unified_battery(&[99, 8, 3, 1]),
            Some((100, false, true))
        );
    }

    #[test]
    fn unified_rejects_invalid_percentage_and_truncated_status() {
        assert_eq!(decode_unified_battery(&[101, 0, 3, 1]), None);
        assert_eq!(decode_unified_battery(&[0xFF, 0, 0, 0]), None);
        assert_eq!(decode_unified_battery(&[42, 4, 1]), None);
    }
}
