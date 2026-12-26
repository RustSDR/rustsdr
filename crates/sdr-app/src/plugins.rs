//! The one place plugins are registered. Add a line per plugin (behind a Cargo feature once there are many).

use sdr_dev_file::FileDevices;
use sdr_plugin_api::Registry;

pub fn registry(files: FileDevices) -> Registry {
    let mut reg = Registry::default();
    sdr_dev_file::register(&mut reg, files);
    sdr_dev_demo::register(&mut reg);
    sdr_dev_rtlsdr::register(&mut reg);
    sdr_dev_hackrf::register(&mut reg);
    sdr_dev_airspy::register(&mut reg);
    sdr_dev_airspyhf::register(&mut reg);
    sdr_dev_msi2500::register(&mut reg);
    sdr_dev_soapy::register(&mut reg);
    sdr_dev_rtltcp::register(&mut reg);
    sdr_dev_node::register(&mut reg);
    sdr_dev_rawiq::register(&mut reg);
    sdr_dev_atsmini::register(&mut reg);
    sdr_dev_remote::register(&mut reg);
    channels(&mut reg);
    sdr_ch_flow::register(&mut reg, decoders);
    reg
}

/// Every decoder but the flowgraph: what a flowgraph's Decoder block can run.
pub fn decoders() -> Registry {
    let mut reg = Registry::default();
    channels(&mut reg);
    reg
}

fn channels(reg: &mut Registry) {
    sdr_ch_radio::register(reg);
    sdr_ch_adsb::register(reg);
    sdr_ch_analyser::register(reg);
    sdr_ch_ism::register(reg);
    sdr_ch_js8::register(reg);
    sdr_ch_ft8::register(reg);
    sdr_ch_wspr::register(reg);
    sdr_ch_aprs::register(reg);
    sdr_ch_ais::register(reg);
    sdr_ch_lora::register(reg);
    sdr_ch_pager::register(reg);
    sdr_ch_tones::register(reg);
    sdr_ch_dmr::register(reg);
    sdr_ch_acars::register(reg);
    sdr_ch_fsk::register(reg);
    sdr_ch_psk::register(reg);
    sdr_ch_timesig::register(reg);
    sdr_ch_freedv::register(reg);
    sdr_ch_cubesat::register(reg);
    sdr_ch_atv::register(reg);
    sdr_ch_dab::register(reg);
    sdr_ch_wxsat::register(reg);
    sdr_ch_cellscan::register(reg);
    sdr_ch_sstv::register(reg);
    sdr_ch_packets::register(reg);
    sdr_ch_dect::register(reg);
    sdr_ch_dvbt::register(reg);
    sdr_ch_datv::register(reg);
    sdr_ch_sonde::register(reg);
    sdr_ch_sarsat::register(reg);
    sdr_ch_same::register(reg);
    sdr_ch_iridium::register(reg);
    sdr_ch_vor::register(reg);
    sdr_ch_gsm::register(reg);
    sdr_ch_drm::register(reg);
    sdr_ch_gnss::register(reg);
    sdr_ch_tetra::register(reg);
    sdr_ch_stdc::register(reg);
    sdr_ch_satdoppler::register(reg);
}

/// Each decoder's id and name, for the flowgraph palette.
pub fn decoder_names() -> &'static [(&'static str, &'static str)] {
    static NAMES: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| decoders().rx_channels().iter().map(|p| (p.descriptor().id, p.descriptor().name)).collect())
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
