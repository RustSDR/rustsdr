//! SwitchBot adverts: service data 0xFD3D / 0x0D00 names the model (its first byte, or a 4-byte
//! model id at the end for newer devices); the readings sit in the service data or in the
//! manufacturer data (company 0x0969; `d` below is the data after the company id, `d[0..6]` the
//! MAC, skipped). Sequence numbers, firmware versions and Wi-Fi details are not reported.
//!
//! Ported from PySwitchbot (github.com/sblibs/pySwitchbot, `adv_parser.py`, `adv_parsers/`,
//! `const/`), MIT, © the PySwitchbot authors; see THIRD_PARTY.md.
//!
//! shortcut: a model is found only when the service data is in the same packet as the
//! manufacturer data (or for meters, by name); models seen only in scan responses would need
//! the two packets joined per device.

use crate::ble_sensors::{Adv, Values};
use serde_json::Value;

/// Service data first byte (bit 7 cleared, letters folded to lower case) or 4-byte model id
/// (without its leading 00/01) → model.
#[rustfmt::skip]
const MODELS: &[(u32, &str)] = &[
    (0x64, "switchbot_contact"), (0x48, "switchbot_bot"), (0x73, "switchbot_motion"),
    (0x72, "switchbot_light_strip"), (0x7B, "switchbot_curtain3"), (0x63, "switchbot_curtain"),
    (0x77, "switchbot_outdoor_meter"), (0x69, "switchbot_meter_plus"), (0x74, "switchbot_meter"),
    (0x34, "switchbot_meter_pro"), (0x35, "switchbot_meter_pro_co2"), (0x76, "switchbot_hub2"),
    (0x67, "switchbot_plug_mini_us"), (0x6A, "switchbot_plug_mini_jp"), (0x75, "switchbot_color_bulb"),
    (0x71, "switchbot_ceiling_light"), (0x6E, "switchbot_ceiling_light_pro"), (0x65, "switchbot_humidifier"),
    (0x23, "switchbot_evaporative_humidifier"), (0x6F, "switchbot_lock"), (0x24, "switchbot_lock_pro"),
    (0x78, "switchbot_blind_tilt"), (0x26, "switchbot_leak_detector"), (0x79, "switchbot_keypad"),
    (0x3C, "switchbot_relay_switch_1pm"), (0x3B, "switchbot_relay_switch_1"), (0x62, "switchbot_remote"),
    (0x27, "switchbot_universal_remote"), (0x2C, "switchbot_roller_shade"), (0x25, "switchbot_hub_mini_matter"),
    (0x7E, "switchbot_circulator_fan"), (0x2E, "switchbot_k20_vacuum"), (0x7A, "switchbot_s10_vacuum"),
    (0x33, "switchbot_k10_pro_combo_vacuum"), (0x7D, "switchbot_k10_vacuum"), (0x28, "switchbot_k10_pro_vacuum"),
    (0x2A, "switchbot_air_purifier_us"), (0x2B, "switchbot_air_purifier_jp"),
    (0x37, "switchbot_air_purifier_table_us"), (0x38, "switchbot_air_purifier_table_jp"),
    (0x2D, "switchbot_lock_lite"), (0x3E, "switchbot_garage_door_opener"), (0x3D, "switchbot_relay_switch_2pm"),
    (0x3F, "switchbot_plug_mini_eu"),
    (0x10B940, "switchbot_hub3"), (0x128248, "switchbot_hub4"), (0x10A5B8, "switchbot_lock_ultra"),
    (0x10D0B0, "switchbot_floor_lamp"), (0x1122B8, "switchbot_candle_warmer_lamp"),
    (0x10D0B1, "switchbot_strip_light_3"), (0x10D0B3, "switchbot_rgbicww_strip_light"),
    (0x10D0B4, "switchbot_rgbicww_floor_lamp"), (0x11BEF8, "switchbot_rgbicww_light_bars"),
    (0x11BB10, "switchbot_rgbicww_ceiling_light"), (0x11B340, "switchbot_circulator_fan_pro"),
    (0x10D0B7, "switchbot_permanent_outdoor_light"), (0x10D0B5, "switchbot_rgbic_neon_wire_rope_light"),
    (0x10D0B6, "switchbot_rgbic_neon_rope_light"), (0x10FBA8, "switchbot_k11_vacuum"),
    (0x10F3D8, "switchbot_climate_panel"), (0x113640, "switchbot_smart_thermostat_radiator"),
    (0x10E050, "switchbot_s20_vacuum"), (0x10CCC8, "switchbot_presence_sensor"),
    (0x11F1C0, "switchbot_art_frame_2"), (0x1295D0, "switchbot_e_ink_photo_magnet"),
    (0x113E10, "switchbot_art_frame"), (0x110378, "switchbot_keypad_vision"),
    (0x115198, "switchbot_keypad_vision_pro"), (0x116909, "switchbot_lock_vision_pro"),
    (0x116908, "switchbot_lock_vision"), (0x10FF90, "switchbot_lock_pro_wifi"), (0x121100, "switchbot_uwb_lock"),
    (0x122488, "switchbot_lock_nano"), (0x119FB8, "switchbot_lock_ultra_max"), (0x1243C8, "switchbot_plug_mini_it"),
    (0x1218D0, "switchbot_outdoor_plug_eu"), (0x110760, "switchbot_standing_fan"),
    (0x1053B0, "switchbot_weather_station"),
];

fn put(m: &mut Values, k: &str, v: impl Into<Value>) {
    m.insert(k.into(), v.into());
}
fn be16(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(i)?, *d.get(i + 1)?]))
}
fn flag(m: &mut Values, k: &str, on: bool) {
    put(m, k, on);
}

/// Temperature (decimal nibble, sign bit 7 + whole degrees) and humidity; false when both are 0.
fn th(v: &mut Values, dec: u8, int: u8, hum: u8) -> bool {
    let t = ((int & 0x7F) as u32 * 10 + (dec & 0x0F) as u32) as f64 / 10.0;
    let t = if int & 0x80 != 0 { t } else { -t };
    if t == 0.0 && hum & 0x7F == 0 {
        return false;
    }
    put(v, "temperature_c", t);
    put(v, "humidity", hum & 0x7F);
    true
}

/// The model from the service data's first byte, else from a model id at its end.
fn model(s: &[u8]) -> Option<&'static str> {
    let by_key = |k: u32| MODELS.iter().find(|m| m.0 == k).map(|m| m.1);
    let first = s.first().and_then(|&b| match b & 0x7F {
        0x48 => Some(0x48),
        0x0F => Some(0x2E),
        0x0E | 0x68 => None,
        x => Some(x as u32 | 0x20),
    });
    first.and_then(by_key).or_else(|| {
        let n = s.len();
        (n > 5).then_some(())?;
        [&s[n - 4..], &s[n - 5..n - 1]].into_iter().find_map(|x| {
            let id = u32::from_be_bytes([0, x[1], x[2], x[3]]);
            (x[0] <= 1 && id >= 0x10000).then(|| by_key(id)).flatten()
        })
    })
}

const LOCK: [&str; 8] = [
    "locked",
    "unlocked",
    "locking",
    "unlocking",
    "locking_blocked",
    "unlocking_blocked",
    "latch_locked",
    "half_locked",
];

/// Lock 2 / Pro layout (12+ bytes of manufacturer data).
fn lock_common(v: &mut Values, d: &[u8]) -> Option<()> {
    let d = d.get(..12)?;
    flag(v, "calibrated", d[7] & 0x80 != 0);
    if let Some(s) = LOCK.get(((d[7] & 0x78) >> 3) as usize) {
        put(v, "lock_state", *s);
    }
    flag(v, "door_open", d[8] & 0x10 != 0);
    flag(v, "auto_lock_paused", d[8] & 0x08 != 0);
    put(v, "battery_pct", d[9] & 0x7F);
    flag(v, "double_lock", d[10] & 0x80 != 0);
    flag(v, "unclosed_alarm", d[11] & 0x80 != 0);
    flag(v, "unlocked_alarm", d[11] & 0x40 != 0);
    Some(())
}

/// Lock Lite / Lock / Lock Vision layout (9+ bytes of manufacturer data).
fn lock_lite(v: &mut Values, d: &[u8]) -> Option<()> {
    let d9 = d.get(..9)?;
    flag(v, "calibrated", d9[7] & 0x80 != 0);
    put(v, "lock_state", LOCK[((d9[7] & 0x70) >> 4) as usize]);
    flag(v, "double_lock", d9[8] & 0x80 != 0);
    flag(v, "unlocked_alarm", d9[8] & 0x10 != 0);
    flag(v, "night_latch", d.get(9).is_some_and(|b| b & 1 != 0));
    Some(())
}

/// Light strips, lamps and bulbs: on, brightness, and colour temperature where sent.
fn light(v: &mut Values, d: &[u8], cw: Option<usize>) -> Option<()> {
    let b = *d.get(7).filter(|_| d.len() >= 9)?;
    flag(v, "on", b & 0x80 != 0);
    put(v, "brightness_pct", b & 0x7F);
    if let Some(i) = cw {
        put(v, "color_temp_k", be16(d, i)?);
    }
    Some(())
}

fn fan(v: &mut Values, d: &[u8], modes: &[&str]) -> Option<()> {
    let x = d.get(6..10)?;
    flag(v, "on", x[1] & 0x80 != 0);
    if let Some(m) = modes.get(((x[1] & 0x70) >> 4) as usize) {
        put(v, "mode", *m);
    }
    put(v, "night_light", (x[1] & 0x0C) >> 2);
    flag(v, "oscillating_horizontal", x[1] & 2 != 0);
    flag(v, "oscillating_vertical", x[1] & 1 != 0);
    put(v, "battery_pct", x[2] & 0x7F);
    put(v, "speed_pct", x[3] & 0x7F);
    Some(())
}

/// Keypad Vision (Pro): battery, alarms, doorbell.
fn keypad_vision(v: &mut Values, d: &[u8]) -> Option<u8> {
    let d = d.get(..14)?;
    flag(v, "charging", d[7] & 0x80 != 0);
    put(v, "battery_pct", d[7] & 0x7F);
    for (bit, k) in [
        (1, "lockout_alarm"),
        (2, "tamper"),
        (4, "duress_alarm"),
        (0x80, "low_temperature"),
        (0x40, "high_temperature"),
    ] {
        flag(v, k, d[8] & bit != 0);
    }
    flag(v, "doorbell", d[12] & 8 != 0);
    Some(d[13])
}

fn parse(name: &str, s: &[u8], d: &[u8], v: &mut Values) -> Option<()> {
    let n = d.len();
    let svc_battery = |v: &mut Values| {
        if let Some(b) = s.get(2) {
            put(v, "battery_pct", b & 0x7F);
        }
    };
    match name {
        "switchbot_meter"
        | "switchbot_meter_plus"
        | "switchbot_outdoor_meter"
        | "switchbot_meter_pro"
        | "switchbot_meter_pro_co2"
        | "switchbot_weather_station" => {
            let ok = if n >= 11 {
                th(v, d[8], d[9], d[10])
            } else if s.len() >= 6 {
                th(v, s[3], s[4], s[5])
            } else {
                false
            };
            ok.then_some(())?;
            if name == "switchbot_meter_pro_co2"
                && let Some(c) = be16(d, 13).filter(|&c| c <= 9999)
            {
                put(v, "co2_ppm", c);
            }
            if name == "switchbot_weather_station" && n >= 11 {
                put(v, "battery_pct", d[7] & 0x7F);
                return Some(());
            }
            svc_battery(v);
        }
        "switchbot_hub2" | "switchbot_hub_mini_matter" => {
            th(v, d.get(13)?.to_owned(), d[14], *d.get(15)?).then_some(())?;
            if name == "switchbot_hub2" {
                const LUX: [u16; 22] = [
                    0, 0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 105, 205, 317, 416, 510, 610, 707,
                    801, 897, 1023, 1091,
                ];
                let l = d[12] & 0x1F;
                put(v, "light_level", l);
                put(v, "illuminance_lux", LUX[(l as usize).min(21)]);
            }
        }
        "switchbot_hub3" | "switchbot_hub4" => {
            let x = d.get(6..17)?;
            flag(v, "sensor_inserted", x[6] & 0x20 == 0);
            flag(v, "temperature_alarm", x[7] & 0xC0 != 0);
            flag(v, "humidity_alarm", x[7] & 0x30 != 0);
            th(v, x[7], x[8], x[9]);
            flag(v, "motion", x[10] & 0x80 != 0);
            if name == "switchbot_hub3" {
                const LUX: [u16; 11] = [0, 0, 50, 90, 205, 317, 510, 610, 707, 801, 1023];
                put(v, "light_level", x[6] & 0x0F);
                put(v, "illuminance_lux", LUX[((x[6] & 0x0F) as usize).min(10)]);
            } else {
                put(v, "light_level", d[12] & 0x1F);
            }
        }
        "switchbot_climate_panel" => {
            let d = d.get(..16)?;
            flag(v, "on", d[7] & 0x80 != 0);
            put(v, "battery_pct", d[7] & 0x7F);
            th(v, d[8], d[9], d[10]);
            put(v, "humidity_alarm", d[8] >> 6 & 3);
            put(v, "temperature_alarm", d[8] >> 4 & 3);
            flag(v, "motion", d[15] & 0x80 != 0);
            flag(v, "light", d[15] >> 1 & 3 == 2);
        }
        "switchbot_contact" => {
            if n >= 13 {
                flag(v, "motion", d[7] & 0x80 != 0);
                flag(v, "open", d[7] & 0x30 != 0);
                if d[7] & 0x20 != 0 {
                    flag(v, "open_timeout", true);
                }
                flag(v, "light", d[7] & 0x40 != 0);
                put(v, "button_count", d[12] & 0x0F);
            } else {
                let s = s.get(..9)?;
                if s[3] & 0x04 != 0 {
                    flag(v, "open_timeout", true);
                }
                flag(v, "open", s[3] & 0x06 != 0);
                flag(v, "motion", s[1] & 0x40 != 0);
                flag(v, "light", s[3] & 1 != 0);
                put(v, "button_count", s[8] & 0x0F);
            }
            svc_battery(v);
        }
        "switchbot_motion" => {
            if s.len() < 6 && n < 8 {
                return None;
            }
            if let Some(s) = s.get(..6) {
                flag(v, "motion", s[1] & 0x40 != 0);
                flag(v, "light", s[5] & 0x02 != 0);
                flag(v, "led", s[5] & 0x20 != 0);
                let range = ["long", "middle", "short", "long"][(s[5] >> 2 & 3) as usize];
                put(v, "sensing_distance", range);
                put(v, "battery_pct", s[2] & 0x7F);
            }
            if n >= 8 {
                flag(v, "motion", d[7] & 0x40 != 0);
                flag(v, "light", d[7] & 0x20 != 0);
            }
        }
        "switchbot_presence_sensor" => {
            let d = d.get(..12)?;
            flag(v, "motion", d[7] & 0x40 != 0);
            put(
                v,
                "battery_range",
                ["<10%", "10-19%", "20-59%", ">=60%"][(d[7] >> 2 & 3) as usize],
            );
            put(v, "duration_s", be16(d, 8)?);
            flag(v, "led", d[11] & 0x80 != 0);
            put(v, "light_level", d[11] & 0x1F);
            svc_battery(v);
        }
        "switchbot_leak_detector" => {
            let d = d.get(..9)?;
            flag(v, "leak", d[8] & 1 != 0);
            flag(v, "tamper", d[8] & 2 != 0);
            put(v, "battery_pct", d[7] & 0x7F);
            flag(v, "battery_low", d[7] & 0x80 != 0);
        }
        "switchbot_plug_mini_us" | "switchbot_plug_mini_jp" => {
            let d = d.get(..12)?;
            flag(v, "on", d[7] == 0x80);
            put(v, "power_w", (be16(d, 10)? & 0x7FFF) as f64 / 10.0);
        }
        "switchbot_outdoor_plug_eu" => {
            let d = d.get(..14)?;
            flag(v, "on", d[7] & 0x80 != 0);
            put(v, "power_w", be16(d, 10)?);
            put(v, "power_production_w", be16(d, 12)?);
        }
        "switchbot_relay_switch_1" | "switchbot_garage_door_opener" => {
            let b = *d.get(7)?;
            flag(v, "on", b & 0x80 != 0);
            if name == "switchbot_garage_door_opener" {
                flag(v, "door_open", b & 0x20 == 0);
            }
        }
        "switchbot_relay_switch_1pm" | "switchbot_plug_mini_eu" | "switchbot_plug_mini_it" => {
            flag(v, "on", *d.get(7)? & 0x80 != 0);
            put(v, "power_w", be16(d, 10)?);
        }
        "switchbot_relay_switch_2pm" => {
            let d = d.get(..14)?;
            flag(v, "on", d[7] & 0x80 != 0);
            put(v, "power_w", be16(d, 10)?);
            flag(v, "on_2", d[7] & 0x40 != 0);
            put(v, "power_w_2", be16(d, 12)?);
        }
        "switchbot_remote" | "switchbot_keypad" => svc_battery(v),
        "switchbot_universal_remote" => {
            let b = *d.get(7)?;
            put(v, "battery_pct", b & 0x7F);
            flag(v, "charging", b & 0x80 != 0);
        }
        "switchbot_bot" => {
            let s = s.get(..3)?;
            put(v, "mode", if s[1] & 0x80 != 0 { "switch" } else { "press" });
            flag(v, "on", s[1] & 0x40 == 0);
            svc_battery(v);
        }
        "switchbot_curtain" | "switchbot_curtain3" => {
            let short = if name == "switchbot_curtain" { 5 } else { 6 };
            let (x, battery) = if n >= 11 {
                (
                    &d[8..11],
                    if n >= 13 {
                        Some(d[12])
                    } else {
                        s.get(2).copied()
                    },
                )
            } else if s.len() == short || s.len() == 6 {
                (&s[3..], Some(s[2]))
            } else {
                return None;
            };
            flag(v, "moving", x[0] & 0x80 != 0);
            put(v, "position_pct", (x[0] & 0x7F).min(100));
            if let Some(&c) = s.get(1) {
                flag(v, "calibrated", c & 0x40 != 0);
            }
            put(v, "light_level", x[1] >> 4);
            if let Some(b) = battery {
                put(v, "battery_pct", b & 0x7F);
            }
        }
        "switchbot_roller_shade" => {
            let x = d.get(6..10)?;
            flag(v, "moving", x[1] & 6 != 0);
            put(v, "position_pct", (x[2] & 0x7F).min(100));
            flag(v, "calibrated", x[2] & 0x80 != 0);
            put(v, "light_level", x[3] >> 4);
            svc_battery(v);
        }
        "switchbot_blind_tilt" => {
            let x = d.get(6..10)?;
            // Tilt: 0 = horizontal (fully open), ±100 = closed up or down.
            let tilt = ((x[2] & 0x7F) as i32 - 50) * 2;
            put(v, "open_pct", 100 - tilt.abs());
            if tilt != 0 {
                put(v, "direction", if tilt > 0 { "up" } else { "down" });
            }
            flag(v, "moving", x[2] & 0x80 != 0);
            flag(v, "calibrated", x[1] & 1 != 0);
            put(v, "light_level", x[3] >> 4);
            svc_battery(v);
        }
        "switchbot_lock" => {
            lock_lite(v, d)?;
            flag(v, "door_open", d[7] & 4 != 0);
            flag(v, "unclosed_alarm", d[8] & 0x20 != 0);
            flag(v, "auto_lock_paused", d[8] & 2 != 0);
            svc_battery(v);
        }
        "switchbot_lock_lite" | "switchbot_lock_vision" => {
            lock_lite(v, d)?;
            svc_battery(v);
        }
        "switchbot_lock_pro" | "switchbot_lock_pro_wifi" => {
            lock_common(v, d)?;
            flag(v, "low_temperature_alarm", d[11] & 0x20 != 0);
            flag(v, "left_battery_alarm", d[11] & 4 != 0);
            flag(v, "right_battery_alarm", d[11] & 2 != 0);
            if name == "switchbot_lock_pro" {
                flag(v, "charging", d[9] & 0x80 != 0);
                flag(v, "power_alarm", d[11] & 0x10 != 0);
                flag(v, "door_magnet_alarm", d[11] & 8 != 0);
            }
        }
        "switchbot_lock_ultra"
        | "switchbot_lock_vision_pro"
        | "switchbot_uwb_lock"
        | "switchbot_lock_ultra_max" => {
            lock_common(v, d)?;
            flag(v, "power_alarm", d[11] & 0x10 != 0);
        }
        "switchbot_lock_nano" => {
            let d = d.get(..11)?;
            flag(v, "calibrated", d[7] & 0x80 != 0);
            if let Some(s) = LOCK.get(((d[7] & 0x78) >> 3) as usize) {
                put(v, "lock_state", *s);
            }
            flag(v, "auto_lock_paused", d[8] & 8 != 0);
            flag(v, "night_latch", d[8] & 2 != 0);
            put(v, "battery_pct", d[9] & 0x7F);
            flag(v, "charging", ((d[8] & 1) << 1 | d[9] >> 7) == 1);
            flag(v, "unlocked_alarm", d[10] & 0x40 != 0);
            flag(v, "low_temperature_alarm", d[10] & 0x20 != 0);
            flag(v, "power_alarm", d[10] & 0x10 != 0);
            flag(v, "charging_fault", d[10] & 1 != 0);
        }
        "switchbot_keypad_vision" => {
            let b = keypad_vision(v, d)?;
            put(v, "motion_level", b & 3);
        }
        "switchbot_keypad_vision_pro" => {
            let b = keypad_vision(v, d)?;
            put(v, "radar_level", b & 3);
            put(v, "radar_distance", b >> 2 & 3);
        }
        "switchbot_smart_thermostat_radiator" => {
            let d = d.get(..13)?;
            const MODE: [&str; 6] = ["schedule", "manual", "off", "eco", "comfort", "boost"];
            flag(v, "on", d[7] & 0x80 != 0);
            put(v, "battery_pct", d[7] & 0x7F);
            let deg = |dec: u8, int: u8| {
                let t = (int & 0x7F) as f64 + dec as f64 / 10.0;
                if int & 0x80 != 0 { t } else { -t }
            };
            put(v, "temperature_c", deg(d[8] & 0x0F, d[9]));
            put(v, "target_c", deg(d[8] >> 4, d[10]));
            if let Some(m) = MODE.get((d[11] & 7) as usize) {
                put(v, "mode", *m);
            }
            put(v, "fault_code", d[12] >> 1 & 7);
            flag(v, "window_open", d[12] & 1 != 0);
        }
        "switchbot_humidifier" => {
            let s = s.get(..5)?;
            flag(v, "on", s[1] != 0);
            put(v, "level_pct", s[4]);
        }
        "switchbot_evaporative_humidifier" => {
            let d = d.get(..17)?;
            const MODE: [&str; 9] = [
                "",
                "high",
                "medium",
                "low",
                "quiet",
                "target_humidity",
                "sleep",
                "auto",
                "drying_filter",
            ];
            flag(v, "on", d[7] & 0x80 != 0);
            if let Some(m) = MODE.get((d[7] & 0x0F) as usize).filter(|m| !m.is_empty()) {
                put(v, "mode", *m);
            }
            flag(v, "child_lock", d[8] & 0x20 != 0);
            flag(v, "tank_removed", d[8] & 4 != 0);
            flag(v, "tilted", d[8] & 2 != 0);
            flag(v, "filter_missing", d[8] & 1 != 0);
            // Humidity and temperature only when a meter is bound (bit 7).
            if d[9] & 0x80 != 0 && d[9] & 0x7F <= 100 {
                put(v, "humidity", d[9] & 0x7F);
                let t = (d[10] & 0x7F) as f64 + (d[11] >> 4) as f64 / 10.0;
                put(v, "temperature_c", if d[10] & 0x80 != 0 { t } else { -t });
            }
            put(
                v,
                "water_level",
                ["empty", "low", "medium", "high"][(d[11] & 3) as usize],
            );
            let hours = be16(d, 12)? & 0x0FFF;
            put(v, "filter_run_h", hours);
            flag(v, "filter_alert", hours >= 240);
            put(v, "target_humidity_pct", d[16] & 0x7F);
        }
        "switchbot_air_purifier_us"
        | "switchbot_air_purifier_jp"
        | "switchbot_air_purifier_table_us"
        | "switchbot_air_purifier_table_jp" => {
            let x = d.get(6..14)?;
            let (mode, speed) = (x[1] & 7, x[3] & 0x7F);
            flag(v, "on", x[1] & 0x80 != 0);
            let m = match mode {
                1 if speed <= 33 => "level_1",
                1 if speed <= 66 => "level_2",
                1 => "level_3",
                2 => "auto",
                3 => "sleep",
                4 => "pet",
                _ => "",
            };
            if !m.is_empty() {
                put(v, "mode", m);
            }
            flag(v, "child_lock", x[2] & 2 != 0);
            put(v, "speed_pct", speed);
            if x[2] & 4 != 0 {
                let aqi = ["excellent", "good", "moderate", "unhealthy"];
                put(v, "air_quality", aqi[((x[4] & 6) >> 1) as usize]);
            }
            put(v, "filter_run_h", be16(x, 5)?);
            put(v, "error_code", x[7]);
        }
        "switchbot_circulator_fan" => fan(v, d, &["", "normal", "natural", "sleep", "baby"])?,
        "switchbot_standing_fan" => {
            fan(
                v,
                d,
                &["", "normal", "natural", "sleep", "baby", "custom_natural"],
            )?;
            flag(v, "charging", d[8] & 0x80 != 0);
        }
        "switchbot_circulator_fan_pro" => {
            let x = d.get(6..10)?;
            const MODE: [&str; 5] = ["", "normal", "natural", "sleep", "hurricane"];
            flag(v, "charging", x[1] & 0x80 != 0);
            put(v, "battery_pct", x[1] & 0x7F);
            flag(v, "on", x[2] & 0x80 != 0);
            if let Some(m) = MODE
                .get(((x[2] & 0x70) >> 4) as usize)
                .filter(|m| !m.is_empty())
            {
                put(v, "mode", *m);
            }
            let night = if x[2] & 4 == 0 {
                0
            } else if x[2] & 8 != 0 {
                2
            } else {
                1
            };
            put(v, "night_light", night);
            flag(v, "oscillating_horizontal", x[2] & 2 != 0);
            flag(v, "oscillating_vertical", x[2] & 1 != 0);
            put(v, "speed_pct", x[3] & 0x7F);
        }
        "switchbot_k20_vacuum"
        | "switchbot_s10_vacuum"
        | "switchbot_k10_pro_combo_vacuum"
        | "switchbot_k11_vacuum"
        | "switchbot_s20_vacuum" => {
            let d = d.get(..14)?;
            put(v, "battery_pct", d[12]);
            put(v, "work_status", d[13] & 0x3F);
        }
        "switchbot_k10_vacuum" | "switchbot_k10_pro_vacuum" => {
            let d = d.get(..9)?;
            flag(v, "dustbin_bound", d[7] & 0x80 != 0);
            flag(v, "dustbin_connected", d[7] & 0x40 != 0);
            put(v, "work_status", (d[7] & 0x10) >> 4);
            put(v, "battery_pct", d[8] & 0x7F);
        }
        "switchbot_color_bulb"
        | "switchbot_light_strip"
        | "switchbot_candle_warmer_lamp"
        | "switchbot_rgbic_neon_wire_rope_light"
        | "switchbot_rgbic_neon_rope_light" => {
            let min = if name == "switchbot_color_bulb" {
                11
            } else {
                9
            };
            (n >= min).then_some(())?;
            light(v, d, None)?;
        }
        "switchbot_ceiling_light" | "switchbot_ceiling_light_pro" => {
            let d = d.get(..11)?;
            flag(v, "on", d[10] & 0x80 != 0);
            put(v, "brightness_pct", d[7] & 0x7F);
            put(v, "color_temp_k", be16(d, 8)?);
        }
        "switchbot_floor_lamp" | "switchbot_strip_light_3" => light(v, d, Some(16))?,
        "switchbot_rgbicww_strip_light"
        | "switchbot_rgbicww_floor_lamp"
        | "switchbot_rgbicww_light_bars"
        | "switchbot_permanent_outdoor_light" => light(v, d, Some(10))?,
        "switchbot_rgbicww_ceiling_light" => {
            light(v, d, Some(10))?;
            let b = *d.get(13)?;
            flag(v, "main_on", b & 0x80 != 0);
            put(v, "main_brightness_pct", b & 0x7F);
        }
        "switchbot_art_frame" | "switchbot_art_frame_2" | "switchbot_e_ink_photo_magnet" => {
            let min = if name == "switchbot_art_frame" {
                10
            } else {
                11
            };
            let b = *d.get(7).filter(|_| n >= min)?;
            flag(v, "charging", b & 0x80 != 0);
            put(v, "battery_pct", b & 0x7F);
        }
        _ => return None,
    }
    Some(())
}

pub(crate) fn switchbot(a: &Adv) -> Option<(&'static str, Values)> {
    let svc = |u| a.service.iter().find(|s| s.0 == u).map(|s| s.1);
    let s = svc(0xFD3D).or_else(|| svc(0x0D00)).unwrap_or(&[]);
    let d = a.mfg.filter(|m| m.0 == 0x0969).map_or(&[][..], |m| m.1);
    let named = |p: &str| a.name.is_some_and(|n| n.starts_with(p));
    // No service data in this advert: the meters by name and manufacturer data length.
    let name = model(s).or_else(|| match d.len() {
        12 if s.is_empty() && named("WoIOSensorTH") => Some("switchbot_outdoor_meter"),
        11 if s.is_empty() && named("WoSensorTH") => Some("switchbot_meter"),
        _ => None,
    })?;
    let mut v = Values::new();
    parse(name, s, d, &mut v)?;
    Some((name, v))
}

#[cfg(test)]
mod tests {
    use crate::ble_sensors::decode;
    use serde_json::{Value, json};

    fn bytes(h: &str) -> Vec<u8> {
        (0..h.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Service data (0xFD3D) and manufacturer data after company 0x0969, as in PySwitchbot's tests.
    fn sb(svc: &str, mfg: &str) -> Option<(&'static str, Value)> {
        let (s, m) = (bytes(svc), bytes(mfg));
        let sd = [(0xFD3D, &s[..])];
        let mf = (!m.is_empty()).then_some((0x0969, &m[..]));
        decode(if s.is_empty() { &[] } else { &sd }, mf, None).map(|(k, v)| (k, Value::Object(v)))
    }

    #[test]
    fn library_vectors() {
        let cases = [
            (
                "7600",
                "aabbccddeeff00ff66541af182079a3200",
                "switchbot_hub2",
                json!({"temperature_c": 26.7, "humidity": 50, "light_level": 2, "illuminance_lux": 10}),
            ),
            (
                "26004e",
                "c43430374c7a184e98675e94513c0500000000",
                "switchbot_leak_detector",
                json!({"leak": false, "tamper": false, "battery_pct": 78, "battery_low": false}),
            ),
            (
                "2700",
                "aabbccddeeff00500000000000000000",
                "switchbot_universal_remote",
                json!({"battery_pct": 80, "charging": false}),
            ),
            (
                "2500",
                "e6a1cd1f5b650000000000001401983500",
                "switchbot_hub_mini_matter",
                json!({"temperature_c": 24.1, "humidity": 53}),
            ),
            (
                "2c00279f1104",
                "b0e9fe54901b2c089f11042700",
                "switchbot_roller_shade",
                json!({"moving": false, "position_pct": 31, "calibrated": true, "light_level": 1, "battery_pct": 39}),
            ),
            (
                "7e0052",
                "b0e9fe5859a87e4c5239",
                "switchbot_circulator_fan",
                json!({"on": false, "mode": "baby", "night_light": 3, "oscillating_horizontal": false,
                       "oscillating_vertical": false, "battery_pct": 82, "speed_pct": 57}),
            ),
            (
                "7d00",
                "ca3806a95ff1022064",
                "switchbot_k10_vacuum",
                json!({"dustbin_bound": false, "dustbin_connected": false, "work_status": 0, "battery_pct": 100}),
            ),
            (
                "7a0000",
                "b0e9fe00087c0a01110500104d02",
                "switchbot_s10_vacuum",
                json!({"battery_pct": 77, "work_status": 2}),
            ),
            (
                "370000952d00",
                "f09e9e966ad6a18188e40001950000",
                "switchbot_air_purifier_table_us",
                json!({"on": true, "mode": "level_3", "child_lock": false, "speed_pct": 100, "filter_run_h": 405, "error_code": 0}),
            ),
            (
                "0000640010b940",
                "b0e9fe6e5e2900ff6826d6648303993480",
                "switchbot_hub3",
                json!({"sensor_inserted": true, "temperature_alarm": false, "humidity_alarm": false,
                       "temperature_c": 25.3, "humidity": 52, "motion": true, "light_level": 3, "illuminance_lux": 90}),
            ),
            (
                "350064",
                "b0e9fe543215b7e4079ba4003702d500",
                "switchbot_meter_pro_co2",
                json!({"temperature_c": 27.7, "humidity": 36, "co2_ppm": 725, "battery_pct": 100}),
            ),
            (
                "3d000000",
                "c04e30ddb9f28ac10000000000460000",
                "switchbot_relay_switch_2pm",
                json!({"on": true, "power_w": 0, "on_2": true, "power_w_2": 70}),
            ),
            (
                "3c000000",
                "24587c08363647810000003100000000",
                "switchbot_relay_switch_1pm",
                json!({"on": true, "power_w": 49}),
            ),
            (
                "3e000000",
                "24587c05424e0f000003000000000000",
                "switchbot_garage_door_opener",
                json!({"on": false, "door_open": true}),
            ),
            (
                "0000000010d0b1",
                "c04e30e0559a859e22d0000000000000129100",
                "switchbot_strip_light_3",
                json!({"on": true, "brightness_pct": 30, "color_temp_k": 4753}),
            ),
            (
                "7100",
                "effefb9d10fe0a0118f324",
                "switchbot_ceiling_light",
                json!({"on": false, "brightness_pct": 1, "color_temp_k": 6387}),
            ),
            (
                "3f000000",
                "94a99054855e3fa1000004e600000000",
                "switchbot_plug_mini_eu",
                json!({"on": true, "power_w": 1254}),
            ),
            (
                "0000000011bb10",
                "28372f4c94b20c9e2200113a00a0",
                "switchbot_rgbicww_ceiling_light",
                json!({"on": true, "brightness_pct": 30, "color_temp_k": 4410, "main_on": true, "main_brightness_pct": 32}),
            ),
            (
                "00205f0010f3d840",
                "b0e9fe843805061405992d00000000d4000c0400",
                "switchbot_climate_panel",
                json!({"on": false, "battery_pct": 20, "temperature_c": 25.5, "humidity": 45, "humidity_alarm": 0,
                       "temperature_alarm": 0, "motion": true, "light": true}),
            ),
            (
                "00206400113640",
                "b0e9fea2547c36e4009ca34100",
                "switchbot_smart_thermostat_radiator",
                json!({"on": true, "battery_pct": 100, "temperature_c": 28.0, "target_c": 35.0, "mode": "manual",
                       "fault_code": 0, "window_open": false}),
            ),
            (
                "0020640010ccc8",
                "b0e9fe6c66aa06cc0456008c",
                "switchbot_presence_sensor",
                json!({"motion": true, "battery_range": ">=60%", "duration_s": 1110, "led": true, "light_level": 12, "battery_pct": 100}),
            ),
            (
                "00005f01110378",
                "b0e9fee5041eacdf000000000002",
                "switchbot_keypad_vision",
                json!({"charging": true, "battery_pct": 95, "lockout_alarm": false, "tamper": false, "duress_alarm": false,
                       "low_temperature": false, "high_temperature": false, "doorbell": false, "motion_level": 2}),
            ),
            (
                "00003701113e10",
                "b0e9fee2fa3815370308",
                "switchbot_art_frame",
                json!({"charging": false, "battery_pct": 55}),
            ),
            (
                "230000151c00",
                "a0a3b32c9ce6388688b59912101b00855d",
                "switchbot_evaporative_humidifier",
                json!({"on": true, "mode": "sleep", "child_lock": false, "tank_removed": false, "tilted": false,
                       "filter_missing": false, "humidity": 53, "temperature_c": 25.1, "water_level": "medium",
                       "filter_run_h": 27, "filter_alert": false, "target_humidity_pct": 93}),
            ),
            (
                "2d8064",
                "e9d511b26b5317930820",
                "switchbot_lock_lite",
                json!({"calibrated": true, "lock_state": "unlocked", "double_lock": false, "unlocked_alarm": false,
                       "night_latch": false, "battery_pct": 100}),
            ),
            (
                "0080340010a5b8",
                "b0e9feb66a3d258230340004",
                "switchbot_lock_ultra",
                json!({"calibrated": true, "lock_state": "locked", "door_open": true, "auto_lock_paused": false,
                       "battery_pct": 52, "double_lock": false, "unclosed_alarm": false, "unlocked_alarm": false,
                       "power_alarm": false}),
            ),
        ];
        for (svc, mfg, model, want) in cases {
            assert_eq!(sb(svc, mfg), Some((model, want)), "{svc} {mfg}");
        }
    }

    #[test]
    fn unknown_or_short() {
        // Unknown first byte and no model id; a known model with too short data.
        assert!(sb("0100000000", "b0e9fe6e5e2900ff6826d6648303993480").is_none());
        assert!(sb("0000640010b940", "b0e9fe6e5e29").is_none());
        // Light strips carry no battery.
        let (_, v) = sb("720064", "7c2c67c815266a52226c000000000000").unwrap();
        assert_eq!(v, json!({"on": false, "brightness_pct": 82}));
    }
}
