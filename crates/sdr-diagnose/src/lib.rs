//! A Markdown report on the USB devices that may be radios: whether RustSDR has a driver, their
//! descriptors and, for RTL2832U sticks, what answers on the tuner's I2C bus. Written to be pasted
//! into a bug report or given to an AI assistant that helps write the missing driver.

mod explain;
pub use explain::explain;

/// Radios RustSDR knows by USB ID but has no driver for. `None` = any product of that vendor.
/// The names are hints: several products share IDs.
#[cfg(not(target_arch = "wasm32"))]
const KNOWN: &[(u16, Option<u16>, &str)] = &[
    (0x1d50, Some(0x6066), "Nuand bladeRF (old ID)"),
    (0x2cf0, None, "Nuand bladeRF"),
    (0x2500, None, "Ettus Research USRP (B200/B210 family)"),
    (0x0456, Some(0xb673), "Analog Devices ADALM-PLUTO"),
    (
        0x0456,
        Some(0xb674),
        "Analog Devices ADALM-PLUTO in firmware-update mode",
    ),
    (0x1d50, Some(0x6108), "LimeSDR-USB"),
    (0x0403, Some(0x601f), "LimeSDR Mini"),
    (0x04d8, Some(0xfb56), "FUNcube Dongle Pro"),
    (0x04d8, Some(0xfb31), "FUNcube Dongle Pro+"),
    (
        0x1fc9,
        Some(0x000c),
        "NXP LPC in firmware-update mode (e.g. a HackRF in DFU mode)",
    ),
    (
        0x1df7,
        None,
        "SDRplay RSP (only the RSP1 / MSi2500 has a driver)",
    ),
    (
        0x0fd9,
        Some(0x0018),
        "Elgato EyeTV Hybrid (2008): Empia EM2884 USB bridge, Micronas DRX-K DRX3926K demodulator, NXP TDA18271HD/C2 tuner, \
         Micronas AVF 49x0B A/V decoder. A TV receiver: it delivers decoded TV (DVB-T/C transport stream, analog video), \
         no raw radio samples, so it cannot work as an SDR",
    ),
];

#[cfg(not(target_arch = "wasm32"))]
fn known(v: u16, p: u16) -> Option<&'static str> {
    KNOWN
        .iter()
        .find(|k| k.0 == v && k.1.is_none_or(|x| x == p))
        .map(|k| k.2)
}

#[cfg(target_arch = "wasm32")]
pub fn report(_all: bool) -> String {
    "Radio diagnostics need the desktop app or `rustsdr diagnose`: a browser page cannot list USB devices.".into()
}

/// The report. `all` also lists devices that do not look like radios (hubs, keyboards, …).
#[cfg(not(target_arch = "wasm32"))]
pub fn report(all: bool) -> String {
    use nusb::MaybeFuture;
    use std::fmt::Write;

    let drivers: [(&str, &[(u16, u16)]); 5] = [
        ("rtlsdr", sdr_dev_rtlsdr::IDS),
        ("hackrf", sdr_dev_hackrf::IDS),
        ("airspy", sdr_dev_airspy::IDS),
        ("airspyhf", sdr_dev_airspyhf::IDS),
        ("msi2500", sdr_dev_msi2500::IDS),
    ];
    let driver = |v, p| drivers.iter().find(|d| d.1.contains(&(v, p))).map(|d| d.0);
    let vendor_specific =
        |d: &nusb::DeviceInfo| d.class() == 0xFF || d.interfaces().any(|i| i.class() == 0xFF);
    // Apple's own internal devices are vendor-specific too; hubs never are radios.
    let radio_like = |d: &nusb::DeviceInfo| {
        driver(d.vendor_id(), d.product_id()).is_some()
            || known(d.vendor_id(), d.product_id()).is_some()
            || (vendor_specific(d) && d.vendor_id() != 0x05ac && d.class() != 0x09)
    };

    let mut devices: Vec<nusb::DeviceInfo> = match nusb::list_devices().wait() {
        Ok(d) => d.collect(),
        Err(e) => {
            return format!("# RustSDR radio diagnostics\n\nCould not list USB devices: {e}\n");
        }
    };
    devices.sort_by_key(|d| (d.bus_id().to_string(), d.port_chain().to_vec()));
    let (shown, left_out): (Vec<_>, Vec<_>) =
        devices.into_iter().partition(|d| all || radio_like(d));

    let mut out = String::new();
    let _ = writeln!(out, "# RustSDR radio diagnostics\n");
    let _ = writeln!(
        out,
        "RustSDR {} on {} ({}). For the reader, a person or an AI assistant asked to add support for a radio: \
         this lists the USB devices that could be radios, whether RustSDR has a driver for them, their USB descriptors, \
         and for RTL2832U sticks the chips that answer on the tuner's I2C bus. Serial numbers are left out. \
         RustSDR drivers live in `plugins/devices/<name>` (RTL2832U tuners in `plugins/devices/rtlsdr`) and are written \
         from public documentation and register maps only.\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(
        out,
        "Drivers in this build: rtlsdr (RTL2832U with R820T/R820T2/R828D, FC2580, FC0013), hackrf, msi2500 (SDRplay RSP1 / Mini SDR).\n"
    );
    if shown.is_empty() {
        out += "No USB device that looks like a radio is connected.\n";
    }
    for (n, d) in shown.iter().enumerate() {
        let (v, p) = (d.vendor_id(), d.product_id());
        let s = |x: Option<&str>| x.map_or("(none)".to_string(), |x| format!("\"{x}\""));
        let _ = writeln!(
            out,
            "## {}. {v:04x}:{p:04x} · {} {}\n",
            n + 1,
            d.manufacturer_string().unwrap_or("?"),
            d.product_string().unwrap_or("?")
        );
        let status = match (driver(v, p), known(v, p)) {
            (Some(drv), _) => format!("handled by the `{drv}` driver"),
            (None, Some(name)) => format!("no driver. Known as: {name}"),
            (None, None) => "no driver, ID not known to RustSDR (listed because it has a vendor-specific interface)".into(),
        };
        let _ = writeln!(out, "- RustSDR: {status}");
        let _ = writeln!(
            out,
            "- Strings: manufacturer {}, product {}, serial number {}",
            s(d.manufacturer_string()),
            s(d.product_string()),
            if d.serial_number().is_some_and(|x| !x.is_empty()) {
                "present"
            } else {
                "none"
            }
        );
        let _ = writeln!(
            out,
            "- USB {:x}.{:02x}, {} speed, device class {:02x}/{:02x}/{:02x}, release {:x}.{:02x}, bus {} port {}",
            d.usb_version() >> 8,
            d.usb_version() & 0xFF,
            d.speed().map_or("unknown".into(), |s| format!("{s:?}")),
            d.class(),
            d.subclass(),
            d.protocol(),
            d.device_version() >> 8,
            d.device_version() & 0xFF,
            d.bus_id(),
            d.port_chain()
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(".")
        );
        match d.open().wait() {
            Err(e) => {
                let _ = writeln!(out, "- Descriptors: could not open the device ({e})");
            }
            Ok(dev) => {
                for c in dev.configurations() {
                    let _ = writeln!(
                        out,
                        "- Configuration {} (bMaxPower {}):",
                        c.configuration_value(),
                        c.max_power()
                    );
                    for i in c.interface_alt_settings() {
                        let eps: Vec<String> = i
                            .endpoints()
                            .map(|e| {
                                format!(
                                    "0x{:02X} {:?} {:?} {} B",
                                    e.address(),
                                    e.transfer_type(),
                                    e.direction(),
                                    e.max_packet_size()
                                )
                            })
                            .collect();
                        let _ = writeln!(
                            out,
                            "  - interface {} alt {}: class {:02x}/{:02x}/{:02x}, endpoints: {}",
                            i.interface_number(),
                            i.alternate_setting(),
                            i.class(),
                            i.subclass(),
                            i.protocol(),
                            if eps.is_empty() {
                                "none".into()
                            } else {
                                eps.join(", ")
                            }
                        );
                    }
                }
            }
        }
        if driver(v, p) == Some("rtlsdr") {
            out += &sdr_dev_rtlsdr::diagnose(d);
        }
        out += "\n";
    }
    if !left_out.is_empty() {
        let _ = writeln!(
            out,
            "Left out: {} other USB device(s) that do not look like radios (hubs, keyboards, the computer's own devices). `rustsdr diagnose --all` lists them too.",
            left_out.len()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_ids() {
        assert_eq!(
            super::known(0x0456, 0xb673),
            Some("Analog Devices ADALM-PLUTO")
        );
        assert!(super::known(0x2cf0, 0x5250).is_some());
        // Airspys have drivers now.
        assert_eq!(super::known(0x1d50, 0x60a1), None);
        assert_eq!(super::known(0x1d50, 0x604b), None);
    }
}
