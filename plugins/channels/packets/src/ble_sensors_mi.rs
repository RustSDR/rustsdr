//! Xiaomi MiBeacon product ids and data objects (UUID 0xFE95), for plaintext frames and for
//! frames opened with the key the owner entered. The frame header is read in `ble_sensors`.
//!
//! Ported from xiaomi-ble (github.com/Bluetooth-Devices/xiaomi-ble, `devices.py`, `parser.py`,
//! `locks.py`), Apache-2.0, © the xiaomi-ble authors; see THIRD_PARTY.md. Lock key ids, scale
//! profile ids and other per-person numbers in the objects are never reported.

use crate::ble_sensors::Values;
use serde_json::Value;

/// MiBeacon product id → model.
#[rustfmt::skip]
const MODELS: &[(u16, &str)] = &[
    (0x0083, "xiaomi_ym_k1501"), (0x0098, "xiaomi_miflora_hhccjcy01"), (0x00DB, "xiaomi_mmc_t201_1"),
    (0x0113, "xiaomi_ym_k1501eu"), (0x0153, "xiaomi_ylyk01yl"), (0x015D, "xiaomi_ropot_hhccpot002"),
    (0x01AA, "xiaomi_lywsdcgq"), (0x02DF, "xiaomi_jqjcy01ym"), (0x0347, "qingping_cgg1"),
    (0x0380, "xiaomi_dsl_c08"), (0x0387, "xiaomi_mho_c401"), (0x0391, "xiaomi_mmc_w505"),
    (0x03B6, "xiaomi_ylkg07yl"), (0x03BC, "xiaomi_miflora_hhccjcy01"), (0x03BF, "xiaomi_ylyb01yl_bhfrc"),
    (0x03D6, "qingping_cgh1"), (0x03DD, "xiaomi_mue4094rt"), (0x040A, "xiaomi_wx08zm"),
    (0x045B, "xiaomi_lywsd02"), (0x045C, "xiaomi_v_sk152"), (0x0489, "xiaomi_m1s_t500"),
    (0x04E1, "xiaomi_xmmf01jqd"), (0x04E6, "xiaomi_ylyk01yl_venfan"), (0x04E9, "xiaomi_mjznmsq01yd"),
    (0x055B, "xiaomi_lywsd03mmc"), (0x0576, "qingping_cgd1"), (0x0599, "xiaomi_mjznms03lm"),
    (0x066F, "qingping_cgdk2"), (0x068E, "xiaomi_ylyk01yl_fancl"), (0x069E, "xiaomi_znms16lm"),
    (0x069F, "xiaomi_znms17lm"), (0x06D3, "xiaomi_mho_c303"), (0x0784, "xiaomi_xmznms04lm"),
    (0x07BF, "xiaomi_ylai003"), (0x07F6, "xiaomi_mjyd02yl"), (0x0806, "xiaomi_t700"),
    (0x0863, "xiaomi_sjws01lm"), (0x098B, "xiaomi_mccgq02hl"), (0x098C, "xiaomi_xmznmst02yd"),
    (0x0997, "xiaomi_jtyjgd03mi"), (0x09B0, "xiaomi_loock_safe_v1"), (0x0A83, "qingping_cgpr1"),
    (0x0A8D, "xiaomi_rtcgq02lm"), (0x0B48, "qingping_cgg1"), (0x0C3C, "qingping_cgc1"),
    (0x0DE7, "xiaomi_su001_t"), (0x0DFD, "xiaomi_k9b_3btn"), (0x0E39, "xiaomi_xmznms08lm"),
    (0x11C2, "xiaomi_lockin_sv40"), (0x1203, "xiaomi_xmwsdj04mmc"), (0x1568, "xiaomi_k9b_1btn"),
    (0x1569, "xiaomi_k9b_2btn"), (0x16E4, "xiaomi_lywsd02mmc"), (0x1790, "xiaomi_t700"),
    (0x1889, "xiaomi_ms1bb_mi"), (0x1949, "xiaomi_xmwxkg01yl"), (0x1C10, "xiaomi_k9bb_1btn"),
    (0x2387, "xiaomi_xmwxkg01lm"), (0x2542, "xiaomi_lywsd02mmc"), (0x2832, "xiaomi_mjwsd05mmc"),
    (0x2AEB, "xiaomi_hs1bb_mi"), (0x30D9, "xiaomi_mjtzc01ym"), (0x3531, "xiaomi_xmpiro2sxs"),
    (0x38BB, "xiaomi_ptx_yk1_qmimb"), (0x3A61, "xiaomi_ks1"), (0x3BD5, "xiaomi_mjtzc01ym"),
    (0x3E17, "xiaomi_ks1bp"), (0x3F0F, "xiaomi_rs1bb_mi"), (0x3F4C, "linptech_ps1bb"),
    (0x45C9, "xiaomi_mjtzc02ym"), (0x4683, "xiaomi_xmosb01xs"), (0x48CF, "xiaomi_mjtzc01ym"),
    (0x4B05, "xiaomi_mjtzc03ym"), (0x4C04, "xiaomi_mjtzc02ym"), (0x4C47, "xiaomi_mjwsd05mmc"),
    (0x4C60, "xiaomi_xmpiro2gsxs"), (0x4DCB, "xiaomi_mjtzc02ym"), (0x4F59, "qingping_cgdk3"),
    (0x4FC2, "xiaomi_mjtzc01ym"), (0x50FB, "linptech_es3"), (0x520B, "linptech_ks2bb"),
    (0x55B5, "xiaomi_mjwsd06mmc"), (0x5968, "xiaomi_xmws01xs"), (0x59FA, "xiaomi_m2457b1"),
    (0x59FB, "xiaomi_m2456b1"), (0x59FC, "xiaomi_m2456b1"), (0x5BEA, "xiaomi_mjwsd06mmc"),
    (0x5DB1, "xiaomi_mbs17"), (0x613D, "rsh_qjiang_sensor_ht_002"), (0x6188, "xiaomi_m2456b1"),
    (0x6375, "xiaomi_sjws02lm"), (0x6A0F, "linptech_es5bb"), (0x6BDF, "zenmeasure_mho_h413"),
    (0x7712, "xiaomi_zhiee_flood_sj01"), (0x78A3, "linehope_afwxkg220000"), (0x78BD, "xiaomi_mjtzc03ym"),
    (0x78D1, "xiaomi_mc_comm"), (0x78DB, "yanmi_esm787"), (0x8C98, "xiaomi_mjtzc05ym"),
];

pub(crate) fn model(product: u16) -> Option<&'static str> {
    MODELS.iter().find(|m| m.0 == product).map(|m| m.1)
}

// Product ids whose objects are read differently.
const K9B_1: u16 = 0x1568;
const K9B_2: u16 = 0x1569;
const K9B_3: u16 = 0x0DFD;
const CUBE: u16 = 0x04E1;
const YLYK01YL: u16 = 0x0153;
const FANCL: u16 = 0x068E;
const VENFAN: u16 = 0x04E6;
const BHFRC: u16 = 0x03BF;
const DIMMER: u16 = 0x03B6;
const MJYD02YL: u16 = 0x07F6;
const RTCGQ02LM: u16 = 0x0A8D;
const CGPR1: u16 = 0x0A83;
const MCCGQ02HL: u16 = 0x098B;
const ZNMS17LM: u16 = 0x069F;
const DSL_C08: u16 = 0x0380;
const SAFE: u16 = 0x09B0;
const SJWS02LM: u16 = 0x6375;
const ZHIEE_FLOOD: u16 = 0x7712;
const XMOSB01XS: u16 = 0x4683;
const XMWS01XS: u16 = 0x5968;
const XMWXKG01YL: u16 = 0x1949;
const K9BB_1: u16 = 0x1C10;
const XMWXKG01LM: u16 = 0x2387;
const ES3: u16 = 0x50FB;
const ES5BB: u16 = 0x6A0F;
const KS1: [u16; 2] = [0x3A61, 0x3E17];
const KS_ONE: [u16; 2] = [0x520B, 0x78A3];

fn put(m: &mut Values, k: &str, v: impl Into<Value>) {
    m.insert(k.into(), v.into());
}
fn le(v: &[u8]) -> u64 {
    v.iter().rev().fold(0, |a, &x| a << 8 | x as u64)
}
fn f32le(v: &[u8]) -> Option<f64> {
    Some(f32::from_le_bytes(v.try_into().ok()?) as f64)
}
fn r(x: f64, decimals: i32) -> f64 {
    let p = 10f64.powi(decimals);
    (x * p).round() / p
}

/// MMC-T201 body temperature from the skin (t1) and outer (t2) sensors, as the vendor app does.
fn mmc_t201(t1: f64, t2: f64) -> f64 {
    let (a, b, c, d) = (110.975, -4.86445, 0.07764, 0.454376);
    if t2 < 0.001 || t1 < -b / (2.0 * c) {
        return t1;
    }
    let delta = (t1 - t2).min(1.5);
    (a + b * t1 + c * t1 * t1 + d * delta).max(t1)
}

/// Object 0x1001 (button, value, press type) per device kind.
fn button_1001(m: &mut Values, product: u16, v: &[u8]) {
    let [b, value, press] = *v else { return };
    const PRESS: [&str; 7] = [
        "press",
        "double_press",
        "long_press",
        "",
        "",
        "press",
        "long_press",
    ];
    let p = PRESS.get(press as usize).copied().unwrap_or("");
    // Wall switches swap double and long press.
    let switch = match press {
        0 => "press",
        1 => "long_press",
        2 => "double_press",
        _ => "",
    };
    let remote: Option<&[&str]> = match product {
        YLYK01YL => Some(&["on", "off", "brightness", "plus", "M", "min"]),
        FANCL => Some(&[
            "fan",
            "light",
            "wind_speed",
            "color_temperature",
            "wind_mode",
            "brightness",
        ]),
        VENFAN => Some(&[
            "swing",
            "power",
            "timer_60_minutes",
            "increase_wind_speed",
            "timer_30_minutes",
            "decrease_wind_speed",
        ]),
        BHFRC => Some(&[
            "stop",
            "air_exchange",
            "fan",
            "increase_speed",
            "decrease_speed",
            "dry",
            "light",
            "swing",
            "heat",
        ]),
        _ => None,
    };
    match product {
        K9B_1 if b == 0 => put(m, "button", switch),
        K9B_2 => {
            let sides = [(b == 0 || b == 2, "left"), (b == 1 || b == 2, "right")];
            for (on, s) in sides {
                if on {
                    put(m, &format!("button_{s}"), switch);
                }
            }
        }
        K9B_3 => {
            let sides = [
                ([0, 3, 5, 6].contains(&b), "left"),
                ([1, 3, 4, 6].contains(&b), "middle"),
                ([2, 4, 5, 6].contains(&b), "right"),
            ];
            for (on, s) in sides {
                if on {
                    put(m, &format!("button_{s}"), switch);
                }
            }
        }
        CUBE => match b {
            0 => put(m, "cube", "rotate_right"),
            1 => put(m, "cube", "rotate_left"),
            _ => {}
        },
        DIMMER => {
            let (ev, n) = match (press, b) {
                (3, 0) => ("press", value as u32),
                (3, 1) => ("long_press", value as u32),
                (4, 0) if value <= 127 => ("rotate_right", value as u32),
                (4, 0) => ("rotate_left", 256 - value as u32),
                (4, x) if x <= 127 => ("rotate_right_pressed", x as u32),
                (4, x) => ("rotate_left_pressed", 256 - x as u32),
                _ => return,
            };
            put(m, "dimmer", ev);
            let k = match ev {
                "press" => "presses",
                "long_press" => "duration_s",
                _ => "steps",
            };
            put(m, k, n);
        }
        _ => {
            if let Some(names) = remote {
                if let Some(n) = names.get(b as usize) {
                    put(m, "button", *n);
                    if product == YLYK01YL && b <= 1 {
                        put(m, "power_on", b == 0);
                    }
                }
            } else {
                put(m, "button", p);
                return;
            }
            put(m, "press", p);
        }
    }
}

/// Lock event 0x000B (9 bytes): action and method; the key id is a person's and is skipped.
fn lock_000b(m: &mut Values, product: u16, v: &[u8]) {
    if v.len() != 9 {
        return;
    }
    // (unlocked, kind, action)
    const ACTION: [(u8, bool, &str, &str); 10] = [
        (0, true, "lock", "unlock_outside_the_door"),
        (1, false, "lock", "locked"),
        (2, false, "antilock", "turn_on_antilock"),
        (3, true, "antilock", "release_the_antilock"),
        (4, true, "lock", "unlock_inside_the_door"),
        (5, false, "lock", "lock_inside_the_door"),
        (6, false, "childlock", "turn_on_child_lock"),
        (7, true, "childlock", "turn_off_child_lock"),
        (8, false, "lock", "lock_outside_the_door"),
        (15, true, "lock", "abnormal"),
    ];
    const METHOD: [(u8, &str); 13] = [
        (0, "bluetooth"),
        (1, "password"),
        (2, "biometrics"),
        (3, "key"),
        (4, "turntable"),
        (5, "nfc"),
        (6, "one_time_password"),
        (7, "two_step_verification"),
        (8, "coercion"),
        (9, "homekit"),
        (10, "manual"),
        (11, "automatic"),
        (15, "abnormal"),
    ];
    let (Some(a), Some(meth)) = (
        ACTION.iter().find(|x| x.0 == v[0] & 0x0F),
        METHOD.iter().find(|x| x.0 == v[0] >> 4),
    ) else {
        return;
    };
    let kind = if product == ZNMS17LM { a.2 } else { "lock" };
    match kind {
        "lock" => put(m, "unlocked", a.1),
        "childlock" => put(m, "child_lock_off", a.1),
        _ => put(m, "antilock_off", a.1),
    }
    put(m, "lock_action", a.3);
    put(m, "lock_method", meth.1);
}

/// MiBeacon objects: id (LE), size, value. A truncated object ends the list.
pub(crate) fn objects(product: u16, s: &[u8]) -> Values {
    let mut m = Values::new();
    let mut i = 0;
    while let (Some(id), Some(&n)) = (s.get(i..i + 2).map(le), s.get(i + 2))
        && let Some(v) = s.get(i + 3..i + 3 + n as usize)
    {
        i += 3 + n as usize;
        let Some(&b0) = v.first() else { continue };
        let m = &mut m;
        let tenths = |k: usize| v.get(k..k + 2).map(|x| le(x) as i16 as f64 / 10.0);
        match (id, n) {
            (0x0003, _) => put(m, "motion", true),
            (0x0006, 5) => {
                const RESULT: [&str; 7] = [
                    "match_successful",
                    "match_failed",
                    "timeout",
                    "low_quality_too_light_fuzzy",
                    "insufficient_area",
                    "skin_is_too_dry",
                    "skin_is_too_wet",
                ];
                put(m, "fingerprint_match", v[4] == 0);
                if let Some(r) = RESULT.get(v[4] as usize) {
                    put(m, "fingerprint", *r);
                }
            }
            (0x0007, _) => {
                const EV: [&str; 6] = ["open", "closed", "left_open", "knock", "pried", "stuck"];
                if let Some(e) = EV.get(b0 as usize) {
                    put(m, "door_open", [0, 2, 4].contains(&b0));
                    put(m, "door_event", *e);
                }
            }
            (0x0008, _) => {
                put(m, "armed", b0 ^ 1 != 0);
                if product == DSL_C08 {
                    put(m, "unlocked", b0 ^ 1 != 0);
                    put(m, "lock_action", "lock_outside_the_door");
                    put(m, "lock_method", "manual");
                }
            }
            (0x0010, _) => {
                put(m, "brushing", b0 == 0);
                if let Some(&x) = v.get(1) {
                    put(m, if b0 == 0 { "count" } else { "score" }, x);
                }
            }
            (0x000A, 2) if le(v) != 0 => put(m, "temperature_c", le(v) as i16 as f64 / 100.0),
            (0x000B, _) => lock_000b(m, product, v),
            (0x000F, 3) => {
                put(m, "motion", true);
                let lux = le(v);
                match product {
                    MJYD02YL | RTCGQ02LM => put(m, "light", lux >= 100),
                    CGPR1 => put(m, "illuminance_lux", lux),
                    _ => {}
                }
            }
            (0x1001, 3) => button_1001(m, product, v),
            (0x1004, 2) => put(m, "temperature_c", tenths(0)),
            (0x1005, 2) => {
                put(m, "power_on", b0 != 0);
                put(m, "temperature_c", v[1]);
            }
            (0x1006, 2) => put(m, "humidity", le(v) as f64 / 10.0),
            (0x1007, 3) => match product {
                MJYD02YL | MCCGQ02HL => put(m, "light", le(v) == 100),
                _ => put(m, "illuminance_lux", le(v)),
            },
            (0x1008, _) => put(m, "moisture_pct", b0),
            (0x1009, 2) => put(m, "conductivity_us_cm", le(v)),
            (0x1010, 2) => put(m, "formaldehyde_mg_m3", le(v) as f64 / 100.0),
            (0x1012, _) => put(m, "power_on", b0 != 0),
            (0x1013, _) => put(m, "consumable_pct", b0),
            (0x1014, _) => put(m, "wet", b0 > 0),
            (0x1015, _) => put(m, "smoke", b0 > 0),
            (0x1017, 4) => {
                put(m, "motion", le(v) <= 30);
                put(m, "no_motion_s", le(v));
            }
            (0x1018, _) => put(m, "light", b0 != 0),
            (0x1019, _) if b0 <= 2 => {
                put(m, "open", b0 != 1);
                put(m, "left_open", b0 == 2);
            }
            (0x100A, _) => put(m, "battery_pct", b0),
            (0x100D, 4) => {
                put(m, "temperature_c", tenths(0));
                put(m, "humidity", le(&v[2..]) as f64 / 10.0);
            }
            (0x100E, 1) if product == DSL_C08 => {
                put(m, "unlocked", b0 & 1 == 0);
                put(m, "child_lock_off", b0 >> 3 == 0);
            }
            (0x100F, 1) if product == SAFE && b0 <= 1 => {
                put(m, "door_open", b0 == 0);
                if b0 == 1 {
                    put(m, "unlocked", false);
                }
            }
            (0x101B, _) => put(m, "motion", false),
            (0x2000, 5) => {
                let (t1, t2) = (le(&v[..2]) as i16, le(&v[2..4]) as i16);
                if t1 < 0x7FF0 {
                    let t2 = if t2 >= 0x7FF0 { 0.0 } else { t2 as f64 / 100.0 };
                    put(m, "temperature_c", r(mmc_t201(t1 as f64 / 100.0, t2), 2));
                }
                put(m, "battery_pct", v[4]);
            }
            (0x3003, _) => {
                put(m, "brushing", b0 == 0);
                if let Some(&x) = v.get(5) {
                    put(m, "score", x);
                }
            }
            (0x4801 | 0x4C01, 4) => put(m, "temperature_c", f32le(v).map(|t| r(t, 2))),
            (0x4802 | 0x4C02, 1) => put(m, "humidity", b0),
            (0x4803 | 0x4C03 | 0x5003, _) => put(m, "battery_pct", b0),
            (0x4804 | 0x4A12, _) if (1..=2).contains(&b0) => put(m, "open", b0 == 1),
            (0x4805, 4) => put(m, "illuminance_lux", f32le(v).map(|x| r(x, 1))),
            (0x4806, 1) => {
                let k = if [SJWS02LM, ZHIEE_FLOOD].contains(&product) {
                    "bottom_wet"
                } else {
                    "wet"
                };
                put(m, k, b0 > 0);
            }
            (0x487B, 1) if product == SJWS02LM => put(m, "top_wet", b0 > 0),
            (0x4808 | 0x4C08, 4) => put(m, "humidity", f32le(v).map(|x| r(x, 1))),
            (0x480C, 1) if b0 <= 1 => put(m, "open", b0 == 0),
            (0x4818, 2) => {
                put(m, "motion", le(v) <= 30);
                put(m, "no_motion_s", le(v));
            }
            (0x483C, 1) => put(m, "occupied", b0 > 0),
            (0x483D, 4) => put(m, "pressure_present_s", le(v)),
            (0x483E, 4) => put(m, "pressure_absent_s", le(v)),
            (0x484E, _) => put(
                m,
                "occupied",
                if product == XMOSB01XS {
                    b0 == 1
                } else {
                    b0 > 0
                },
            ),
            (0x4851, _) => put(m, "detected_min", b0),
            (0x4852, _) => put(m, "cleared_min", b0),
            (0x4A01 | 0x4E01, _) => put(m, "battery_low", b0 != 0),
            (0x4A08, 4) => {
                put(m, "motion", true);
                put(m, "illuminance_lux", f32le(v).map(|x| r(x, 1)));
            }
            (0x4A0C..=0x4A0E, _) => {
                let ev = ["press", "double_press", "long_press"][(id - 0x4A0C) as usize];
                match (product, b0) {
                    (XMWS01XS, 0) => put(m, "button_left", ev),
                    (XMWS01XS, 1) => put(m, "button_right", ev),
                    (XMWS01XS, _) => {}
                    _ => put(m, "button", ev),
                }
            }
            (0x4A0F, _) if b0 == 1 => {
                put(m, "open", true);
                put(m, "removed", true);
            }
            (0x4A13, _) if b0 == 1 => put(m, "button", "press"),
            (0x4A1A, _) if b0 == 1 => {
                put(m, "open", true);
                put(m, "left_open", true);
            }
            (0x4A68, 1) if product == SJWS02LM => match b0 {
                0 | 1 => put(m, "bottom_wet", b0 == 0),
                2 | 3 => put(m, "top_wet", b0 == 2),
                _ => {}
            },
            (0x4C14 | 0x5414, _) => put(m, "mode", b0),
            (0x4C1D, 2) => put(m, "co2_ppm", le(v)),
            (0x4E0C..=0x4E0E, _) => {
                let ev = ["press", "double_press", "long_press"][(id - 0x4E0C) as usize];
                match product {
                    XMWXKG01YL => {
                        if b0 & 1 != 0 {
                            put(m, "button_left", ev);
                        }
                        if b0 & 2 != 0 {
                            put(m, "button_right", ev);
                        }
                    }
                    K9BB_1 if id == 0x4E0C => match b0 {
                        1 => put(m, "button", "press"),
                        8 => put(m, "button", "long_press"),
                        15 => put(m, "button", "double_press"),
                        _ => {}
                    },
                    XMWXKG01LM => put(m, "button", ev),
                    _ => {}
                }
            }
            (0x4E16, 9) => {
                let w = le(&v[1..5]);
                if w != 0 {
                    put(m, "weight_kg", w as f64 / 100.0);
                    put(m, "stabilized", true);
                }
            }
            (0x4E1C, _) => put(m, "reset", true),
            (0x5412, _) if product == ES3 => put(m, "occupied_close", b0 > 0),
            (0x5413, _) if product == ES5BB => put(m, "occupied_close", b0 > 0),
            (0x5422, 1) => put(
                m,
                "charging",
                ["charging", "not charging", "full"]
                    .get(b0 as usize)
                    .copied()
                    .unwrap_or("unknown"),
            ),
            (0x560C..=0x560E, _) if KS1.contains(&product) || KS_ONE.contains(&product) => {
                let ev = ["press", "double_press", "long_press"][(id - 0x560C) as usize];
                const QUAD: [&str; 4] = ["left", "mid_left", "mid_right", "right"];
                match QUAD.get((b0 as usize).wrapping_sub(1)) {
                    Some(q) if KS1.contains(&product) => put(m, &format!("button_{q}"), ev),
                    _ => put(m, "button", ev),
                }
            }
            (0x5810, 1) => put(m, "asleep", b0 ^ 1 != 0),
            (0x6461, 1) => put(m, "wearing", b0 ^ 1 != 0),
            (0x6E16, 9) => {
                let d = le(&v[1..5]);
                let mass = match d & 0x7FF {
                    0x7FF => 0,
                    x => x,
                };
                let (hr, imp) = ((d >> 11) & 0x7F, d >> 18);
                if mass == 0 && hr == 0 && imp == 0 {
                    put(m, "stabilized", false);
                    continue;
                }
                if mass != 0 {
                    put(m, "weight_kg", mass as f64 / 10.0);
                }
                if (1..127).contains(&hr) {
                    put(m, "heart_rate_bpm", hr + 50);
                }
                if imp != 0 {
                    let k = if mass == 0 && hr == 0 {
                        "impedance_high_ohm"
                    } else {
                        "impedance_low_ohm"
                    };
                    put(m, k, imp as f64 / 10.0);
                }
                put(m, "stabilized", (mass == 0 && hr == 0) || imp == 0);
            }
            _ => {}
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use crate::ble_sensors::decode;
    use serde_json::{Value, json};

    fn mi(svc: &str) -> (&'static str, Value) {
        let s: Vec<u8> = (0..svc.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&svc[i..i + 2], 16).unwrap())
            .collect();
        let r = decode(&[(0xFE95, &s[..])], None, None).unwrap();
        (r.0, Value::Object(r.1))
    }

    /// Plaintext adverts from xiaomi-ble's tests.
    #[test]
    fn library_vectors() {
        let cases = [
            (
                "5030e1048e54d3e63053e2011003010000",
                "xiaomi_xmmf01jqd",
                json!({"cube": "rotate_left"}),
            ),
            (
                "71205d01015d01008d7cc40d081001400910025702",
                "xiaomi_ropot_hhccpot002",
                json!({"moisture_pct": 64, "conductivity_us_cm": 599}),
            ),
            (
                "50400a04010a04008d7cc41310015a",
                "xiaomi_wx08zm",
                json!({"consumable_pct": 90}),
            ),
            (
                "5040d60301d6030a38c1a419100100",
                "qingping_cgh1",
                json!({"open": true, "left_open": false}),
            ),
            (
                "504063080101630838c1a4011003000000",
                "xiaomi_sjws01lm",
                json!({"button": "press"}),
            ),
            (
                "5059db780df4f80238c1a40d1004eb00e701",
                "yanmi_esm787",
                json!({"temperature_c": 23.5, "humidity": 48.7}),
            ),
            (
                "5040f6070101f60738c1a40f0003640000",
                "xiaomi_mjyd02yl",
                json!({"motion": true, "light": true}),
            ),
            (
                "5040830a0183000a38c1a40f0003640000",
                "qingping_cgpr1",
                json!({"motion": true, "illuminance_lux": 100}),
            ),
            (
                "702291030fdbab531824d0090a0002750d07",
                "xiaomi_mmc_w505",
                json!({"temperature_c": 34.45}),
            ),
            (
                "7130890437115b174371e6091000020003",
                "xiaomi_m1s_t500",
                json!({"brushing": true, "count": 3}),
            ),
            (
                "5020890401ffeeddccbbaa1000020146",
                "xiaomi_m1s_t500",
                json!({"brushing": false, "score": 70}),
            ),
            (
                "50449e0643918aeb441fd70b000920020001807c442f61",
                "xiaomi_znms16lm",
                json!({"unlocked": true, "lock_action": "unlock_outside_the_door", "lock_method": "biometrics"}),
            ),
            (
                "504068150101681538c1a4011003000000",
                "xiaomi_k9b_1btn",
                json!({"button": "press"}),
            ),
            (
                "504069150101691538c1a4011003020000",
                "xiaomi_k9b_2btn",
                json!({"button_left": "press", "button_right": "press"}),
            ),
            (
                "5040fd0d0101fd0d38c1a4011003060001",
                "xiaomi_k9b_3btn",
                json!({"button_left": "long_press", "button_middle": "long_press", "button_right": "long_press"}),
            ),
            (
                "505989180167e56638c1a41a4a0101",
                "xiaomi_ms1bb_mi",
                json!({"open": true, "left_open": true}),
            ),
            (
                "504080030180030a38c1a408000100",
                "xiaomi_dsl_c08",
                json!({"armed": true, "unlocked": true, "lock_action": "lock_outside_the_door", "lock_method": "manual"}),
            ),
            (
                "4030dd031d0300010100",
                "xiaomi_mue4094rt",
                json!({"motion": true}),
            ),
        ];
        for (hex, model, want) in cases {
            assert_eq!(mi(hex), (model, want), "{hex}");
        }
        // MMC-T201-1: body temperature from skin and outer sensors; outer error code: skin only.
        let (m, v) = mi("7022db006fc16fddf9810009002005c60d630d51");
        assert_eq!(m, "xiaomi_mmc_t201_1");
        assert_eq!(
            (v["temperature_c"].as_f64(), v["battery_pct"].as_u64()),
            (Some(36.43), Some(81))
        );
        let (_, v) = mi("7022db006fc16fddf9810009002005f808f27f42");
        assert_eq!(v, json!({"temperature_c": 22.96, "battery_pct": 66}));
        let (_, v) = mi("7022db006fc16fddf9810009002005f07ff27f42");
        assert_eq!(v, json!({"battery_pct": 66}));
    }

    #[test]
    fn objects_by_device() {
        // Remote YLYK01YL "off" long press; the dimmer rotated left 2 steps.
        assert_eq!(
            super::objects(super::YLYK01YL, &[0x01, 0x10, 3, 1, 0, 2]),
            json!({"button": "off", "power_on": false, "press": "long_press"})
                .as_object()
                .unwrap()
                .clone()
        );
        assert_eq!(
            super::objects(super::DIMMER, &[0x01, 0x10, 3, 0, 0xFE, 4]),
            json!({"dimmer": "rotate_left", "steps": 2})
                .as_object()
                .unwrap()
                .clone()
        );
        // Float temperature 0x4C01, CO2 0x4C1D, smoke 0x1015; a truncated object is dropped.
        let s = [
            0x01, 0x4C, 4, 0, 0, 0xB4, 0x41, 0x1D, 0x4C, 2, 0x58, 0x02, 0x15, 0x10, 1, 1, 0x02,
            0x10, 5,
        ];
        assert_eq!(
            super::objects(0x6BDF, &s),
            json!({"temperature_c": 22.5, "co2_ppm": 600, "smoke": true})
                .as_object()
                .unwrap()
                .clone()
        );
        // Unknown product without objects: not claimed.
        assert!(decode(&[(0xFE95, &[0x10, 0x20, 0xFF, 0xFF, 1][..])], None, None).is_none());
    }
}
