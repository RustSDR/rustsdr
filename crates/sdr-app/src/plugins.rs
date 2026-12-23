//! The one place plugins are registered. Add a line per plugin (behind a Cargo feature once there are many).

use sdr_dev_file::FileDevices;
use sdr_plugin_api::Registry;

pub fn registry(files: FileDevices) -> Registry {
    let mut reg = Registry::default();
    sdr_dev_file::register(&mut reg, files);
    sdr_dev_demo::register(&mut reg);
    sdr_dev_rtlsdr::register(&mut reg);
    sdr_dev_hackrf::register(&mut reg);
    sdr_dev_msi2500::register(&mut reg);
    sdr_dev_soapy::register(&mut reg);
    sdr_dev_rtltcp::register(&mut reg);
    sdr_dev_node::register(&mut reg);
    sdr_dev_rawiq::register(&mut reg);
    sdr_dev_remote::register(&mut reg);
    sdr_ch_radio::register(&mut reg);
    sdr_ch_adsb::register(&mut reg);
    sdr_ch_analyser::register(&mut reg);
    sdr_ch_ism::register(&mut reg);
    sdr_ch_js8::register(&mut reg);
    sdr_ch_ft8::register(&mut reg);
    sdr_ch_wspr::register(&mut reg);
    sdr_ch_aprs::register(&mut reg);
    sdr_ch_ais::register(&mut reg);
    sdr_ch_lora::register(&mut reg);
    sdr_ch_pager::register(&mut reg);
    sdr_ch_tones::register(&mut reg);
    sdr_ch_dmr::register(&mut reg);
    sdr_ch_acars::register(&mut reg);
    sdr_ch_fsk::register(&mut reg);
    sdr_ch_psk::register(&mut reg);
    sdr_ch_timesig::register(&mut reg);
    sdr_ch_cubesat::register(&mut reg);
    sdr_ch_atv::register(&mut reg);
    sdr_ch_dab::register(&mut reg);
    sdr_ch_wxsat::register(&mut reg);
    sdr_ch_cellscan::register(&mut reg);
    sdr_ch_sstv::register(&mut reg);
    sdr_ch_packets::register(&mut reg);
    sdr_ch_dect::register(&mut reg);
    sdr_ch_dvbt::register(&mut reg);
    sdr_ch_sonde::register(&mut reg);
    sdr_ch_sarsat::register(&mut reg);
    sdr_ch_iridium::register(&mut reg);
    sdr_ch_vor::register(&mut reg);
    sdr_ch_gsm::register(&mut reg);
    sdr_ch_drm::register(&mut reg);
    sdr_ch_gnss::register(&mut reg);
    sdr_ch_tetra::register(&mut reg);
    sdr_ch_stdc::register(&mut reg);
    sdr_ch_flow::register(&mut reg);
    reg
}

/// Each built-in channel plugin's id and lowest IQ rate, read from one registry built once.
fn channel_rates() -> &'static std::collections::HashMap<&'static str, f64> {
    static RATES: std::sync::OnceLock<std::collections::HashMap<&'static str, f64>> = std::sync::OnceLock::new();
    RATES.get_or_init(|| {
        registry(Default::default()).rx_channels().iter().map(|p| (p.descriptor().id, p.descriptor().min_sample_rate)).collect()
    })
}

/// Whether a channel plugin with this id is built in.
pub fn has_channel(id: &str) -> bool {
    channel_rates().contains_key(id)
}

/// The lowest IQ rate a channel plugin accepts (0 if there is none with this id).
pub fn min_rate(id: &str) -> f64 {
    channel_rates().get(id).copied().unwrap_or(0.0)
}
