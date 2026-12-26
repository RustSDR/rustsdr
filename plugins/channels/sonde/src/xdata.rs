//! RS41 XDATA: instruments daisy-chained to the sonde's serial port (ozone sondes, frost point
//! hygrometers, particle counters), carried in the 0x7E block. Ported from xng's `xdata.rs` (MIT OR
//! Apache-2.0, see THIRD_PARTY.md).
//!
//! The block is one byte, then ASCII: two hex digits of instrument type, two of position in the
//! chain, then the instrument's own fields. Every packet is passed on as `"NAME#chain: fields"` in
//! `extra.xdata`; decoded as well, into flat `extra` keys:
//! - OIF411 (0x05) measurements: pump temperature, cell current, battery, pump current, external
//!   voltage; its ID packets (a trailing `I`): serial and software version;
//! - ECC ozone interface (0x01): cell current (nA), pump temperature (0.01 °C), pump current, battery;
//! - CFH (0x08): four raw fields (their scaling is not public).
//!
//! Ozone partial pressure is an estimate with the usual pump flow time (28.5 s per 100 ml) and no
//! background-current correction; the mixing ratio needs the air pressure.

use crate::Telemetry;
use serde_json::Value;

/// The XDATA block's id in an RS41 frame.
pub(crate) const BLOCK: u8 = 0x7E;

/// Pump flow time, seconds per 100 ml, when the pre-flight value is unknown.
const FLOW_S_PER_100ML: f64 = 28.5;

fn name(id: u8) -> Option<&'static str> {
    Some(match id {
        0x01 => "ECC",
        0x05 => "OIF411",
        0x08 => "CFH",
        0x10 => "FPH",
        0x19 => "COBALD",
        0x28 => "SLW",
        0x38 | 0x45 => "POPS",
        0x39 => "OPC",
        0x3C => "PCFH",
        0x3D => "FLASH-B",
        0x3E => "TRAPS",
        0x3F => "SKYDEW",
        0x41 => "CICANUM",
        _ => return None,
    })
}

fn hex(s: Option<&str>) -> Option<u32> {
    let s = s.filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))?;
    u32::from_str_radix(s, 16).ok()
}

/// Cell current (µA), pump temperature (°C), battery (V), pump current (mA) of an ozone packet.
type Ozone = (f64, f64, f64, f64);

fn oif411(f: &str) -> Option<(Ozone, f64)> {
    let t = hex(f.get(0..4))?;
    let pump_c = if t & 0x8000 != 0 { -1.0 } else { 1.0 } * (t & 0x7FFF) as f64 * 0.01;
    let ua = hex(f.get(4..9))? as f64 * 1e-5;
    let batt = hex(f.get(9..11))? as f64 / 10.0;
    let pump_ma = hex(f.get(11..14))? as f64;
    let ext = hex(f.get(14..16))? as f64 / 10.0;
    Some(((ua, pump_c, batt, pump_ma), ext))
}

fn ecc(f: &str) -> Option<Ozone> {
    let b = |i: usize| hex(f.get(2 * i..2 * i + 2)).map(|v| v as u8);
    let (b0, b1, b2, b3, b4, b5) = (b(0)?, b(1)?, b(2)?, b(3)?, b(4)?, b(5)?);
    Some((u16::from_be_bytes([b0, b1]) as f64 / 1000.0, i16::from_be_bytes([b2, b3]) as f64 / 100.0, b5 as f64 / 10.0, b4 as f64))
}

/// One 0x7E block's data (after the id and length, before the CRC) into `t.extra`; `pressure`
/// (hPa) gives the ozone mixing ratio.
pub(crate) fn add(data: &[u8], pressure: Option<f64>, t: &mut Telemetry) {
    let text: String = data.get(1..).unwrap_or(&[]).iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    let (Some(id), Some(chain)) = (hex(text.get(0..2)), hex(text.get(2..4))) else { return };
    let id = id as u8;
    let fields = text.get(4..).unwrap_or("").trim_end();
    let label = name(id).map_or_else(|| format!("0x{id:02X}"), str::to_string);
    let packet = Value::from(format!("{label}#{chain}: {fields}"));
    match t.extra.get_mut("xdata").and_then(Value::as_array_mut) {
        Some(list) => list.push(packet),
        None => _ = t.extra.insert("xdata".into(), Value::Array(vec![packet])),
    }
    let put = |t: &mut Telemetry, k: &str, v: f64| _ = t.extra.insert(k.into(), Value::from((v * 1000.0).round() / 1000.0));
    let ozone = match id {
        0x05 if fields.as_bytes().get(16) == Some(&b'I') => {
            if let Some(s) = fields.get(0..8) {
                t.extra.insert("oif411_serial".into(), s.trim().into());
            }
            if let Some(v) = hex(fields.get(12..16)) {
                t.extra.insert("oif411_software".into(), format!("{:.2}", v as f64 / 100.0).into());
            }
            None
        }
        0x05 => oif411(fields).map(|(o, ext)| {
            put(t, "oif411_ext_v", ext);
            o
        }),
        0x01 => ecc(fields),
        0x08 => {
            for (k, r) in [("cfh_mirror_raw", 0..6), ("cfh_optics_v_raw", 6..12), ("cfh_optics_t_raw", 12..16), ("cfh_battery_raw", 16..20)] {
                if let Some(v) = hex(fields.get(r)) {
                    put(t, k, v as f64);
                }
            }
            None
        }
        _ => None,
    };
    if let Some((ua, pump_c, batt, pump_ma)) = ozone {
        let mpa = 4.307e-3 * ua * (pump_c + 273.15) * FLOW_S_PER_100ML;
        put(t, "ozone_cell_ua", ua);
        put(t, "ozone_pump_c", pump_c);
        put(t, "ozone_battery_v", batt);
        put(t, "ozone_pump_ma", pump_ma);
        put(t, "ozone_mpa", mpa);
        if let Some(p) = pressure.filter(|&p| p > 0.0) {
            put(t, "ozone_ppbv", mpa * 1e4 / p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(body: &[u8], pressure: Option<f64>) -> Telemetry {
        let mut t = Telemetry::default();
        add(body, pressure, &mut t);
        t
    }

    #[test]
    fn oif411_measurement_and_id() {
        // Pump 25.60 °C, 2.5 µA, 14.0 V, 100 mA, 14.4 V; at 100 hPa.
        let t = run(b"\x0005010A003D0908C06490", Some(100.0));
        assert_eq!(t.extra["xdata"][0], "OIF411#1: 0A003D0908C06490");
        assert_eq!((&t.extra["ozone_pump_c"], &t.extra["ozone_cell_ua"], &t.extra["ozone_battery_v"]), (&25.6.into(), &2.5.into(), &14.0.into()));
        assert_eq!((&t.extra["ozone_pump_ma"], &t.extra["oif411_ext_v"]), (&100.0.into(), &14.4.into()));
        // 4.307e-3 · 2.5 · 298.75 · 28.5 = 91.679 mPa; at 100 hPa, 9168 ppbv.
        assert_eq!(t.extra["ozone_mpa"], 91.679);
        assert!((t.extra["ozone_ppbv"].as_f64().unwrap() - 9167.9).abs() < 0.1);
        let id = run(b"\x000501R2023485000000C8I", None);
        assert_eq!((&id.extra["oif411_serial"], &id.extra["oif411_software"]), (&"R2023485".into(), &"2.00".into()));
        assert!(!id.extra.contains_key("ozone_mpa"), "an ID packet is not a measurement");
    }

    #[test]
    fn ecc_cfh_and_unknown_instruments() {
        // 2.500 µA, -1.50 °C, 90 mA, 14.2 V; no pressure, so no mixing ratio.
        let t = run(b"\x00010109C4FF6A5A8E", None);
        assert_eq!((&t.extra["ozone_cell_ua"], &t.extra["ozone_pump_c"], &t.extra["ozone_battery_v"]), (&2.5.into(), &(-1.5).into(), &14.2.into()));
        assert!(!t.extra.contains_key("ozone_ppbv"));
        let c = run(b"\x000801123456ABCDEF0102F00D", None);
        assert_eq!((&c.extra["cfh_mirror_raw"], &c.extra["cfh_battery_raw"]), (&(0x123456 as f64).into(), &(0xF00D as f64).into()));
        // An instrument without a decoder keeps its text, under its code; two packets both listed.
        let mut t = run(b"\xed40010001 10790   31.7", None);
        add(b"\x00190200FF", None, &mut t);
        assert_eq!(t.extra["xdata"], serde_json::json!(["0x40#1: 0001 10790   31.7", "COBALD#2: 00FF"]));
        assert!(run(b"\x00zz", None).extra.is_empty(), "not XDATA text");
    }
}
