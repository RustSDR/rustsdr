//! egui frontend. Talks to the engine only through `Command`/`Event`.

use crate::engine::EngineHandle;
use crate::ui::{freq::frequency_display, theme};
use eframe::egui::{self, Color32, RichText, Sense, Stroke, Vec2};
use sdr_ch_radio::{Mode, Sca, Settings as RadioSettings};
use sdr_core::{Command, DeviceInfo, Event};
use sdr_dev_file::FileDevices;
use std::sync::{Arc, Mutex};

/// (name, bytes) of files picked or dropped in the browser, loaded asynchronously.
type LoadedFiles = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

pub struct Options {
    /// IQ file to open at start.
    pub open: Option<String>,
    /// Start sound output on Start (off in tests).
    pub audio: bool,
}

#[derive(Default)]
pub struct ChannelPicker {
    pub(crate) open: bool,
    pub(crate) focus: bool,
    pub(crate) query: String,
    pub(crate) group: Option<String>,
    pub(crate) all: Vec<sdr_ch_radio::presets::Preset>,
    pub(crate) groups: Vec<String>,
    /// Problems in the user's channel files, shown at the bottom of the window.
    pub(crate) problems: Vec<String>,
    pub(crate) store: crate::ui::channel_lists::UserStore,
    /// The channel being added or edited, shown above the list.
    pub(crate) draft: Option<crate::ui::channel_lists::Draft>,
    /// A scan through the channels shown, while it runs.
    pub(crate) scan: Option<crate::ui::chanscan::ChanScan>,
    /// Every stop of the channel scans, kept after a scan ends for the CSV export.
    pub(crate) scan_heard: Vec<crate::ui::chanscan::Heard>,
    /// The channels the search shows, for (query, group); cleared when the lists load.
    pub(crate) shown: Option<(String, Option<String>, std::sync::Arc<[sdr_ch_radio::presets::Preset]>)>,
}

pub(crate) struct ChannelView {
    pub id: u32,
    pub offset_hz: f64,
    pub settings: RadioSettings,
    pub level_db: f32,
    /// Slowly rising minimum of the level: the noise floor in this VFO.
    pub floor_db: Option<f32>,
    pub squelch_open: bool,
    /// The radio heard digital voice and muted it (`mute_digital`).
    pub digital: bool,
    pub color: Color32,
    /// Text from the channel's decoder (Morse in CW mode) and its speed estimate.
    pub decoded: String,
    pub wpm: f32,
    /// Timestamps of this receiver's recent decodes, for the 10 s decode-rate column.
    pub decode_rate: crate::ui::decode_rate::DecodeRate,
    /// Stereo pilot, RDS and sub-audible tones the receiver reports.
    pub heard: crate::ui::sound::Heard,
    /// Offsets sent to the engine and not yet echoed back, oldest first.
    pub sent_offsets: Vec<f64>,
}

impl ChannelView {
    /// The engine's report of the offset: applied unless it echoes one of ours that a newer one
    /// we sent replaces (a slow engine would otherwise jump the receiver back for a moment).
    /// Returns whether it applied.
    pub(crate) fn offset_reported(&mut self, offset_hz: f64) -> bool {
        match self.sent_offsets.iter().position(|o| (o - offset_hz).abs() < 0.5) {
            Some(i) if i + 1 < self.sent_offsets.len() => {
                self.sent_offsets.drain(..=i);
                false
            }
            _ => {
                // Our latest, or a move from elsewhere (rigctl, MCP): it is the engine's state now.
                self.sent_offsets.clear();
                self.offset_hz = offset_hz;
                true
            }
        }
    }
}

/// Visible part of the spectrum: centre (offset from the device centre) and width, in Hz.
#[derive(Clone, Copy)]
pub(crate) struct View {
    pub center: f64,
    pub span: f64,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Drag {
    None,
    Tune,
    Move { id: u32, grab: f64 },
    Edge { id: u32 },
    Pan,
    /// Drawing a box on the waterfall, from this corner.
    Mark { from: egui::Pos2 },
}

struct Toast {
    text: String,
    error: bool,
    until: f64,
}

/// One device with its own engine thread, VFOs and display. Several can run at once (tabs).
pub(crate) struct Rig {
    pub(crate) engine: EngineHandle,
    pub(crate) audio: Option<sdr_audio::AudioOut>,
    pub(crate) sample_rates: Vec<f64>,
    /// Where the radio can tune, Hz (empty: not known).
    pub(crate) frequency_ranges: Vec<(f64, f64)>,
    pub(crate) dev_settings: serde_json::Value,
    /// RustSDR sets the gain itself (see [`App::auto_gain_step`]), not the radio's own AGC.
    pub(crate) auto_gain: bool,
    /// The converter's last `InputLevel`: peak dBFS and the clipped share; and when the gain last
    /// changed by itself (app time).
    pub(crate) input: Option<(f32, f32)>,
    pub(crate) gain_changed_at: f64,
    pub(crate) device: Option<DeviceInfo>,
    pub(crate) running: bool,
    pub(crate) center_hz: f64,
    pub(crate) rate: f64,
    pub(crate) fft_size: usize,
    pub(crate) channels: Vec<ChannelView>,
    pub(crate) selected: Option<u32>,
    pub(crate) spectrum: Vec<f32>,
    /// While the Monitor sweeps a band (radio lent out): the band's centre and width, drawn instead.
    pub(crate) sweep_view: Option<(f64, f64)>,
    /// Averaged and peak-held copies of the spectrum.
    pub(crate) traces: crate::ui::spectrum::Traces,
    /// Spectrum markers (absolute Hz), placed with a right-click.
    pub(crate) markers: Vec<f64>,
    pub(crate) db_range: (f32, f32),
    pub(crate) auto_range: bool,
    /// The spectrum line's own level range; None: the waterfall's (`db_range`).
    pub(crate) plot_range: Option<(f32, f32)>,
    /// The waterfall shows the newest 1/`wf_zoom` of its history.
    pub(crate) wf_zoom: f32,
    pub(crate) wf_rows: crate::ui::spectrum_opts::RowPacer,
    pub(crate) phosphor: crate::ui::spectrum::Phosphor,
    /// Stored spectrum lines with the (centre, rate) they were taken at.
    pub(crate) memories: Vec<((f64, f64), Vec<f32>)>,
    /// The spectrum's limit line, while a mask test runs.
    pub(crate) mask: Option<crate::ui::spectrum_opts::Mask>,
    /// Following RDS alternative frequencies on the selected receiver.
    pub(crate) af: crate::ui::sound::AfFollow,
    /// Spectrum and waterfall frozen (sound keeps playing).
    pub(crate) paused: bool,
    /// Frames the screen missed: (the engine's count of dropped spectra seen so far, all
    /// dropped frames, when the last was dropped).
    pub(crate) frames_lost: (usize, usize, f64),
    pub(crate) waterfall: crate::ui::spectrum::Waterfall,
    pub(crate) view: View,
    pub(crate) drag: Drag,
    /// Space is held to pan; when a drag happened, releasing it must not start/stop.
    pub(crate) space_panned: bool,
    pub(crate) step_hz: f64,
    pub(crate) muted_volume: Option<f32>,
    /// The first VFOs have been requested for the open source (so a second rate change does not add more).
    pub(crate) vfos_requested: bool,
    /// The ADS-B decoder channel, once added.
    pub(crate) adsb: Option<u32>,
    /// The last device this tab tried to open, for Retry.
    pub(crate) last_open: Option<(String, String)>,
    pub(crate) adsb_pending: bool,
    /// A preset picked while there was no receiver: applied when the one added for it appears.
    pub(crate) preset_pending: Option<sdr_ch_radio::presets::Preset>,
    /// A start-page journey waiting for the radio it opened: run when its receiver appears.
    pub(crate) journey_pending: Option<Journey>,
    pub(crate) adsb_messages: u64,
    pub(crate) aircraft: std::collections::BTreeMap<String, crate::ui::aircraft::Plane>,
    /// JS8 / ISM / APRS / LoRa decoder running next to a VFO, and what it heard.
    pub(crate) dec: crate::ui::decoders::DecoderState,
    /// Everything this tab plays, all receivers together, and whether it is muted.
    pub(crate) master: (f32, bool),
    /// The radio is lent to an rtl_tcp server for other programs.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) share: Option<crate::ui::share::Share>,
    /// Where this radio's IQ goes over UDP, while it does.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) udp_out: Option<String>,
    /// The receiver whose own IQ goes out (rtl_tcp or loopback), while one does.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) chan_out: Option<crate::ui::share::ChanOut>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) stt: crate::ui::transcribe::RigStt,
    /// Receivers that play through their own sound output: (its name, the open output).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) outputs: std::collections::BTreeMap<u32, (String, sdr_audio::AudioOut)>,
    pub(crate) activity: crate::ui::activity::Activity,
    /// The Survey tab: room sweep, a place's normal, the band monitor, this computer.
    pub(crate) sweep: crate::ui::sweep::RoomSweep,
    pub(crate) calibrate: crate::ui::calibrate::Calibrate,
    /// The radio as it was before a tool took it: back when the last one lets go (`ui::radio_use`).
    pub(crate) radio_before: Option<crate::ui::radio_use::Before>,
    /// The last minute of raw IQ, for marking a signal in the waterfall afterwards.
    pub(crate) mark: crate::ui::mark::RigMark,
    pub(crate) rec: crate::ui::record::Recorder,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) emissions: crate::ui::emissions::Emissions,
}

impl Rig {
    /// An RTL-SDR offers up to 3.2 MS/s but loses samples above 2.4 MS/s (choppy sound, dark
    /// lines in the waterfall): fine when picked by hand, never picked for you.
    pub(crate) fn loses_samples(&self, rate: f64) -> bool {
        // The demo's 15.36 MS/s is for DJI DroneID only: everything in view is generated at that rate.
        self.device.as_ref().is_some_and(|d| match d.driver.as_str() {
            "rtlsdr" | "rtltcp" => rate > 2.4e6,
            "demo" => rate > 4e6,
            _ => false,
        })
    }

    /// The rates the radio delivers without losses, for tools that choose a rate themselves.
    pub(crate) fn steady_rates(&self) -> Vec<f64> {
        self.sample_rates.iter().copied().filter(|&r| !self.loses_samples(r)).collect()
    }

    fn new(files: &FileDevices, ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        let repaint = move || ctx.request_repaint();
        #[cfg(not(target_arch = "wasm32"))]
        let mut engine = EngineHandle::new(crate::plugins::registry(files.clone()), repaint);
        #[cfg(target_arch = "wasm32")]
        let mut engine = EngineHandle::new_web(files.clone(), repaint);
        let fft_size = 4096;
        engine.send(Command::SetFftSize(fft_size));
        engine.send(Command::ListDevices);
        let mark = crate::ui::mark::RigMark::new(&mut engine);
        Self {
            mark,
            rec: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            emissions: Default::default(),
            engine,
            audio: None,
            sample_rates: Vec::new(),
            frequency_ranges: Vec::new(),
            dev_settings: serde_json::Value::Null,
            auto_gain: false,
            input: None,
            gain_changed_at: 0.0,
            device: None,
            running: false,
            center_hz: 0.0,
            rate: 0.0,
            fft_size,
            channels: Vec::new(),
            selected: None,
            spectrum: Vec::new(),
            sweep_view: None,
            traces: Default::default(),
            markers: Vec::new(),
            db_range: (-110.0, -20.0),
            auto_range: true,
            plot_range: None,
            wf_zoom: 1.0,
            wf_rows: Default::default(),
            phosphor: Default::default(),
            memories: Vec::new(),
            mask: None,
            af: Default::default(),
            paused: false,
            frames_lost: (0, 0, 0.0),
            waterfall: Default::default(),
            view: View {
                center: 0.0,
                span: 1.0,
            },
            drag: Drag::None,
            space_panned: false,
            step_hz: 12.5e3,
            muted_volume: None,
            vfos_requested: false,
            adsb: None,
            last_open: None,
            adsb_pending: false,
            preset_pending: None,
            journey_pending: None,
            adsb_messages: 0,
            aircraft: Default::default(),
            dec: Default::default(),
            master: (1.0, false),
            #[cfg(not(target_arch = "wasm32"))]
            share: None,
            #[cfg(not(target_arch = "wasm32"))]
            udp_out: None,
            #[cfg(not(target_arch = "wasm32"))]
            chan_out: None,
            #[cfg(not(target_arch = "wasm32"))]
            stt: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            outputs: Default::default(),
            activity: Default::default(),
            sweep: Default::default(),
            calibrate: Default::default(),
            radio_before: None,
        }
    }

    /// Short name for the tab: device and tuned frequency.
    pub(crate) fn title(&self) -> String {
        match &self.device {
            Some(d) => format!(
                "{} · {}",
                d.label.split(" · ").next().unwrap_or(&d.label),
                fmt_hz(self.center_hz)
            ),
            None => "New source".into(),
        }
    }
}

pub struct App {
    pub(crate) audio_enabled: bool,
    /// RDS-TMC location tables and the table being opened.
    pub(crate) tmc: crate::ui::tmc::Tmc,
    /// First start: the disclaimer's log, while it still has to be accepted.
    pub(crate) disclaimer: Option<std::path::PathBuf>,
    /// Chosen sound output; `None` = system default.
    pub(crate) audio_output: Option<String>,
    /// The notification sounds' own output, when the user picked one: (device, stream).
    pub(crate) notify_out: Option<(String, sdr_audio::AudioOut, sdr_audio::Producer<f32>)>,
    pub(crate) astro: crate::ui::astro::Astro,
    /// Remembered between runs; see [`Prefs`].
    pub(crate) prefs: Prefs,
    pub(crate) win: crate::ui::window::WindowState,
    pub(crate) confirm_reset: bool,
    /// What was last written to disk, to save only on change.
    saved_prefs: String,
    pub(crate) errors: Vec<crate::ui::errors::ErrorBanner>,
    pub(crate) diagnose: crate::ui::diagnose::Diagnose,
    /// Events being applied belong to a background tab (Retry would act on the wrong one).
    pub(crate) in_background: bool,
    show_decoder: bool,
    decoder_tab: Option<u32>,
    pub(crate) channels: ChannelPicker,
    pub(crate) show_aircraft: bool,
    pub(crate) map: Option<crate::ui::aircraft::MapView>,
    /// The Map's satellite view: its own map, so satellites stay off the stations map.
    pub(crate) sat_map: Option<crate::ui::aircraft::MapView>,
    /// The Map shows satellites (their tracks and passes) instead of the stations around you.
    pub(crate) map_sats: bool,
    /// The Galileo code download (GPS decoder card or view): running, then its outcome.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) galileo: crate::ui::gnss::Galileo,
    /// ICAO of the aircraft whose cockpit instrument view is open, if any.
    pub(crate) show_instruments: Option<String>,
    pub(crate) drones: crate::ui::drones::Drones,
    /// Watch areas on the Map: who is inside, the cooldowns.
    pub(crate) areas: crate::ui::areas::AreaWatch,
    /// Digital voice directory editing, and the RadioID.net lists.
    pub(crate) talk: crate::ui::talkgroups::Talk,
    pub(crate) radioid: crate::ui::talkgroups::Names,
    pub(crate) watch: crate::ui::watch::Watch,
    pub(crate) files: FileDevices,
    loaded: LoadedFiles,
    /// A radio connected with "Connect a USB radio…" (WebUSB), set up asynchronously, to open.
    #[cfg(target_arch = "wasm32")]
    usb: Arc<Mutex<Option<Result<DeviceInfo, String>>>>,
    devices: Vec<DeviceInfo>,
    /// What the open device offers (from `Event::DeviceCaps`).
    pub(crate) split: f32,
    toasts: Vec<Toast>,
    pub(crate) show_help: bool,
    pub(crate) show_pi_log: bool,
    pub(crate) show_settings: bool,
    /// What is typed in the Decode tab's search field.
    pub(crate) decoder_search: String,
    /// The decoder whose page is open as a tab (its catalogue key).
    pub(crate) dec_page: Option<&'static str>,
    pub(crate) windows: std::collections::HashMap<&'static str, crate::ui::winctl::WinState>,
    /// The main-area tabs (Spectrum, the main views, open tool views).
    pub(crate) tabs: crate::ui::winctl::Tabs,
    pub(crate) show_about: bool,
    pub(crate) settings_tab: crate::ui::settings::SettingsTab,
    side_tab: crate::ui::settings::SideTab,
    /// Simple mode: the rail's More tools opened for this session.
    /// The decoder list, the Tools home and the Radio page are open (views of their own).
    pub(crate) decode_open: bool,
    pub(crate) tools_home: bool,
    pub(crate) radio_open: bool,
    /// The Radio page's tab: Sources, Radio settings or Share.
    pub(crate) radio_tab: crate::ui::jobs::RadioTab,
    /// Simple mode: the colour controls under the waterfall opened for this session.
    colours_open: bool,
    path: String,
    pub(crate) now: f64,
    /// The device shown now; the others keep running in `rigs` (the active slot is `None`).
    pub(crate) rig: Rig,
    pub(crate) rigs: Vec<Option<Rig>>,
    pub(crate) active: usize,
    pub(crate) ctx: egui::Context,
    /// Files the user is picking, and what each is for (see [`App::choose_file`]).
    pub(crate) picks: Vec<crate::platform::Pick>,
    pub(crate) analysis: Option<crate::ui::analysis::AnalysisView>,
    pub(crate) show_analysis: bool,
    /// The Identify tab shows the signal database (desktop) rather than the measured signal.
    pub(crate) identify_db: bool,
    pub(crate) ai_keys: std::collections::BTreeMap<String, String>,
    net_addr: String,
    /// A raw IQ stream typed on the start page (`iqtcp://…`, `iqudp://…`, `soundiq://…`).
    iq_in: String,
    /// The ATS-Mini row's port and sound input on the start page.
    pub(crate) atsmini: crate::ui::atsmini::Pick,
    /// Where IQ over UDP goes, and in which format.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) iq_out: (String, sdr_core::iq::IqFormat),
    /// Where the selected receiver's IQ goes: an rtl_tcp port, and a loopback name.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) chan_out_to: (u16, String),
    /// Address typed for a rustsdr-node (Raspberry Pi).
    pub(crate) node_addr: String,
    pub(crate) pairing: Option<crate::ui::nodes::Pairing>,
    /// When the start page last looked for radios (seconds, egui time).
    last_scan: f64,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) rigctl: Option<crate::ui::network::Rigctl>,
    /// The aircraft decoder's Beast and SBS servers, while on.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) adsb_feed: sdr_ch_adsb::feed::Feed,
    pub(crate) space: crate::ui::space::Space,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) transcripts: crate::ui::transcribe::Transcripts,
    pub(crate) keys: crate::ui::keys::Keys,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) licences: crate::ui::licences::Licences,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) tx: crate::ui::transmit::Tx,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) spots: crate::ui::spots::Spots,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) hamdv: crate::ui::hamdv::Hamdv,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) js8: crate::ui::js8inbox::Js8Inbox,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) js8api: Option<crate::ui::js8call::Api>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) js8log: crate::ui::js8log::Js8Log,
    /// The general heard log: a bounded, in-memory row per decoded contact.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) heardlog: crate::ui::heardlog::HeardLog,
    /// Per-band FT8/FT4 tracking behind the band-opening alert.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) bandopen: crate::ui::bandopen::BandOpen,
    /// Watch-list debounce times and the add-rule draft (`ui::decodewatch`).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) decodewatch: crate::ui::decodewatch::DecodeWatch,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) nmea: crate::ui::nmea::NmeaOut,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) mqtt: crate::ui::mqtt::Mqtt,
    /// The DX cluster connection and its spots, while connected.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) dx: Option<crate::ui::dxcluster::DxCluster>,
    /// The APRS-IS iGate connection, while connected.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) igate: Option<crate::ui::igate::Igate>,
    /// The SondeHub upload queue.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) sondehub: crate::ui::sondehub::Sondehub,
    /// Why the last decode could not be written to the daily log.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) decode_log_error: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) mcp: Option<crate::ui::assistants::McpServer>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) radar: crate::ui::radar::Radar,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) packet: crate::ui::packet_bbs::Packet,
    /// The Transmit tab (HackRF transmit for learning).
    pub(crate) sdr_tx: crate::ui::sdr_tx::SdrTx,
    pub(crate) antenna: crate::ui::antenna::Antenna,
    pub(crate) fox: crate::ui::fox::Fox,
    pub(crate) vna: crate::ui::vna::Vna,
    pub(crate) sky: crate::ui::sky::Sky,
    pub(crate) meteors: crate::ui::meteors::Meteors,
    pub(crate) sid: crate::ui::sid::Sid,
    pub(crate) fieldstrength: crate::ui::fieldstrength::FieldStrength,
    pub(crate) position: crate::ui::position::Position,
    pub(crate) spectro3d: crate::ui::spectro3d::Spectro3d,
    pub(crate) qrss: crate::ui::qrss::Qrss,
    pub(crate) mapdata: crate::ui::mapdata::MapData,
    /// Where aircraft positions came from this session, for the Map's coverage heat map.
    pub(crate) heat: crate::ui::aircraft::Heat,
    /// FIS-B weather radar blocks and airspace shapes, for the Map.
    pub(crate) fisb_map: crate::ui::aircraft::FisbMap,
    /// Possible GNSS interference, from aircraft reporting a degraded position; shown on the Map.
    pub(crate) gnss: sdr_session::gnss::Interference,
    /// Aircraft, ships and this receiver counted per map cell per hour and day, with the share
    /// degraded; closed cells go to the interference folder; and the UTC day it was last pruned.
    pub(crate) gnss_cells: sdr_session::gnss_cells::Cells,
    /// ACARS, VDL2 and HFDL messages heard across every receiver, so copies merge into one row.
    pub(crate) acars_copies: sdr_ch_acars::message::Copies,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) gnss_cells_pruned: i64,
    pub(crate) schedule: crate::ui::schedule::Schedule,
    pub(crate) flow: crate::ui::flow::FlowView,
    pub(crate) workbench: crate::ui::workbench::Workbench,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) sigid: crate::ui::sigid::SigId,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) eibi: crate::ui::eibi::Eibi,
        pub(crate) space_weather: crate::ui::spaceweather::SpaceWeather,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) scpi: crate::ui::scpi::Scpi,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) iot: crate::ui::iot::Iot,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) limerfe: crate::ui::limerfe::LimeRfe,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) jog: Option<crate::ui::jog::Jog>,
    pub(crate) bigfreq: crate::ui::bigfreq::BigFreq,
    pub(crate) per: crate::ui::per::Per,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) show_connections: bool,
}

/// (label, what it is for, bandwidth presets in Hz, tuning step in Hz)
pub(crate) fn mode_info(m: Mode) -> (&'static str, &'static str, &'static [f64], f64) {
    match m {
        Mode::Wfm => (
            "WFM",
            "Wide FM: FM broadcast radio, 87.5–108 MHz",
            &[150e3, 200e3, 250e3],
            100e3,
        ),
        Mode::Nfm => (
            "NFM",
            "Narrow FM: walkie-talkies, PMR446, ham repeaters, marine VHF and most other VHF/UHF voice",
            &[6.25e3, 12.5e3, 25e3],
            12.5e3,
        ),
        Mode::Am => (
            "AM",
            "AM: airband (118–137 MHz), medium- and shortwave broadcast",
            &[6e3, 8.33e3, 10e3, 15e3],
            5e3,
        ),
        Mode::Dsb => (
            "DSB",
            "Double sideband: AM without a carrier (rare)",
            &[4e3, 6e3, 10e3],
            1e3,
        ),
        Mode::Usb => (
            "USB",
            "Upper sideband: ham voice above 10 MHz, HF utility, digital modes such as FT8 and JS8",
            &[2.4e3, 2.8e3, 3.2e3],
            100.0,
        ),
        Mode::Lsb => (
            "LSB",
            "Lower sideband: ham voice below 10 MHz",
            &[2.4e3, 2.8e3, 3.2e3],
            100.0,
        ),
        Mode::Cw => (
            "CW",
            "Morse code: narrow filter, signals become an audible tone",
            &[250.0, 500.0, 1e3],
            100.0,
        ),
    }
}

/// How far a weak signal's edge keeps from a zero-IF radio's centre spike and from the band edge.
pub(crate) const SPIKE_CLEAR_HZ: f64 = 150e3;

/// Whether radio centre `c` suits receivers at `freqs`: each at least 20 kHz from the DC spike, and
/// each one's mirror image (2·c − f, which an RTL-SDR rejects by only 25–40 dB) at least 25 kHz from
/// every other receiver.
fn centre_suits(c: f64, freqs: &[f64]) -> bool {
    freqs.iter().all(|&f| (f - c).abs() >= 20e3)
        && freqs.iter().enumerate().all(|(i, &f)| freqs.iter().enumerate().all(|(j, &g)| i == j || (2.0 * c - f - g).abs() >= 25e3))
}

/// A radio centre for receivers at `freqs` with a sample rate `rate` that [`centre_suits`] them,
/// every receiver inside the inner 90 % of the span; the one nearest their middle, on a 1 kHz grid.
/// `None` when they do not fit in one span or no centre suits them.
pub(crate) fn fit_centre(freqs: &[f64], rate: f64) -> Option<f64> {
    let (lo, hi) = freqs.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &f| (a.min(f), b.max(f)));
    let half = 0.45 * rate;
    let mid = ((lo + hi) / 2e3).round() * 1e3;
    let steps = (half / 1e3) as i64;
    (0..=steps)
        .flat_map(|k| [mid + k as f64 * 1e3, mid - k as f64 * 1e3])
        .find(|&c| hi - c <= half && c - lo <= half && centre_suits(c, freqs))
}
const VIEW_WIDTH_TIP: &str = "Sample rate: how much spectrum you see at once. Wider shows more signals but costs more CPU and USB bandwidth; lower it if the audio stutters.";
/// The next automatic gain from the radio's gain steps, the current gain `g`, a ceiling, the
/// converter's peak and clipped share, and the seconds since the gain last changed; `None`: stay.
fn gain_target(gains: &[f64], g: f64, max: f64, peak_dbfs: f32, clipped: f32, since: f64) -> Option<f64> {
    let hot = clipped > 1e-4 || peak_dbfs > -1.0;
    let quiet = clipped == 0.0 && peak_dbfs < -12.0 && since > 5.0;
    let t = if hot {
        gains.iter().copied().rfind(|&v| v <= g - 3.0).or(gains.first().copied())
    } else if quiet {
        gains.iter().copied().find(|&v| v >= g + 2.0).filter(|&v| v <= max)
    } else {
        None
    };
    t.filter(|t| (t - g).abs() > 0.05)
}

const GAIN_TIP: &str = "Amplification at the antenna. Raise it until weak signals stand out from the noise. If the signal meter turns red or ghost signals appear across the waterfall, lower it.";

pub(crate) fn fmt_hz(hz: f64) -> String {
    let a = hz.abs();
    if a >= 1e9 {
        format!("{:.6} GHz", hz / 1e9)
    } else if a >= 1e6 {
        format!("{:.4} MHz", hz / 1e6)
    } else if a >= 1e3 {
        format!("{:.2} kHz", hz / 1e3)
    } else {
        format!("{hz:.0} Hz")
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, opts: Options) -> Self {
        theme::apply(&cc.egui_ctx);
        #[cfg(target_arch = "wasm32")]
        crate::platform::move_old_browser_keys();
        // Your own presets (docs/config.md); tests run without audio and see only the built-in ones.
        if opts.audio
            && let Some(dir) = config_dir()
        {
            sdr_catalog::set_user_folder(dir);
        }
        let files = FileDevices::default();
        let mut rig = Rig::new(&files, &cc.egui_ctx);
        let (prefs, prefs_error) = if opts.audio {
            Prefs::load()
        } else {
            (Prefs::default(), None)
        };
        rig.engine.send(Command::SetSpectrumOptions(prefs.spec.fft));
        if let Some(m) = &prefs.monitor {
            rig.sweep.mon = m.clone();
        }
        let mut app = Self {
            audio_enabled: opts.audio,
            tmc: Default::default(),
            // Not in tests (no sound): they never touch the real settings folder.
            disclaimer: config_dir().filter(|_| opts.audio).and_then(|d| crate::ui::disclaimer::pending(d.join("disclaimer.log"))),
            audio_output: prefs.audio_output.clone(),
            notify_out: None,
            astro: Default::default(),
            prefs,
            win: Default::default(),
            confirm_reset: false,
            saved_prefs: String::new(),
            errors: Vec::new(),
            diagnose: Default::default(),
            in_background: false,
            show_decoder: true,
            decoder_tab: None,
            channels: ChannelPicker {
                store: if opts.audio {
                    Default::default()
                } else {
                    crate::ui::channel_lists::UserStore::in_memory()
                },
                ..Default::default()
            },
            show_aircraft: false,
            map: None,
            sat_map: None,
            map_sats: false,
            #[cfg(not(target_arch = "wasm32"))]
            galileo: Default::default(),
            show_instruments: None,
            drones: Default::default(),
            areas: Default::default(),
            talk: Default::default(),
            radioid: crate::ui::talkgroups::Names::new(opts.audio, &cc.egui_ctx),
            watch: Default::default(),
            files,
            loaded: Default::default(),
            #[cfg(target_arch = "wasm32")]
            usb: Default::default(),
            devices: Vec::new(),
            split: 0.4,
            toasts: Vec::new(),
            show_help: false,
            show_pi_log: false,
            show_settings: false,
            decoder_search: String::new(),
            dec_page: None,
            windows: Default::default(),
            tabs: Default::default(),
            show_about: false,
            settings_tab: Default::default(),
            side_tab: Default::default(),
            decode_open: false,
            tools_home: false,
            radio_open: false,
            radio_tab: Default::default(),
            colours_open: false,
            path: String::new(),
            now: 0.0,
            rig,
            rigs: vec![None],
            active: 0,
            ctx: cc.egui_ctx.clone(),
            picks: Vec::new(),
            analysis: None,
            show_analysis: false,
            identify_db: false,
            net_addr: String::new(),
            iq_in: String::new(),
            atsmini: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            iq_out: ("127.0.0.1:7356".into(), sdr_core::iq::IqFormat::Cs16),
            #[cfg(not(target_arch = "wasm32"))]
            chan_out_to: (1235, "rx".into()),
            node_addr: String::new(),
            pairing: None,
            last_scan: 0.0,
            #[cfg(not(target_arch = "wasm32"))]
            rigctl: None,
            #[cfg(not(target_arch = "wasm32"))]
            adsb_feed: Default::default(),
            space: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            transcripts: Default::default(),
            keys: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            licences: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            tx: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            spots: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            hamdv: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            js8: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            js8api: None,
            #[cfg(not(target_arch = "wasm32"))]
            js8log: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            heardlog: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            bandopen: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            decodewatch: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            nmea: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            mqtt: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            dx: None,
            #[cfg(not(target_arch = "wasm32"))]
            igate: None,
            #[cfg(not(target_arch = "wasm32"))]
            sondehub: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            decode_log_error: None,
            #[cfg(not(target_arch = "wasm32"))]
            mcp: None,
            #[cfg(not(target_arch = "wasm32"))]
            radar: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            packet: Default::default(),
            sdr_tx: Default::default(),
            antenna: Default::default(),
            fox: Default::default(),
            vna: crate::ui::vna::Vna::new(opts.audio),
            sky: Default::default(),
            meteors: Default::default(),
            sid: Default::default(),
            fieldstrength: Default::default(),
            position: Default::default(),
            spectro3d: Default::default(),
            qrss: Default::default(),
            mapdata: Default::default(),
            heat: Default::default(),
            fisb_map: Default::default(),
            gnss: Default::default(),
            gnss_cells: Default::default(),
            acars_copies: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            gnss_cells_pruned: 0,
            flow: Default::default(),
            workbench: Default::default(),
            schedule: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            sigid: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            eibi: Default::default(),
                        space_weather: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            scpi: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            iot: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            limerfe: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            jog: None,
            bigfreq: Default::default(),
            per: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            show_connections: false,
            ai_keys: if opts.audio {
                crate::ui::analysis::load_keys()
            } else {
                Default::default()
            },
        };
        if let Some(e) = prefs_error {
            app.error(e);
        }
        app.init_nodes();
        app.apply_window();
        #[cfg(not(target_arch = "wasm32"))]
        app.apply_network();
        #[cfg(not(target_arch = "wasm32"))]
        app.apply_mcp();
        #[cfg(not(target_arch = "wasm32"))]
        app.apply_mqtt();
        if let Some(path) = opts.open {
            if path == "demo" {
                app.open_demo();
            } else if path.starts_with("atsmini://") {
                app.open_device(sdr_dev_atsmini::DRIVER, path);
            } else if path.starts_with("node://") {
                app.open_device(sdr_dev_node::DRIVER, path);
            } else if let Some(id) = path
                .strip_prefix("rtlsdr")
                .filter(|r| r.is_empty() || r.starts_with(':'))
            {
                // `sdr-app rtlsdr` (first dongle) or `sdr-app rtlsdr:ID`.
                app.open_device("rtlsdr", id.trim_start_matches(':').to_string());
            } else {
                app.open_file(path);
            }
        }
        app
    }

    /// The spectrum currently shown (for UI tests).
    /// Change device settings as the Radio tab would (for UI tests).
    #[doc(hidden)]
    pub fn set_device_settings(&mut self, v: serde_json::Value) {
        self.rig.dev_settings = v.clone();
        self.rig.engine.send(Command::SetDeviceSettings(v));
    }

    /// Set the calibration window's reference signal (for UI tests; the window has a field for it).
    #[doc(hidden)]
    pub fn set_calibration_reference(&mut self, mhz: f64, wide: bool) {
        self.rig.calibrate.set_reference(mhz, wide);
    }

    /// The calibration window's last result: ppm seen and spread, or why it failed (for UI tests).
    #[doc(hidden)]
    pub fn calibration_result(&self) -> Option<Result<(f64, f64), String>> {
        self.rig.calibrate.result()
    }

    /// The device settings as the radio last reported them (for UI tests).
    #[doc(hidden)]
    pub fn device_settings(&self) -> &serde_json::Value {
        &self.rig.dev_settings
    }

    /// Tests: whether the live spectrum strip was drawn above the active tab this frame.
    #[doc(hidden)]
    pub fn strip_shown(&self) -> bool {
        self.tabs.strip
    }

    #[doc(hidden)]
    pub fn shown_spectrum(&self) -> &[f32] {
        &self.rig.spectrum
    }

    /// In-memory recordings (dropped files, marked boxes), for UI tests.
    #[doc(hidden)]
    pub fn memory_files(&self) -> Vec<String> {
        self.files.names()
    }

    /// Receiving state and view centre offset in Hz (for UI tests).
    #[doc(hidden)]
    pub fn running_and_view(&self) -> (bool, f64) {
        (self.rig.running, self.rig.view.center)
    }

    /// The radio's centre and the selected receiver's offset in Hz (for UI tests).
    #[doc(hidden)]
    pub fn receiver_mode_and_width(&self) -> Option<(String, f64)> {
        self.selected_channel().map(|c| (format!("{:?}", c.settings.mode), c.settings.bandwidth_hz))
    }

    /// Plugin events so far by kind: how many and the latest (UI tests check each decoder).
    #[doc(hidden)]
    pub fn event_kinds(&self) -> std::collections::BTreeMap<String, (usize, serde_json::Value)> {
        self.rig.dec.kinds.clone()
    }

    /// The Decode tab's decoders, and the lines the running one has listed, newest first.
    #[doc(hidden)]
    pub fn decoder_ids() -> Vec<&'static str> {
        crate::ui::decoders::DECODERS.iter().map(|d| d.id).collect()
    }

    /// Picks the band whose label contains `part` on a decoder's card.
    #[doc(hidden)]
    pub fn choose_band(&mut self, id: &str, part: &str) {
        if let Some(d) = crate::ui::decoders::def(id)
            && let Some(i) = d.bands().iter().position(|b| b.0.contains(part))
        {
            self.rig.dec.band.insert(d.id, i);
        }
    }

    #[doc(hidden)]
    pub fn decoded_lines(&self) -> Vec<String> {
        self.rig.dec.log.iter().map(|l| l.1.clone()).collect()
    }

    /// Starts a decoder by id, or stops the running one with `None`.
    #[doc(hidden)]
    pub fn run_decoder(&mut self, id: Option<&str>) {
        match id.and_then(crate::ui::decoders::def) {
            Some(d) => self.start_decoder(d.id),
            None if id == Some("adsb") => self.start_adsb(),
            None => self.stop_decoders(),
        }
    }

    /// Starts the band monitor on the catalogue band whose name contains `name`, or stops it.
    #[doc(hidden)]
    pub fn watch_band(&mut self, name: Option<&str>) {
        if let Some(b) = name.and_then(|n| self.rig.sweep.cat.bands.iter().find(|b| b.name.contains(n))) {
            self.rig.sweep.mon = crate::ui::sweep::Monitor::from(b);
        }
        self.monitor_toggle();
    }

    /// The selected receiver's volume (for UI tests).
    #[doc(hidden)]
    pub fn selected_volume(&self) -> f32 {
        self.selected_channel().map_or(f32::NAN, |c| c.settings.volume)
    }

    /// What is using the radio, by name (`ui::radio_use`).
    #[doc(hidden)]
    pub fn radio_in_use(&self) -> Vec<String> {
        self.radio_users().into_iter().map(|u| u.1).collect()
    }

    /// Removes every receiver (for UI tests).
    #[doc(hidden)]
    pub fn remove_receivers(&mut self) {
        for id in self.rig.channels.iter().map(|c| c.id).collect::<Vec<_>>() {
            self.rig.engine.send(Command::RemoveChannel { id });
        }
    }

    /// Picks the preset `name` as the Presets tab does (for UI tests); false when there is none.
    #[doc(hidden)]
    pub fn pick_preset(&mut self, name: &str) -> bool {
        if self.channels.all.is_empty() {
            self.reload_channels();
        }
        let Some(p) = self.channels.all.iter().find(|p| p.name == name).cloned() else { return false };
        self.apply_preset(&p);
        true
    }

    /// The colour controls under the waterfall: kept as set in Advanced mode, opened on request in
    /// Simple mode.
    fn colours_shown(&self) -> bool {
        if self.prefs.advanced { !self.prefs.hide_colours } else { self.colours_open }
    }

    /// Simple or Advanced mode, as the rail's switch sets it (tests pick one).
    #[doc(hidden)]
    pub fn set_advanced(&mut self, on: bool) {
        self.prefs.advanced = on;
    }

    /// The station's location as Settings sets it, and whether the SondeHub notice was accepted
    /// (for UI tests).
    #[doc(hidden)]
    pub fn set_location(&mut self, pos: (f64, f64)) -> bool {
        self.prefs.location = Some(pos);
        self.prefs.sondehub_noticed
    }

    /// A fixed station heard strongest at `pos`, as a decoder notes it (tests fill the Map with it).
    #[doc(hidden)]
    pub fn note_heard(&mut self, key: &str, name: &str, pos: (f64, f64), db: f32) {
        crate::ui::heard::note(&mut self.prefs.where_heard, key.into(), name.into(), pos, db, 0.0);
    }

    /// Tune the radio's centre (for UI tests).
    #[doc(hidden)]
    pub fn set_frequency(&mut self, hz: f64) {
        self.rig.engine.send(Command::SetFrequency { hz });
    }

    /// A decoder event as if the running decoder sent it (for UI tests).
    #[doc(hidden)]
    pub fn decoded(&mut self, kind: &str, payload: serde_json::Value) {
        self.on_decoded(kind, payload, None);
    }

    /// A decoder's event, handled as if the decoder had sent it, with the WSJT-X output on and sent
    /// to `wsjtx` (tests listen there).
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn decoded_with_wsjtx(&mut self, wsjtx: &str, kind: &str, payload: serde_json::Value) {
        (self.prefs.js8log.wsjtx, self.prefs.js8log.wsjtx_addr) = (true, wsjtx.into());
        self.on_decoded(kind, payload, None);
    }

    /// Receivers playing through their own sound output: (receiver, output name).
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    pub fn rig_outputs(&self) -> Vec<(u32, String)> {
        self.rig.outputs.iter().map(|(id, o)| (*id, o.0.clone())).collect()
    }

    #[doc(hidden)]
    pub fn centre_and_offset(&self) -> (f64, f64) {
        (self.rig.center_hz, self.selected_channel().map_or(f64::NAN, |c| c.offset_hz))
    }

    pub(crate) fn toast(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        if let Some(e) = crate::ui::settings::Event::of_toast(&text, error) {
            self.notify_sound(e);
        }
        self.toasts.retain(|t| t.text != text);
        self.toasts.push(Toast {
            text,
            error,
            until: self.now + if error { 8.0 } else { 4.0 },
        });
    }

    fn open_file(&mut self, id: String) {
        #[cfg(not(target_arch = "wasm32"))]
        if crate::ui::radar::is_recording(&id) {
            self.radar_play(id);
            return;
        }
        self.path = id.clone();
        self.open_device("file", id);
    }

    /// Retry after an error: close whatever is half-open and open the device again.
    pub(crate) fn reopen(&mut self, driver: &str, id: String) {
        self.rig.engine.send(Command::CloseDevice);
        self.rig.engine.send(Command::ListDevices);
        self.open_device(driver, id);
    }

    pub(crate) fn open_device(&mut self, driver: &str, id: String) {
        if driver == "kiwi" {
            sdr_dev_remote::kiwi::set_password(&id, self.ai_keys.get(&kiwi_secret(&id)).map_or("", String::as_str));
        }
        self.rig.last_open = Some((driver.to_string(), id.clone()));
        self.rig.vfos_requested = false;
        self.rig.channels.clear();
        self.rig.selected = None;
        self.rig.spectrum.clear();
        self.rig.waterfall.clear();
        self.rig.engine.send(Command::OpenDevice {
            driver: driver.into(),
            id,
        });
    }

    pub(crate) fn open_demo(&mut self) {
        let d = sdr_dev_demo::info();
        self.open_device(&d.driver, d.id);
    }

    pub(crate) fn selected_channel(&self) -> Option<&ChannelView> {
        self.rig
            .selected
            .and_then(|id| self.rig.channels.iter().find(|c| c.id == id))
    }

    pub(crate) fn send_settings(&mut self, id: u32, s: RadioSettings) {
        let mut squelch_moved = false;
        if let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == id) {
            squelch_moved = c.settings.squelch_db != s.squelch_db;
            c.settings = s.clone();
        }
        self.rig.engine.send(Command::SetChannelSettings {
            id,
            settings: serde_json::to_value(s).unwrap(),
        });
        // The digital voice decoder on this receiver searches for frames only above its squelch.
        if squelch_moved && self.rig.dec.vfo == Some(id) {
            self.resend_speech();
        }
    }

    pub(crate) fn set_offset(&mut self, id: u32, offset_hz: f64) {
        let lim = self.rig.rate / 2.0 - 1.0;
        let offset_hz = offset_hz.clamp(-lim, lim);
        if let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == id) {
            c.offset_hz = offset_hz;
            c.sent_offsets.push(offset_hz);
            // A refused offset is never echoed: keep the list short.
            if c.sent_offsets.len() > 64 {
                c.sent_offsets.remove(0);
            }
        }
        self.rig
            .engine
            .send(Command::SetChannelOffset { id, offset_hz });
    }

    /// Whether the radio can reach `hz`; if not, tells the user its range (and nothing is tuned).
    pub(crate) fn reachable(&mut self, hz: f64) -> bool {
        let r = &self.rig.frequency_ranges;
        if self.prefs.no_limits || r.is_empty() || r.iter().any(|&(lo, hi)| (lo..=hi).contains(&hz)) {
            return true;
        }
        let range = sdr_core::describe_ranges(r);
        self.toast(format!("{} is not possible on this radio: it receives {range}", fmt_hz(hz)), true);
        false
    }

    /// Tune the selected VFO to an absolute frequency.
    pub(crate) fn tune_to(&mut self, hz: f64) {
        let Some(id) = self.rig.selected else { return };
        if !self.reachable(hz) {
            return;
        }
        let off = hz - self.rig.center_hz;
        let hardware = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        // Out of view or in its outer tenth: bring it to the middle (a step inside the view stays put).
        let recentre = (off - self.rig.view.center).abs() > 0.4 * self.rig.view.span;
        // So near the span's edge that the view cannot put it in the middle: on hardware, move the radio.
        let at_edge = off.abs() > 7.0 / 16.0 * self.rig.rate;
        // A narrow radio hears only its passband: anywhere else its dial moves (band and mode too).
        let beyond = self.narrow().is_some_and(|n| !(n.passband_hz.0..=n.passband_hz.1).contains(&off));
        if off.abs() < self.rig.rate / 2.0 && !(hardware && recentre && at_edge) && !beyond {
            self.set_offset(id, off);
            if recentre {
                self.centre_view_on(off);
            }
        } else if hardware {
            // Hardware: move the whole receiver and put the VFO in the middle.
            self.rig.engine.send(Command::SetFrequency { hz });
            self.set_offset(id, 0.0);
            self.rig.view.center = 0.0;
        } else {
            self.error(format!(
                "{} is outside this recording ({} – {})",
                fmt_hz(hz),
                fmt_hz(self.rig.center_hz - self.rig.rate / 2.0),
                fmt_hz(self.rig.center_hz + self.rig.rate / 2.0)
            ));
        }
    }

    /// [`tune_to`](Self::tune_to) for a tool or a pick (a channel, a found signal, a satellite): the
    /// receiver also goes to the middle of the view.
    pub(crate) fn tune_centred(&mut self, hz: f64) {
        self.tune_to(hz);
        if let Some(off) = self.selected_channel().map(|c| c.offset_hz) {
            self.centre_view_on(off);
        }
    }

    /// The big frequency dial: centre the dialed frequency and keep the current zoom (span). Pans the
    /// view when the frequency already fits the window (no retune); only moves the radio when it is
    /// too near the band edge to centre at this zoom. Never zooms, unlike [`tune_to`](Self::tune_to).
    pub(crate) fn tune_dialed(&mut self, hz: f64) {
        let Some(id) = self.rig.selected else { return };
        if !self.reachable(hz) {
            return;
        }
        let off = hz - self.rig.center_hz;
        let hardware = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        // So near the span edge the view cannot hold it: on hardware the radio moves instead.
        let at_edge = off.abs() > 7.0 / 16.0 * self.rig.rate;
        // A narrow radio (ATS-Mini) hears only its passband: dialed outside it, its dial must move.
        let beyond = self.narrow().is_some_and(|n| !(n.passband_hz.0..=n.passband_hz.1).contains(&off));
        if off.abs() < self.rig.rate / 2.0 && !(hardware && at_edge) && !beyond {
            // In the window: set the VFO offset — the readout updates at once, so typing the next
            // digit sees the right frequency — and recentre the view on it as far as the span allows.
            // The span is never changed: the whole point is to not zoom.
            self.set_offset(id, off);
            let lim = ((self.rig.rate - self.rig.view.span) / 2.0).max(0.0);
            self.rig.view.center = off.clamp(-lim, lim);
        } else if hardware {
            // Too near the band edge (or a narrow radio beyond its passband): move the radio, VFO centred.
            self.rig.engine.send(Command::SetFrequency { hz });
            self.set_offset(id, 0.0);
            self.rig.view.center = 0.0;
        } else {
            self.tune_to(hz); // outside the recording: tune_to reports the range
        }
    }

    /// Tune to a voice frequency and switch to AM, for the airport tower/ATIS/ground frequencies on
    /// the map (airband is AM voice). Does nothing until a radio channel is open, like any tune.
    pub(crate) fn tune_am(&mut self, hz: f64) {
        self.tune_centred(hz);
        if let Some(c) = self.selected_channel() {
            let (id, mut s) = (c.id, c.settings.clone());
            s.mode = Mode::Am;
            s.bandwidth_hz = Mode::Am.default_bandwidth();
            self.send_settings(id, s);
        }
    }

    /// Like [`tune_to`](Self::tune_to), but keeps the channel (`bw` wide) at least 150 kHz from the
    /// radio's centre and band edge: a zero-IF radio (Mini SDR, HackRF) has a DC spike there that
    /// hides weak device bursts. A radio too slow for that tunes the channel centred. When it has to retune, the receiver goes a quarter of the span beside the centre and
    /// the view zooms to (at most) half the span around it, so the receiver stays in the middle.
    pub(crate) fn tune_beside_centre(&mut self, hz: f64, bw: f64) {
        let Some(id) = self.rig.selected else { return };
        let off = hz - self.rig.center_hz;
        let (half, edge) = (self.rig.rate / 2.0, SPIKE_CLEAR_HZ + bw / 2.0);
        if self.rig.device.as_ref().is_none_or(|d| d.driver == "file") || (off.abs() >= edge && off.abs() + edge <= half) {
            self.tune_to(hz);
            return self.centre_view_on(off);
        }
        let side = (self.rig.rate / 4.0).max(edge);
        // Too slow a radio for the channel beside the spike: centred is better than cut at the edge.
        if side + bw / 2.0 > half {
            return self.tune_to(hz);
        }
        if !self.reachable(hz - side) {
            return;
        }
        self.rig.engine.send(Command::SetFrequency { hz: hz - side });
        self.set_offset(id, side);
        self.centre_view_on(side);
    }

    /// Puts offset `off` in the middle of the view, zooming in as far as that needs.
    pub(crate) fn centre_view_on(&mut self, off: f64) {
        if off.abs() < self.rig.rate / 2.0 {
            self.rig.view.span = self.rig.view.span.min((self.rig.rate - 2.0 * off.abs()).max(self.rig.rate / 8.0));
            self.rig.view.center = off;
            self.clamp_view();
        }
    }

    pub(crate) fn add_vfo(&mut self, offset_hz: f64) {
        let mode = self
            .selected_channel()
            .map(|c| c.settings.mode)
            .unwrap_or(Mode::Nfm);
        let settings = RadioSettings {
            mode,
            bandwidth_hz: mode.default_bandwidth(),
            ..Default::default()
        };
        self.rig.engine.send(Command::AddChannel {
            plugin: "radio".into(),
            offset_hz,
            settings: serde_json::to_value(settings).unwrap(),
        });
    }

    pub(crate) fn set_running(&mut self, on: bool) {
        if on {
            self.start_audio();
        }
        self.rig.engine.send(Command::SetRunning(on));
    }

    fn start_audio(&mut self) {
        if self.rig.audio.is_some() || !self.audio_enabled {
            return;
        }
        match sdr_audio::start(
            sdr_ch_radio::AUDIO_RATE as u32,
            0.5,
            self.audio_output.as_deref(),
        ) {
            Ok((out, producer)) => {
                self.rig.audio = Some(out);
                self.rig.engine.set_audio(producer);
            }
            Err(e) => self.error(format!("No sound output: {e}")),
        }
    }

    /// Switch every tab's sound to another output (`None` = system default).
    pub(crate) fn set_audio_output(&mut self, output: Option<String>) {
        self.audio_output = output;
        for i in 0..self.rigs.len() {
            let Some(mut r) = self.rigs[i].take() else {
                continue;
            };
            std::mem::swap(&mut self.rig, &mut r);
            let playing = self.rig.audio.take().is_some();
            if playing {
                self.start_audio();
            }
            std::mem::swap(&mut self.rig, &mut r);
            self.rigs[i] = Some(r);
        }
        if self.rig.audio.take().is_some() {
            self.start_audio();
        }
    }

    /// Plays receiver `id` through the sound output `output` on its own (None: through the tab's
    /// output, mixed with the other receivers).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn set_receiver_output(&mut self, id: u32, output: Option<String>) {
        self.rig.outputs.remove(&id);
        let started = output.map(|name| sdr_audio::start(sdr_ch_radio::AUDIO_RATE as u32, 0.5, Some(&name)).map(|(out, p)| (name, out, p)));
        match started {
            Some(Ok((name, out, p))) => {
                self.rig.outputs.insert(id, (name, out));
                self.rig.engine.set_channel_output(id, Some(p));
            }
            None => self.rig.engine.set_channel_output(id, None),
            Some(Err(e)) => {
                self.rig.engine.set_channel_output(id, None);
                self.error(format!("No sound output: {e}"));
            }
        }
    }

    fn apply(&mut self, mut ev: Event) {
        // A device's stable ID is taken out first: it is for Home Assistant and the device row's
        // key only, never shown, logged or handed on.
        let stable = match &mut ev {
            Event::Plugin(p) => p.payload.as_object_mut().and_then(|o| o.remove("stable_id")).and_then(|s| s.as_str().map(str::to_string)),
            _ => None,
        };
        #[cfg(not(target_arch = "wasm32"))]
        let ev = self.mqtt_event(ev, stable.as_deref());
        #[cfg(not(target_arch = "wasm32"))]
        let ev = self.name_call(ev);
        #[cfg(not(target_arch = "wasm32"))]
        self.rigctl_event(&ev);
        #[cfg(not(target_arch = "wasm32"))]
        if let Event::Plugin(p) = &ev {
            self.adsb_feed.send(&p.kind, &p.payload);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.mcp_event(&ev);
        if let Event::Plugin(p) = &ev {
            // The latest of each kind, but a picture's first only (its pixels are large).
            let big = p.payload.get("pixels_b64").is_some() || p.payload.get("data_b64").is_some();
            match self.rig.dec.kinds.get_mut(&p.kind) {
                Some(n) => {
                    n.0 += 1;
                    if !big {
                        n.1 = p.payload.clone();
                    }
                }
                None => _ = self.rig.dec.kinds.insert(p.kind.clone(), (1, p.payload.clone())),
            }
            if crate::ui::decode_rate::counts_as_decode(&p.kind) {
                let now = self.now;
                if let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == p.source) {
                    c.decode_rate.record(now);
                }
            }
            self.presence_observe(&p.kind, &p.payload);
            self.per.observe(&p.payload);
            self.vehicles_observe(&p.payload);
            if p.kind == "ism" {
                self.remotes_observe(&p.payload);
            }
            self.position_observe(p.source, &p.kind, &p.payload);
            if p.kind == "digital" {
                self.trunk_event(p.source, &p.payload);
            }
            #[cfg(not(target_arch = "wasm32"))]
            self.spot_event(&p.kind, &p.payload);
            #[cfg(not(target_arch = "wasm32"))]
            self.igate_event(&p.kind, &p.payload);
            #[cfg(not(target_arch = "wasm32"))]
            self.sondehub_event(&p.kind, &p.payload);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Event::ChannelRemoved { id } = ev
            && self.rig.outputs.remove(&id).is_some()
        {
            self.rig.engine.set_channel_output(id, None);
        }
        match ev {
            Event::InputLevel { peak_dbfs, clipped } => {
                self.rig.input = Some((peak_dbfs, clipped));
                if self.rig.dec.running.is_some() {
                    self.rig.dec.note_clip(clipped);
                }
                self.auto_gain_step(peak_dbfs, clipped);
            }
            Event::Devices(list) => self.devices = list,
            Event::DeviceOpened(info) => {
                self.toast(format!("Opened {}", info.label), false);
                // This dongle's own correction wins over the one saved for its kind of radio.
                let cal = self
                    .prefs
                    .calibrations
                    .get(&format!("{}:{}", info.driver, info.id))
                    .map(|c| c.ppm);
                if let Some(ppm) = cal
                    && !self.prefs.radios.contains_key(&info.driver)
                {
                    self.rig.engine.send(Command::SetDeviceSettings(
                        serde_json::json!({ "ppm": ppm }),
                    ));
                }
                // Hardware comes back the way it was left (recordings carry their own frequency/rate).
                if let Some(saved) = self
                    .prefs
                    .radios
                    .get(&info.driver)
                    .filter(|_| !is_stream(&info.driver))
                {
                    self.rig.auto_gain = saved.auto_gain;
                    let mut device = saved.device.clone();
                    if let Some(ppm) = cal {
                        device["ppm"] = ppm.into();
                    }
                    self.rig.engine.send(Command::SetDeviceSettings(device));
                    self.rig
                        .engine
                        .send(Command::SetSampleRate { hz: saved.rate });
                    self.rig.engine.send(Command::SetFrequency {
                        hz: saved.center_hz,
                    });
                }
                self.rig.device = Some(info);
                if self.prefs.no_limits {
                    self.rig.engine.send(Command::SetDeviceSettings(serde_json::json!({ "no_limits": true })));
                }
                // Users expect a source to start playing as soon as it is chosen.
                self.set_running(true);
            }
            Event::DeviceCaps {
                sample_rates,
                settings,
                frequency_ranges,
            } => {
                self.rig.sample_rates = sample_rates;
                self.rig.frequency_ranges = frequency_ranges;
                self.rig.dev_settings = settings;
                // A radio seen for the first time: its frequency error is unknown, so offer to measure it once.
                if self.rig.dev_settings["ppm"].is_i64()
                    && self.rig.device.as_ref().is_some_and(|d| !is_stream(&d.driver))
                    && let Some(key) = crate::ui::calibrate::dongle_key(self)
                    && !self.prefs.calibrations.contains_key(&key)
                    && self.prefs.calibrate_offered.insert(key)
                {
                    self.rig.calibrate.open = true;
                }
            }
            Event::DeviceClosed => {
                self.rig.input = None;
                if self.rig.dec.running.is_some() {
                    self.stop_decoder(); // its channels went with the source
                }
                self.rig.device = None;
                self.rig.sample_rates.clear();
                self.rig.frequency_ranges.clear();
                self.rig.dev_settings = serde_json::Value::Null;
                self.rig.channels.clear();
                self.rig.selected = None;
                self.rig.vfos_requested = false;
                self.rig.adsb = None;
                self.rig.aircraft.clear();
            }
            Event::Running(on) => {
                self.rig.running = on;
                if !on {
                    self.rig.input = None;
                }
            }
            Event::FrequencyChanged { hz } => self.rig.center_hz = hz,
            Event::SampleRateChanged { hz } => {
                self.rig.rate = hz;
                self.rig.view = View {
                    center: 0.0,
                    span: hz,
                };
                // The ATS-Mini's IQ holds only its 3 kHz of audio: show that, not the whole rate.
                if self.rig.device.as_ref().is_some_and(|d| d.driver == sdr_dev_atsmini::DRIVER) {
                    self.rig.view.span = 12e3;
                }
                let saved = self
                    .rig
                    .device
                    .as_ref()
                    .and_then(|d| self.prefs.radios.get(&d.driver))
                    .filter(|r| !r.vfos.is_empty() && !self.is_demo());
                // A recording opened from a marked box: its receiver goes on the marked signal.
                if let Some((offset_hz, settings)) = self.rig.mark.first_vfo.take() {
                    self.rig.vfos_requested = true;
                    self.rig.engine.send(Command::AddChannel {
                        plugin: "radio".into(),
                        offset_hz,
                        settings: serde_json::to_value(settings).unwrap(),
                    });
                }
                if !self.rig.vfos_requested
                    && let Some(saved) = saved
                {
                    self.rig.vfos_requested = true;
                    for (offset_hz, settings) in saved.vfos.clone() {
                        self.rig.engine.send(Command::AddChannel {
                            plugin: "radio".into(),
                            offset_hz: offset_hz.clamp(-hz / 2.0, hz / 2.0),
                            settings: serde_json::to_value(settings).unwrap(),
                        });
                    }
                } else if !self.rig.vfos_requested {
                    self.rig.vfos_requested = true;
                    // First VFO: broadcast FM when the band looks like it (or the demo), else narrow FM.
                    let demo = self.is_demo();
                    let mode = if demo || (87.5e6..108e6).contains(&self.rig.center_hz) {
                        Mode::Wfm
                    } else {
                        Mode::Nfm
                    };
                    let offset = if demo { 200e3 } else { 0.0 };
                    let settings = RadioSettings {
                        mode,
                        bandwidth_hz: mode.default_bandwidth(),
                        ..Default::default()
                    };
                    self.rig.step_hz = mode_info(mode).3;
                    self.rig.engine.send(Command::AddChannel {
                        plugin: "radio".into(),
                        offset_hz: offset,
                        settings: serde_json::to_value(settings).unwrap(),
                    });
                }
            }
            Event::ChannelAdded { id, plugin, .. } if plugin == "adsb" => {
                if std::mem::take(&mut self.rig.adsb_pending) {
                    self.rig.adsb = Some(id);
                } else {
                    // Stopped before its channel appeared.
                    self.rig.engine.send(Command::RemoveChannel { id });
                }
            }
            Event::ChannelAdded { id, plugin, .. } if plugin == "analyser" => {
                self.on_analyser_added(id)
            }
            Event::ChannelAdded { id, plugin, .. } if plugin == "satdoppler" => self.satfix_added(id),
            Event::ChannelAdded { id, plugin, .. }
                if plugin == "flow" || crate::ui::decoders::def(&plugin).is_some() =>
            {
                self.on_decoder_added(id, &plugin)
            }
            Event::ChannelAdded { plugin, .. } if plugin != "radio" => {}
            Event::ChannelAdded {
                id,
                offset_hz,
                settings,
                ..
            } => {
                if let Ok(settings) = serde_json::from_value(settings) {
                    let color = theme::VFO_COLORS[(id as usize - 1) % theme::VFO_COLORS.len()];
                    self.rig.channels.push(ChannelView {
                        id,
                        offset_hz,
                        settings,
                        level_db: -120.0,
                        floor_db: None,
                        squelch_open: true,
                        digital: false,
                        color,
                        decoded: String::new(),
                        wpm: 0.0,
                        decode_rate: Default::default(),
                        heard: Default::default(),
                        sent_offsets: Vec::new(),
                    });
                    self.rig.selected = Some(id);
                    if let Some(p) = self.rig.preset_pending.take() {
                        self.apply_preset(&p);
                    }
                    if let Some(j) = self.rig.journey_pending.take() {
                        self.finish_journey(j);
                    }
                }
            }
            Event::ChannelOffset { id, offset_hz } => {
                if self.rig.channels.iter_mut().find(|c| c.id == id).is_none_or(|c| c.offset_reported(offset_hz)) {
                    self.on_vfo_moved(id, offset_hz);
                }
            }
            Event::ChannelRemoved { id } if self.rig.adsb == Some(id) => self.rig.adsb = None,
            Event::ChannelRemoved { id } if self.position.sat.channel() == Some(id) => self.satfix_removed(),
            Event::ChannelRemoved { id } => {
                // The session removed it already (crashed, or the source changed): stopping must not
                // remove it again. A source change removes newest first, so the decoder's own
                // channels are gone before its VFO is.
                let dec = &mut self.rig.dec;
                dec.trunk.voice_removed(id);
                dec.extra.retain(|&e| e != id);
                let own = dec.channel == Some(id);
                if own {
                    dec.channel = None;
                }
                if own || dec.vfo == Some(id) {
                    self.stop_decoder();
                }
                self.rig.channels.retain(|c| c.id != id);
                if self.rig.selected == Some(id) {
                    self.rig.selected = self.rig.channels.first().map(|c| c.id);
                }
            }
            Event::ChannelSettings { id, settings } => {
                if let (Some(c), Ok(s)) = (
                    self.rig.channels.iter_mut().find(|c| c.id == id),
                    serde_json::from_value(settings),
                ) {
                    c.settings = s;
                }
            }
            Event::Spectrum {
                center_hz,
                sample_rate,
                db,
            } => {
                // A frozen picture would sit at the wrong frequencies once the radio retunes.
                if self.rig.paused
                    && (center_hz != self.rig.center_hz || sample_rate != self.rig.rate)
                {
                    self.rig.paused = false;
                }
                self.rig.center_hz = center_hz;
                self.rig.rate = sample_rate;
                self.calibrate_feed(center_hz, sample_rate, &db);
                self.astro_feed(center_hz, sample_rate, &db);
                self.sweep_feed(center_hz, sample_rate, &db);
                self.fox_feed(center_hz, sample_rate, &db);
                #[cfg(not(target_arch = "wasm32"))]
                self.emissions_feed(center_hz, sample_rate, &db);
                if self.rig.paused {
                    return;
                }
                self.rig.rate = sample_rate;
                if self.rig.auto_range {
                    self.update_auto_range(&db);
                }
                let (sp, side, rig) = (self.prefs.spec, self.ctx.input(|i| i.max_texture_side), &mut self.rig);
                rig.waterfall.palette = sp.palette;
                if let Some(row) = rig.wf_rows.feed(&db, sp.wf_mode, self.now, sp.wf_row_s as f64) {
                    rig.waterfall.push_row(row, rig.db_range, side);
                    rig.waterfall.stamp(center_hz, sample_rate);
                    self.spectro3d.feed((center_hz, sample_rate), row);
                }
                if sp.style == crate::ui::spectrum_opts::TraceStyle::Histogram {
                    let range = rig.plot_range.unwrap_or(rig.db_range);
                    rig.phosphor.feed(&db, |v| crate::ui::spectrum_opts::y_frac(v, range, sp.linear), side.min(2048));
                }
                rig.traces.feed((center_hz, sample_rate), &db, self.prefs.averaging, sp.peak_fall_db_s / sp.fft.fps.max(1.0));
                if let Some(m) = &mut rig.mask {
                    m.feed((center_hz, sample_rate), &db);
                }
                self.qrss.feed((center_hz, sample_rate), &db, self.now, rig.db_range, sp.palette);
                self.rig.spectrum = db;
                self.af_follow_frame();
            }
            Event::Plugin(p) if p.kind == "level" => {
                if let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == p.source) {
                    let db = p.payload["db"].as_f64().unwrap_or(-120.0) as f32;
                    // Fast attack, slow release, like an analog meter.
                    c.level_db = if db > c.level_db {
                        db
                    } else {
                        c.level_db + 0.3 * (db - c.level_db)
                    };
                    c.floor_db = Some(match c.floor_db {
                        Some(f) if db >= f => f + 0.02,
                        _ => db,
                    });
                    c.squelch_open = p.payload["open"].as_bool().unwrap_or(true);
                    c.digital = p.payload["digital"].as_bool().unwrap_or(false);
                    c.heard.on_level(&p.payload);
                }
            }
            Event::Plugin(p) if p.kind == "rds" => {
                if let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == p.source) {
                    let mut rds = p.payload;
                    crate::ui::sound::rds_drawable(&mut rds);
                    c.heard.rds = Some(rds);
                }
            }
            Event::Plugin(p) if p.kind == "mpx" => {
                if let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == p.source) {
                    c.heard.on_mpx(&p.payload);
                }
            }
            Event::Plugin(p) if p.kind == "audio" => {
                if let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == p.source) {
                    c.heard.on_audio(p.payload);
                }
            }
            Event::Plugin(p) if p.kind == "aircraft" => self.on_aircraft(&p.payload),
            Event::Plugin(p) if p.kind == "fisb_graphic" => self.fisb_map.add(&p.payload, self.now),
            Event::Plugin(p) if p.kind.starts_with("flow_") => self.flow.on_event(&p.kind, p.payload),
            Event::Plugin(p) if p.kind == "decoder_probe" => {
                if self.rig.dec.channel == Some(p.source) && self.rig.dec.probes {
                    let name = p.payload["block"].as_str().unwrap_or_default().to_string();
                    self.rig.dec.inside.insert(name, p.payload);
                }
            }
            Event::Plugin(p) if p.kind == "analysis" => self.on_analysis(p.source, p.payload),
            Event::Plugin(p) if p.kind == "analysis_iq" => self.on_analysis_iq(p.source, p.payload),
            Event::Plugin(p) if p.kind == "analysis_timeout" => self.on_analysis_timeout(p.source),
            Event::Plugin(p) if p.kind == "analysis_started" => self.on_analysis_started(p.source),
            Event::Plugin(p)
                if matches!(
                    p.kind.as_str(),
                    "js8"
                        | "js8_status"
                        | "js8_clock"
                        | "js8_level"
                        | "ism"
                        | "ism_raw"
                        | "aprs"
                        | "mesh"
                        | "lora"
                        | "lora_heard"
                        | "pager"
                        | "dtmf"
                        | "selcall"
                        | "mdc1200"
                        | "fleetsync"
                        | "eot"
                        | "twotone"
                        | "digital"
                        | "digital_symbols"
                        | "acars"
                        | "hfdl"
                        | "uat"
                        | "fisb"
                        | "rtty"
                        | "psk"
                        | "skimmer"
                        | "ncdxf"
                        | "timesig"
                        | "cubesat"
                        | "navtex"
                        | "dsc"
                        | "ais"
                        | "sonde"
                        | "sonde_status"
                        | "same"
                        | "sarsat"
                        | "iridium"
                        | "vor"
                        | "gnss"
                        | "stdc"
                        | "ft8"
                        | "wspr"
                        | "video"
                        | "atv_status"
                        | "dvbt_channel"
                        | "dvbt_status"
                        | "dvbt_services"
                        | "datv_status"
                        | "datv_services"
                        | "datv_gse"
                        | "wxsat_line"
                        | "wxsat_file"
                        | "wxsat_soft"
                        | "wxsat_status"
                        | "cell"
                        | "calibration"
                        | "gsm"
                        | "gsm_block"
                        | "picture"
                        | "sstv_line"
                        | "fax_line"
                        | "zwave"
                        | "wmbus"
                        | "ble_adv"
                        | "zigbee"
                        | "nrf24"
                        | "ant"
                        | "badger_orion"
                        | "homeauto"
                        | "wisun"
                        | "zigbee_subghz"
                        | "zwave_lr"
                        | "sigfox"
                        | "wifi_beacon"
                        | "falcon9"
                        | "dect_base"
                        | "dect_occupancy"
                        | "dab_ensemble"
                        | "dab_dls"
                        | "dab_epg"
                        | "dab_slide"
                        | "dab_status"
                        | "drm_station"
                        | "freedv"
                        | "drm_status"
                        | "tetra_cell"
                        | "tetra_call"
                        | "tetra_sds"
                        | "tetra_lip"
                ) =>
            {
                self.on_decoded(&p.kind, p.payload, stable)
            }
            Event::Plugin(p) if p.kind == "remote_id" => self.drones_event(&p.payload),
            Event::Plugin(p) if p.kind == "adsb" => {
                self.rig.adsb_messages = p.payload["messages"].as_u64().unwrap_or(0)
            }
            Event::Plugin(p) if p.kind == "text" => {
                if let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == p.source) {
                    c.decoded.push_str(p.payload["text"].as_str().unwrap_or(""));
                    c.wpm = p.payload["wpm"].as_f64().unwrap_or(0.0) as f32;
                    // Keep the last ~20k characters.
                    if c.decoded.len() > 24_000 {
                        let cut = c.decoded.ceil_char_boundary(c.decoded.len() - 20_000);
                        c.decoded.drain(..cut);
                    }
                }
            }
            Event::Plugin(_) => {}
            Event::Error(e) => {
                if !self.node_pairing(&e) {
                    self.error(e)
                }
            }
        }
    }

    pub(crate) fn is_demo(&self) -> bool {
        self.rig
            .device
            .as_ref()
            .is_some_and(|d| d.driver == sdr_dev_demo::DRIVER)
    }

    /// Noise floor at the 20th percentile, top just above the strongest signal.
    pub(crate) fn update_auto_range(&mut self, db: &[f32]) {
        if db.is_empty() {
            return;
        }
        let floor = sdr_session::activity::noise_floor(db);
        let peak = db.iter().copied().fold(f32::MIN, f32::max);
        let lo = floor - 12.0 + self.prefs.noise_shift_db;
        let want = (lo, ((peak + 8.0).max(floor + 40.0) - self.prefs.colour_gain_db).max(lo + 10.0));
        let k = if self.rig.waterfall.is_empty() {
            1.0
        } else {
            0.05
        };
        self.rig.db_range.0 += k * (want.0 - self.rig.db_range.0);
        self.rig.db_range.1 += k * (want.1 - self.rig.db_range.1);
    }

    fn handle_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for f in dropped {
            #[cfg(not(target_arch = "wasm32"))]
            self.open_file(f.path().display().to_string());
            #[cfg(target_arch = "wasm32")]
            {
                let loaded = self.loaded.clone();
                let ctx = ctx.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    let name = f
                        .path()
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "dropped".into());
                    if let Ok(bytes) = f.bytes_async().await {
                        loaded.lock().unwrap().push((name, bytes));
                        ctx.request_repaint();
                    }
                });
            }
        }
        let loaded = std::mem::take(&mut *self.loaded.lock().unwrap());
        for (name, bytes) in loaded {
            self.files.add_bytes(&name, bytes);
            self.open_file(name);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let usb = self.usb.lock().unwrap().take();
            match usb {
                Some(Ok(d)) => {
                    self.rig.engine.send(Command::ListDevices);
                    self.open_device(&d.driver, d.id);
                }
                Some(Err(e)) => self.toast(e, true),
                None => {}
            }
        }
    }

    /// Browser: the WebUSB chooser for the radios with a driver (on the page: it needs the click),
    /// then the driver's start-up over WebUSB, in the radio worker if the engine runs in one.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn connect_usb(&mut self, ctx: &egui::Context) {
        let (usb, ctx) = (self.usb.clone(), ctx.clone());
        let worker = self.rig.engine.usb_opener();
        wasm_bindgen_futures::spawn_local(async move {
            let done = move |r| {
                *usb.lock().unwrap() = Some(r);
                ctx.request_repaint();
            };
            let ids: Vec<(u16, u16)> = [sdr_dev_rtlsdr::IDS, sdr_dev_hackrf::IDS, sdr_dev_airspy::IDS, sdr_dev_airspyhf::IDS, sdr_dev_msi2500::IDS].concat();
            let d = match sdr_usb::request(&ids).await {
                Ok(Some(d)) => d,
                Ok(None) => return,
                Err(e) => return done(Err(e)),
            };
            let r = match worker {
                Some(open) => return open(&d, Box::new(done)),
                None => crate::engine::connect_usb(d).await,
            };
            done(r);
        });
    }

    /// A recording's position: a slider, jumps, and its SigMF annotations to jump to.
    fn playback_section(&mut self, ui: &mut egui::Ui, len: f64) {
        theme::section_help(ui, "Playback", "Where in the recording it is playing. At the end it starts again from the beginning, or from the loop's start.");
        let clock = |t: f64| format!("{}:{:04.1}", (t / 60.0) as u64, t % 60.0);
        let mut pos = self.rig.dev_settings["position_s"].as_f64().unwrap_or(0.0);
        let mut seek = None;
        ui.spacing_mut().slider_width = ui.available_width() - 90.0;
        if ui.add(egui::Slider::new(&mut pos, 0.0..=len.max(0.001)).custom_formatter(|v, _| clock(v))).on_hover_text(format!("Length {}", clock(len))).changed() {
            seek = Some(pos);
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Start").clicked() {
                seek = Some(0.0);
            }
            for d in [-10.0, -1.0, 1.0, 10.0] {
                if ui.button(format!("{d:+} s")).clicked() {
                    seek = Some((pos + d).clamp(0.0, len));
                }
            }
            ui.label(RichText::new(format!("of {}", clock(len))).color(theme::TEXT_DIM));
        });
        // A–B loop: mark a start and an end while it plays; it then repeats that stretch.
        let looped = self.rig.dev_settings["loop_s"].as_array().and_then(|a| Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?)));
        let mut set_loop = None;
        ui.horizontal_wrapped(|ui| {
            let a_id = egui::Id::unique("loop start");
            let a = ui.data(|d| d.get_temp::<f64>(a_id));
            if ui.button("Loop from here").on_hover_text("Mark where the loop starts; then press To here where it should end").clicked() {
                ui.data_mut(|d| d.insert_temp(a_id, pos));
            }
            if let Some(a) = a.filter(|a| *a < pos)
                && ui.button(format!("To here (from {})", clock(a))).on_hover_text("Play from the mark to here over and over").clicked()
            {
                set_loop = Some(serde_json::json!([a, pos]));
                ui.data_mut(|d| d.remove::<f64>(a_id));
            }
            if let Some((a, b)) = looped {
                ui.label(RichText::new(format!("Looping {}–{}", clock(a), clock(b))).color(theme::ACCENT));
                if ui.button("No loop").on_hover_text("Play the whole recording again").clicked() {
                    set_loop = Some(serde_json::Value::Null);
                }
            }
        });
        if let Some(l) = set_loop {
            self.rig.dev_settings["loop_s"] = l.clone();
            self.rig.engine.send(Command::SetDeviceSettings(serde_json::json!({ "loop_s": l })));
        }
        let notes = self.rig.dev_settings["annotations"].as_array().cloned().unwrap_or_default();
        if !notes.is_empty() {
            theme::section_help(ui, "Annotations", "Marked stretches of the recording, from its SigMF metadata. Click one to play from there.");
            for a in notes.iter().take(200) {
                let t = a["start_s"].as_f64().unwrap_or(0.0);
                let band = match (a["lo_hz"].as_f64(), a["hi_hz"].as_f64()) {
                    (Some(lo), Some(hi)) => format!(" · {:.4}–{:.4} MHz", lo / 1e6, hi / 1e6),
                    _ => String::new(),
                };
                if ui.selectable_label(false, format!("{}  {}{band}", clock(t), a["label"].as_str().filter(|l| !l.is_empty()).unwrap_or("(no label)"))).clicked() {
                    seek = Some(t);
                }
            }
        }
        if let Some(t) = seek {
            self.rig.dev_settings["position_s"] = t.into();
            self.rig.engine.send(Command::SetDeviceSettings(serde_json::json!({ "seek_s": t })));
        }
    }

    pub(crate) fn pick_file(&mut self, ctx: &egui::Context) {
        let filters = ["wav", "sigmf-meta", "sigmf-data", "sdriq", "cu8", "cs8", "cs16", "cs32", "cf32", "fc32", "cf64", "raw", "ru8", "ri8", "ri16", "rf32", "f32"];
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = ctx;
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Open an IQ recording")
                .add_filter("IQ recordings", &filters)
                .pick_file()
            {
                self.open_file(path.display().to_string());
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let dialog = rfd::AsyncFileDialog::new()
                .set_title("Open an IQ recording")
                .add_filter("IQ recordings", &filters);
            let loaded = self.loaded.clone();
            let ctx = ctx.clone();
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(f) = dialog.pick_file().await {
                    let bytes = f.read().await;
                    loaded.lock().unwrap().push((f.file_name(), bytes));
                    ctx.request_repaint();
                }
            });
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        // A focused widget (text field, slider, button) owns the keys, and so does Settings › Window
        // while it waits for a new key.
        if ctx.egui_wants_keyboard_input() || ctx.memory(|m| m.focused().is_some()) || self.win.capture.is_some() {
            return;
        }
        // The Workbench's Analyse page uses the arrows, F and Enter itself.
        if self.tabs.active == Some("workbench") && self.workbench.page == crate::ui::workbench::Page::Analyse {
            return;
        }
        let key = |a| self.key_hit(ctx, a);
        let (space, left, right, up, down, help, mute, esc, chans, pause) =
            (key("run"), key("tune_down"), key("tune_up"), key("zoom_in"), key("zoom_out"), key("help"), key("mute"), key("close"), key("channels"), key("pause"));
        self.window_keys(ctx);
        if self.rig.device.is_some() && space && !std::mem::take(&mut self.rig.space_panned) {
            self.set_running(!self.rig.running);
        }
        if (left || right) && !crate::ui::freq::digit_selected(ctx) {
            self.tune_steps(if right { 1.0 } else { -1.0 });
        }
        if (up || down) && !crate::ui::freq::digit_selected(ctx) {
            self.zoom(if up { 0.5 } else { 2.0 }, None);
        }
        if help {
            self.show_help = !self.show_help;
        }
        if esc {
            self.show_help = false;
            self.show_settings = false;
            self.show_about = false;
            self.channels.open = false;
        }
        if chans && self.rig.device.is_some() {
            self.channels.open = !self.channels.open;
            self.channels.focus = true;
        }
        if mute {
            self.toggle_mute();
        }
        if pause && self.rig.device.is_some() {
            self.rig.paused = !self.rig.paused;
        }
    }

    /// Moves the selected receiver `n` tuning steps from the nearest step.
    pub(crate) fn tune_steps(&mut self, n: f64) {
        if let Some(off) = self.selected_channel().map(|c| c.offset_hz) {
            let snapped = ((self.rig.center_hz + off) / self.rig.step_hz).round() * self.rig.step_hz;
            self.tune_to(snapped + n * self.rig.step_hz);
        }
    }

    /// Zoom by `factor` (<1 = in), keeping `anchor` = (offset Hz, position in view −0.5..0.5) fixed,
    /// or the selected VFO when no anchor is given.
    pub(crate) fn zoom(&mut self, factor: f64, anchor: Option<(f64, f64)>) {
        if self.rig.rate <= 0.0 {
            return;
        }
        let new_span = (self.rig.view.span * factor).clamp(self.rig.rate / 512.0, self.rig.rate);
        let (anchor_off, anchor_frac) = anchor.unwrap_or_else(|| {
            let off = self
                .selected_channel()
                .map(|c| c.offset_hz)
                .unwrap_or(self.rig.view.center);
            (
                off,
                ((off - self.rig.view.center) / self.rig.view.span).clamp(-0.5, 0.5),
            )
        });
        self.rig.view.span = new_span;
        self.rig.view.center = anchor_off - anchor_frac * new_span;
        self.clamp_view();
    }

    /// Tunes after a click or drag on the spectrum, honouring the snap and centring choices.
    pub(crate) fn click_tune(&mut self, hz: f64, shift: bool, centre: bool) {
        let step = if self.prefs.snap_clicks != shift {
            self.rig.step_hz
        } else {
            10.0
        };
        let hz = (hz / step).round() * step;
        let hardware = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        if centre && self.prefs.click_centres && hardware {
            if let Some(id) = self.rig.selected {
                self.rig.engine.send(Command::SetFrequency { hz });
                self.set_offset(id, 0.0);
                self.rig.view.center = 0.0;
            }
            return;
        }
        // The pointer is on screen, so the view stays as it is: tune_to would re-centre and zoom
        // in when the click is near the edge.
        let view = (self.rig.view.center, self.rig.view.span);
        self.tune_to(hz);
        (self.rig.view.center, self.rig.view.span) = view;
        if centre && self.prefs.click_centres {
            self.rig.view.center = hz - self.rig.center_hz;
            self.clamp_view();
        }
    }

    pub(crate) fn clamp_view(&mut self) {
        let lim = (self.rig.rate - self.rig.view.span) / 2.0;
        self.rig.view.center = self.rig.view.center.clamp(-lim, lim);
    }

    pub(crate) fn toggle_mute(&mut self) {
        // A decoder mutes its receiver; unmuting overrides that until the decoder stops.
        if self.decoder_muting_selected().is_some() && !self.rig.dec.unmuted {
            self.rig.dec.unmuted = true;
            if let Some(c) = self.selected_channel() {
                let (id, mut s) = (c.id, c.settings.clone());
                s.volume = self.rig.muted_volume.take().unwrap_or(1.0);
                self.send_settings(id, s);
            }
            return;
        }
        let Some(c) = self.selected_channel() else {
            return;
        };
        let (id, mut s) = (c.id, c.settings.clone());
        match self.rig.muted_volume.take() {
            Some(v) => s.volume = v,
            None => {
                self.rig.muted_volume = Some(s.volume.max(0.05));
                s.volume = 0.0;
            }
        }
        self.send_settings(id, s);
    }

    // ---------- Layout ----------

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            self.app_menu(ui);
            ui.add_space(4.0);
            // Start / stop: the primary action, always in the same place.
            let (label, fill) = if self.rig.running { ("■  Stop", theme::BAD.linear_multiply(0.85)) } else { ("▶  Start", theme::GOOD.linear_multiply(0.85)) };
            let start = egui::Button::new(RichText::new(label).size(15.0).strong().color(Color32::WHITE)).fill(fill).min_size(Vec2::new(96.0, 34.0));
            if self.rig.device.is_some() && ui.add(start).on_hover_text(if self.rig.running { "Stop receiving: the sound stops and the spectrum freezes. Your receivers and settings stay as they are. (Space)" } else { "Start receiving from this source and play its sound. (Space)" }).clicked() {
                self.set_running(!self.rig.running);
            }

            // Source chip.
            let src = self.rig.device.as_ref().map(|d| d.label.clone()).unwrap_or_else(|| "Choose a source".into());
            let icon = match self.rig.device.as_ref().map(|d| d.driver.as_str()) {
                Some("file") => "📁",
                Some(_) => "📡",
                None => "○",
            };
            ui.menu_button(RichText::new(format!("{icon}  {src}  ⏷")).size(13.5), |ui| {
                ui.set_min_width(220.0);
                if ui.button("📡  Radio and sources…").on_hover_text("The open sources, the radio's gain, view width and correction, and sharing it on the network.").clicked() {
                    self.go_to("radio");
                    ui.close();
                }
                ui.separator();
                if ui.button("📁  Open a recording…").on_hover_text("Play back an IQ file (.wav, .cu8, .cs16, .cf32…) in this tab instead of a live radio.").clicked() {
                    self.pick_file(ui.ctx());
                    ui.close();
                }
                if ui.button("✨  Demo band").on_hover_text("A virtual radio that tunes anywhere, with signals for every decoder. No hardware needed.").clicked() {
                    self.open_demo();
                    ui.close();
                }
                #[cfg(target_arch = "wasm32")]
                if ui.button("🔌  Connect a USB radio…").on_hover_text("Choose an RTL-SDR or HackRF plugged into this computer. Needs Chrome or Edge, and the page served over https or from localhost.").clicked() {
                    self.connect_usb(ui.ctx());
                    ui.close();
                }
                for d in self.devices.clone().into_iter().filter(|d| !matches!(d.driver.as_str(), "file" | sdr_dev_demo::DRIVER)) {
                    if ui.button(format!("📡  {}", d.label)).on_hover_text(driver_blurb(&d.driver)).clicked() {
                        self.open_device(&d.driver, d.id.clone());
                        ui.close();
                    }
                }
                if let Some(hint) = sdr_dev_soapy::install_hint() {
                    ui.label(RichText::new(hint).small().color(theme::TEXT_FAINT));
                }
                if ui.button("🔄  Rescan devices").on_hover_text("Look again for radios: use it after plugging one in.").clicked() {
                    self.rig.engine.send(Command::ListDevices);
                }
                ui.separator();
                if ui.add_enabled(self.rig.device.is_some(), egui::Button::new("Close source")).on_hover_text("Stop this source and release the device so other programs can use it.").on_disabled_hover_text("No source is open in this tab.").clicked() {
                    self.rig.engine.send(Command::CloseDevice);
                    ui.close();
                }

            })
            .response
            .on_hover_text("The source of this tab: a radio, a recording or the demo. Click to switch to another one, rescan for radios, or close it.");
            self.radio_use_status(ui);

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);

            if self.rig.device.is_none() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(6.0);
                    self.pi_log_button(ui);
                });
                return;
            }
            // Frequency of the VFO you are listening to.
            let (hz, color) = self.selected_channel().map(|c| (self.rig.center_hz + c.offset_hz, *theme::TEXT)).unwrap_or((self.rig.center_hz, *theme::TEXT_DIM));
            let freq_resp = ui.scope(|ui| frequency_display(ui, hz, color, self.rig.selected.is_some()));
            if let Some(new) = freq_resp.inner {
                self.tune_dialed(new);
            }
            let tip = "Listening frequency. Type a number (433.92, 7074k) and press Enter, or scroll over a digit / click its top or bottom half.".to_string();
            // Who is licensed on the selected receiver's channel (half its filter either side, at least 6.25 kHz).
            #[cfg(not(target_arch = "wasm32"))]
            let tip = match self.selected_channel().map(|c| c.settings.bandwidth_hz).filter(|_| freq_resp.response.hovered()) {
                Some(bw) => self.licence_lines(hz, (bw / 2.0).max(6_250.0)).into_iter().fold(tip, |t, l| t + "\n" + l.as_str()),
                None => tip,
            };
            freq_resp.response.on_hover_text(tip);
            if ui.add(egui::Label::new(RichText::new("Hz").color(theme::TEXT_DIM)).sense(Sense::click())).on_hover_text("Type a frequency (or just start typing digits)").clicked() {
                crate::ui::freq::open_entry(ui.ctx());
            }
            if let Some(id) = self.decoder_muting_selected() {
                // A decoder is receiving here: don't imply the user is listening to analog NFM.
                let title = crate::ui::decoders::title(id);
                ui.label(RichText::new("Decoding").strong().color(theme::GOOD).size(15.0)).on_hover_text(format!("{title} is receiving on this frequency.\nThe raw analog sound is muted while it runs; click the speaker (or press M) to hear it anyway."));
            } else if let Some(c) = self.selected_channel() {
                let (id, mut s, col) = (c.id, c.settings.clone(), c.color);
                let (label, desc, ..) = mode_info(s.mode);
                ui.menu_button(RichText::new(format!("{label} ⏷")).strong().color(col).size(15.0), |ui| {
                    for m in Mode::ALL {
                        let (l, d, ..) = mode_info(m);
                        if ui.selectable_label(s.mode == m, RichText::new(l).strong()).on_hover_text(d).clicked() {
                            if s.mode != m {
                                // Same as the Listen tab's mode buttons: a typical filter and step.
                                s.mode = m;
                                s.bandwidth_hz = m.default_bandwidth();
                                self.rig.step_hz = mode_info(m).3;
                                self.send_settings(id, s.clone());
                            }
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text(format!("{desc}.\nClick to pick another mode."));
            }

            if ui.button(RichText::new("📻  Presets").size(13.5)).on_hover_text("Pick a preset from a searchable list of known channels: airband, marine, PMR446, TETRA, amateur… The selected receiver tunes there with the right mode and filter. (C)").clicked() {
                // Open, or bring forward when it is open behind another job, or close when in front.
                if self.channels.open && self.tabs.active != Some("channels") {
                    self.tabs.active = Some("channels");
                } else {
                    self.channels.open = !self.channels.open;
                }
                self.channels.focus = true;
            }

            ui.add_space(12.0);
            // Meter and volume share what the buttons on the right leave (measured last frame), so
            // in a narrow window they shrink instead of being drawn over each other.
            let right_id = egui::Id::unique("top bar right width");
            let right_w = ui.ctx().data(|d| d.get_temp::<f32>(right_id)).unwrap_or(110.0);
            self.signal_meter(ui, (ui.available_width() - right_w - 16.0).clamp(60.0, 360.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let right = ui.max_rect().right();
                ui.add_space(6.0);
                if theme::named(ui.add(egui::Button::new(RichText::new("?").size(15.0).strong()).min_size(Vec2::splat(30.0))).on_hover_text("How the screen works, the modes, and every keyboard and mouse shortcut. (? or F1)"), "Help").clicked() {
                    self.show_help = !self.show_help;
                }
                self.pi_log_button(ui);
                let current = self.audio_output.clone().unwrap_or("System default".into());
                let menu = ui.menu_button(RichText::new("🎧").size(16.0), |ui| {
                    ui.label(RichText::new("Sound output").small().color(theme::TEXT_DIM));
                    if ui.selectable_label(self.audio_output.is_none(), "System default").on_hover_text("Follow the output chosen in your operating system's sound settings.").clicked() {
                        self.set_audio_output(None);
                        ui.close();
                    }
                    for name in sdr_audio::outputs() {
                        if ui.selectable_label(self.audio_output.as_deref() == Some(&name), &name).on_hover_text("Play the sound of every tab through this device.").clicked() {
                            self.set_audio_output(Some(name));
                            ui.close();
                        }
                    }
                });
                theme::named(menu.response.on_hover_text(format!("Sound output: {current}.\nClick to choose the speakers or headphones. Applies to every tab.")), "Sound output");
                ui.add_space(8.0);
                self.volume_controls(ui);
                let w = right - ui.min_rect().left();
                ui.ctx().data_mut(|d| d.insert_temp(right_id, w));
            });
        });
    }

    /// Mute and volume of the selected receiver, in the top bar's right-to-left group.
    fn volume_controls(&mut self, ui: &mut egui::Ui) {
        if self.decoder_muting_selected().is_some() && !self.rig.dec.unmuted {
            // Keep the demod silent for as long as the decoder runs, unless unmuted by hand:
            // a retune can leave a stray volume, so force it back here every frame.
            if let Some(c) = self.selected_channel().filter(|c| c.settings.volume != 0.0) {
                let (id, mut s) = (c.id, c.settings.clone());
                s.volume = 0.0;
                self.send_settings(id, s);
            }
            if ui.add(egui::Button::new(RichText::new("🔇").size(16.0)).frame(false)).on_hover_text("Muted while a decoder is receiving on this frequency. Click to hear the radio anyway (M).").clicked() {
                self.toggle_mute();
            }
        } else if let Some(c) = self.selected_channel() {
            let (id, mut s) = (c.id, c.settings.clone());
            let (speaker, mute_tip) = if s.volume == 0.0 { ("🔇", "Unmute the selected receiver, back to its previous volume. (M)") } else { ("🔊", "Mute the selected receiver. Other receivers keep playing. (M)") };
            // Right to left: the slider first, so the speaker sits on its left.
            ui.spacing_mut().slider_width = 110.0;
            if ui.add(egui::Slider::new(&mut s.volume, 0.0..=2.0).show_value(false)).on_hover_text("Volume of the selected receiver (up to 200 %). Each receiver has its own volume, so you can balance several signals. M mutes.").changed() {
                self.rig.muted_volume = None;
                self.send_settings(id, s);
            }
            if ui.add(egui::Button::new(RichText::new(speaker).size(16.0)).frame(false)).on_hover_text(mute_tip).clicked() {
                self.toggle_mute();
            }
        }
    }

    /// Horizontal signal meter in dBFS. Click to set the squelch at that level.
    fn signal_meter(&mut self, ui: &mut egui::Ui, width: f32) {
        let Some(c) = self.selected_channel() else {
            return;
        };
        let (id, level, open, mut s) = (c.id, c.level_db, c.squelch_open, c.settings.clone());
        let (lo, hi) = (-120.0f32, 0.0f32);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click_and_drag());
        let p = ui.painter_at(rect);
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + 4.0),
            egui::pos2(rect.right(), rect.top() + 14.0),
        );
        p.rect_filled(bar, 0.0, theme::BG);
        let frac = |db: f32| ((db - lo) / (hi - lo)).clamp(0.0, 1.0);
        let filled = egui::Rect::from_min_max(
            bar.min,
            egui::pos2(bar.left() + bar.width() * frac(level), bar.bottom()),
        );
        // Red/amber only near full scale, where the radio starts to distort.
        let col = if !open {
            theme::TEXT_FAINT
        } else if level > -3.0 {
            theme::BAD
        } else if level > -10.0 {
            theme::WARN
        } else {
            theme::GOOD
        };
        p.rect_filled(filled, 0.0, col);
        if let Some(sq) = s.squelch_db {
            let x = bar.left() + bar.width() * frac(sq);
            p.line_segment(
                [
                    egui::pos2(x, bar.top() - 3.0),
                    egui::pos2(x, bar.bottom() + 3.0),
                ],
                Stroke::new(2.0, theme::ACCENT),
            );
        }
        let overloaded = self.rig.input.is_some_and(|(peak, clipped)| clipped > 1e-4 || peak > -1.0);
        let status = if overloaded {
            format!("Signal {level:.0} dBFS · radio overloaded, lower the gain")
        } else if level > -3.0 {
            format!("Signal {level:.0} dBFS · too strong, lower the gain")
        } else if open {
            format!("Signal {level:.0} dBFS")
        } else {
            format!("Signal {level:.0} dBFS · squelched")
        };
        resp.widget_info(|| {
            let mut i = egui::WidgetInfo::labeled(egui::Role::Meter, true, &status);
            i.value = Some(level as f64);
            i
        });
        p.text(
            egui::pos2(rect.left(), rect.bottom()),
            egui::Align2::LEFT_BOTTOM,
            status,
            egui::FontId::proportional(11.0),
            *theme::TEXT_DIM,
        );
        if let Some(pos) = resp
            .interact_pointer_pos()
            .filter(|_| resp.clicked() || resp.dragged())
        {
            s.squelch_db = Some(lo + (pos.x - bar.left()) / bar.width() * (hi - lo));
            self.send_settings(id, s);
        }
        resp.on_hover_text("Signal strength in the selected receiver, in dBFS (0 = the strongest the radio can take).\nGreen is fine. Amber or red near 0 means the radio is overloaded: lower the gain in the Radio tab.\nClick or drag on the bar to set the squelch: audio is muted while the signal is below the blue marker.");
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        use crate::ui::settings::SideTab;
        let Some(c) = self.selected_channel() else {
            ui.label(RichText::new("Waiting for the source…").color(theme::TEXT_DIM));
            return;
        };
        let (id, mut s, color) = (c.id, c.settings.clone(), c.color);
        let tab = self.side_tab;
        let wfm = s.mode == Mode::Wfm;
        match tab {
            SideTab::Tune | SideTab::Sound | SideTab::Station => {}
            SideTab::Receivers => {
                self.receivers_section(ui);
                return;
            }
        }

        if tab == SideTab::Sound && theme::fold(ui, "Volume", "Volume and mute for everything this radio tab plays, all its receivers together. Each receiver keeps its own volume in the Receivers tab.") {
            ui.horizontal(|ui| {
                let (mut v, mut muted) = self.rig.master;
                let label = format!("{:.0} %", v * 100.0);
                let moved = ui.add_enabled(!muted, egui::Slider::new(&mut v, 0.0..=2.0).show_value(false).text(label)).on_hover_text("Master volume of this radio tab").changed();
                if moved || ui.checkbox(&mut muted, "Mute all").on_hover_text("Silence this radio tab; the receivers keep their own settings").changed() {
                    self.rig.master = (v, muted);
                    self.rig.engine.set_master(if muted { 0.0 } else { v });
                }
            });
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(id) = self.rig.selected {
                let current = self.rig.outputs.get(&id).map(|o| o.0.clone());
                let mut pick = None;
                ui.horizontal(|ui| {
                    ui.label("Selected receiver plays through");
                    egui::ComboBox::from_id_salt("receiver output")
                        .selected_text(current.as_deref().unwrap_or("Main output"))
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(current.is_none(), "Main output").on_hover_text("With the other receivers, through the sound output chosen under 🎧").clicked() {
                                pick = Some(None);
                            }
                            for name in sdr_audio::outputs() {
                                if ui.selectable_label(current.as_deref() == Some(&name), &name).on_hover_text("Only this receiver, on this device").clicked() {
                                    pick = Some(Some(name));
                                }
                            }
                        })
                        .response
                        .on_hover_text("Each receiver can play through its own speakers or headphones, e.g. one station on the left headset and another on the speakers. Main output: together with the other receivers.");
                });
                if let Some(o) = pick.filter(|o| *o != current) {
                    self.set_receiver_output(id, o);
                }
            }

        }
        // What is heard: on its own Station tab for broadcast FM, at the top of Sound otherwise
        // (tones, carrier offset).
        if (wfm && tab == SideTab::Station) || (!wfm && tab == SideTab::Sound) {
            let (mut af, mut follow) = (None, false);
            if let Some(c) = self.selected_channel() {
                crate::ui::sound::heard_panel(ui, s.mode, &c.heard);
                follow = s.mode == Mode::Wfm && c.heard.rds.as_ref().is_some_and(|r| r["af_khz"].as_array().is_some_and(|a| !a.is_empty()));
            }
            if follow && theme::fold(ui, "Same programme elsewhere", "Other frequencies with the same programme (RDS alternative frequencies): tune to one, or let the receiver follow the station when it fades.") {
                if let Some(c) = self.selected_channel() {
                    af = crate::ui::sound::af_buttons(ui, &c.heard);
                }
                af = af.or(self.af_follow_ui(ui));
            }
            if let Some(c) = self.selected_channel() {
                if s.mode == Mode::Wfm && s.sca != Sca::Off {
                    crate::ui::sound::mpx_view(ui, &c.heard);
                }
                if s.mode == Mode::Wfm {
                    self.tmc_panel(ui);
                    self.fm_stations(ui);
                }
            }
            if let Some(hz) = af {
                self.tune_to(hz);
            }
        }
        // Shortwave broadcast: the station scheduled on this frequency now (EiBi), in the Sound tab.
        #[cfg(not(target_arch = "wasm32"))]
        if !wfm && tab == SideTab::Sound {
            let tuned = self.rig.center_hz + self.selected_channel().map_or(0.0, |c| c.offset_hz);
            self.eibi_now_panel(ui, tuned);
        }

        // Gain is the setting changed most: first in Tune, not three clicks away in the radio's page.
        if tab == SideTab::Tune {
            let mut d = self.rig.dev_settings.clone();
            if ["gains_db", "lna_db", "vga_db", "amp", "lna"].iter().any(|k| !d[*k].is_null())
                && theme::fold(ui, "Gain", "How much the radio amplifies before the signal is sampled. Too little hides weak stations; too much overloads the radio with false signals. Automatic lets the radio choose.")
                && self.gain_grid(ui, &mut d, "tune-gain")
            {
                self.rig.dev_settings = d.clone();
                self.rig.engine.send(Command::SetDeviceSettings(d));
            }
        }
        if tab == SideTab::Tune && theme::fold(ui, "Mode", "How the sound is carried on the radio wave. Pick the one the station uses: FM for broadcast and walkie-talkies, AM for aircraft and shortwave broadcast, USB/LSB for hams and HF utility, CW for Morse.") {
            egui::Grid::new("modes").spacing([6.0, 6.0]).show(ui, |ui| {
                for (i, m) in Mode::ALL.into_iter().enumerate() {
                    let (label, desc, ..) = mode_info(m);
                    let selected = s.mode == m;
                    let btn = egui::Button::new(RichText::new(label).strong().color(if selected {
                        Color32::WHITE
                    } else {
                        *theme::TEXT
                    }))
                    .fill(if selected {
                        color.linear_multiply(0.55)
                    } else {
                        *theme::RAISED
                    })
                    .min_size(Vec2::new(56.0, 30.0));
                    let tip = format!("{desc}.\nSwitches the selected receiver to {label} and picks a typical filter width and tuning step for it.");
                    if ui.add(btn).on_hover_text(tip).clicked() && !selected {
                        s.mode = m;
                        s.bandwidth_hz = m.default_bandwidth();
                        self.rig.step_hz = mode_info(m).3;
                    }
                    if i % 4 == 3 {
                        ui.end_row();
                    }
                }
            });
            ui.label(
                RichText::new(mode_info(s.mode).1)
                    .small()
                    .color(theme::TEXT_DIM),
            );

        }
        if tab == SideTab::Tune && theme::fold(ui, "Filter width", "How much of the band around the frequency you hear. Match the channel: too wide adds noise and neighbouring stations, too narrow muffles or garbles the voice.") {
            ui.horizontal_wrapped(|ui| {
                for &bw in mode_info(s.mode).2 {
                    let label = if bw >= 1e3 {
                        format!("{} kHz", bw / 1e3)
                    } else {
                        format!("{bw} Hz")
                    };
                    if ui
                        .selectable_label((s.bandwidth_hz - bw).abs() < 1.0, label)
                        .on_hover_text("A common filter width for this mode. Wider lets in more of the signal (fuller sound, but more noise and neighbours); narrower cuts noise and stations next door.")
                        .clicked()
                    {
                        s.bandwidth_hz = bw;
                    }
                }
            });
            theme::more(ui, "filter settings", |ui| {
                let mut khz = s.bandwidth_hz / 1e3;
                if ui
                    .add(egui::Slider::new(&mut khz, 0.1..=250.0).logarithmic(true).suffix(" kHz").max_decimals(2))
                    .on_hover_text("Any filter width for the selected receiver. Wider lets more of the signal in; narrower cuts noise and interference. Too narrow makes voices muffled or garbled. You can also drag the receiver's edges in the spectrum.")
                    .changed()
                {
                    s.bandwidth_hz = khz * 1e3;
                }
                ui.horizontal(|ui| {
                    use sdr_ch_radio::FilterShape;
                    ui.label("Edges").on_hover_text("How steep the filter's edges are");
                    ui.selectable_value(&mut s.filter_shape, FilterShape::Soft, "Soft").on_hover_text("Gentle edges: less ringing on clicks and CW, but neighbours leak in more");
                    ui.selectable_value(&mut s.filter_shape, FilterShape::Normal, "Normal");
                    ui.selectable_value(&mut s.filter_shape, FilterShape::Sharp, "Sharp").on_hover_text("Steep edges: keeps a station right next door out, at a little more processing");
            });
            ui.add(egui::Slider::new(&mut s.filter_shift_hz, -3000.0..=3000.0).suffix(" Hz").text("shift"))
                .on_hover_text("Moves the passband against the frequency, for an asymmetric cut. In USB and LSB a positive shift raises the low cut away from the carrier (less rumble); in other modes the band moves up or down to dodge a neighbour on one side.");
            });
            if matches!(s.mode, Mode::Usb | Mode::Lsb) {
                // SSB filter bank: width and low cut together, as on a transceiver.
                ui.horizontal_wrapped(|ui| {
                    for (name, bw, low, tip) in [
                        ("Narrow", 1800.0, 300.0, "300–2100 Hz: cuts noise and neighbours hard, speech stays readable"),
                        ("Normal", 2400.0, 200.0, "200–2600 Hz: the usual SSB voice filter"),
                        ("Wide", 2800.0, 100.0, "100–2900 Hz: fuller voice on a quiet band"),
                        ("Hi-fi", 3200.0, 50.0, "50–3250 Hz: for strong signals and AM-like quality"),
                        ("Data", 3000.0, 100.0, "100–3100 Hz: room for FT8, JS8 and other digital modes"),
                    ] {
                        let on = (s.bandwidth_hz - bw).abs() < 1.0 && (s.filter_shift_hz - low).abs() < 1.0;
                        if ui.selectable_label(on, name).on_hover_text(tip).clicked() {
                            (s.bandwidth_hz, s.filter_shift_hz) = (bw, low);
                        }
                    }
                });
            }

        }
        if tab == SideTab::Sound && theme::fold(ui, "Squelch", "Keeps the receiver quiet until something is actually transmitted, so you are not listening to hiss between calls.") {
            let mut on = s.squelch_db.is_some();
            if ui
                .checkbox(&mut on, "Mute when there is no signal")
                .on_hover_text("Silences the hiss between transmissions, so you only hear someone when they talk. Starts just above the current noise level; fine-tune it with the threshold below.")
                .changed()
            {
                // Just above the noise: silent between transmissions, open as soon as someone talks.
                s.squelch_db = on.then(|| {
                    self.selected_channel()
                        .and_then(|c| c.floor_db)
                        .map(|f| (f + 6.0).round())
                        .unwrap_or(-60.0)
                });
            }
            if let Some(sq) = &mut s.squelch_db {
                ui.add(
                    egui::Slider::new(sq, -120.0..=0.0)
                        .suffix(" dBFS")
                        .text("threshold"),
                )
                .on_hover_text("Sound plays only while the signal is stronger than this. Set it just above the noise (watch the signal meter at the top, or click the meter to set it there). Too high and weak stations stay silent; too low and the hiss comes back.");
            }
            if s.mode == Mode::Nfm {
                crate::ui::sound::tone_squelch(ui, &mut s.tone_squelch);
            }
            let heard = self.selected_channel().map(|c| (c.heard.noise_db, c.digital));
            theme::more(ui, "squelch settings", |ui| {
                ui.add(egui::Slider::new(&mut s.squelch_gate_ms, 0.0..=500.0).suffix(" ms").text("gate"))
                    .on_hover_text("The squelch opens or closes only after the signal has stayed past the threshold this long: short noise bursts stay muted and short fades do not chop speech. 0 reacts at once.");
                if s.mode == Mode::Nfm {
                    let mut delta = s.delta_squelch_db.is_some();
                    if ui
                        .checkbox(&mut delta, "Delta squelch (by noise, not level)")
                        .on_hover_text("Opens on the drop in noise above the voice band that a real FM signal causes, whatever the noise floor: weak but clean signals open it, strong noise does not.")
                        .changed()
                    {
                        s.delta_squelch_db = delta.then_some(-20.0);
                    }
                    if let Some(d) = &mut s.delta_squelch_db {
                        let now = heard.and_then(|h| h.0).map_or(String::new(), |n| format!(" (now {n:.0} dB)"));
                        ui.add(egui::Slider::new(d, -60.0..=0.0).suffix(" dB").text(format!("noise{now}")))
                            .on_hover_text("Sound plays while the noise above the voice is below this. Lower needs a cleaner signal to open.");
                    }
                    ui.checkbox(&mut s.mute_digital, "Mute on digital radio reception")
                        .on_hover_text("Silences the harsh buzz of digital voice (DMR, dPMR, NXDN, P25, YSF, D-Star, M17) on this frequency, so you only hear analog speech. To hear what digital radios say, use Digital voice in Decode instead.");
                    if s.mute_digital && heard.is_some_and(|h| h.1) {
                        ui.label(RichText::new("Muted: digital voice on this frequency").small().color(theme::WARN));
                    }
                    ui.checkbox(&mut s.ctcss_notch, "Remove the tone from the sound").on_hover_text(
                        "Cuts the low hidden CTCSS/DCS tone (below 300 Hz) out of what you hear, so it does not hum.",
                    );
                }
            });

        }
        if tab == SideTab::Sound && theme::fold(ui, "Clean up the sound", "One-click fixes for noisy reception. More sound settings has the noise blankers, AGC and audio filters.") {
            ui.checkbox(&mut s.rnnoise, "Speech denoiser").on_hover_text(
                "A small neural network trained on speech (RNNoise) removes noise between and behind the words. Best on voice; music and data come out mangled. Adds 10 ms of delay.",
            );
            if s.mode != Mode::Cw {
                ui.checkbox(&mut s.auto_notch, "Remove whistles").on_hover_text(
                    "Finds and removes steady tones (carriers, heterodyne whistles) by itself (auto notch). Not for CW: it would remove the Morse tone.",
                );
            }

        }
        if tab == SideTab::Sound {
            theme::more(ui, "sound settings", |ui| crate::ui::sound::controls(ui, &mut s));
        }
        if tab == SideTab::Sound
            && s.audio_view
            && let Some(c) = self.rig.channels.iter_mut().find(|c| c.id == id)
        {
            crate::ui::sound::audio_view(ui, &mut c.heard);
        }

        if tab == SideTab::Sound && s.mode == Mode::Cw && theme::fold(ui, "Tone pitch", "Morse is a carrier switched on and off; the receiver turns it into a beep at this pitch.") {
            ui.add(egui::Slider::new(&mut s.cw_pitch_hz, 300.0..=1200.0).suffix(" Hz"))
                .on_hover_text("Pitch of the beep you hear for Morse. Pick whatever is comfortable; 600–800 Hz is common.");
        }

        if tab == SideTab::Tune {
        ui.add_space(6.0);
        theme::more(ui, "tuning settings", |ui| {
            if theme::fold(ui, "Fine tuning", "Listen a little off the receiver's frequency, or let it follow a drifting carrier.") {
            let mut rit = s.rit_hz != 0.0;
            ui.horizontal(|ui| {
                if ui.checkbox(&mut rit, "RIT").on_hover_text("Receive incremental tuning: listen a little off the receiver's frequency without moving it, e.g. to a station that is slightly off.").changed() {
                    s.rit_hz = if rit { 100.0 } else { 0.0 };
                }
                if rit {
                    ui.add(egui::DragValue::new(&mut s.rit_hz).range(-5000.0..=5000.0).speed(5.0).suffix(" Hz"));
                }
        });
        if matches!(s.mode, Mode::Nfm | Mode::Wfm | Mode::Am | Mode::Cw) {
            ui.checkbox(&mut s.afc, "AFC (follow the carrier)").on_hover_text("Automatic frequency control: follows a transmitter that drifts or is a little off, within the filter. Not for SSB, which has no carrier.");
        }
            }

        self.profiles_section(ui, &mut s);

        if theme::fold(
            ui,
            "Tuning step",
            "How far the frequency moves per arrow key or snapped click. Channels sit on a fixed grid, so match it and every step lands on a channel.",
        ) {
        egui::ComboBox::from_id_salt("step")
            .selected_text(fmt_hz(self.rig.step_hz))
            .show_ui(ui, |ui| {
                for (st, tip) in [
                    (10.0, "Very fine tuning"),
                    (100.0, "SSB, CW and digital modes on shortwave"),
                    (1e3, "General shortwave browsing"),
                    (5e3, "AM broadcast and shortwave stations"),
                    (8.33e3, "European airband channels"),
                    (12.5e3, "NFM: PMR446, marine, business radio"),
                    (25e3, "Airband and wide NFM channels"),
                    (100e3, "FM broadcast stations"),
                ] {
                    ui.selectable_value(&mut self.rig.step_hz, st, fmt_hz(st))
                        .on_hover_text(tip);
                }
            })
            .response
            .on_hover_text("How far one step moves the selected receiver: the ⬅ / ➡ keys tune by one step, and clicks in the spectrum snap to it when snapping is on (Settings › Tuning, or hold Shift). Changing the mode picks a typical step: 100 kHz for broadcast FM, 12.5 kHz for NFM, 100 Hz for SSB and CW.")
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Tuning step"));
        }
        });
        }

        if Some(&s) != self.selected_channel().map(|c| &c.settings) {
            self.send_settings(id, s);
        }
    }

    /// Receive profiles: the receiver's settings saved under a name and applied in one click
    /// (volume stays as it is).
    fn profiles_section(&mut self, ui: &mut egui::Ui, s: &mut RadioSettings) {
        if !theme::fold(ui, "Profiles", "Save how this receiver is set up (mode, filter, squelch, noise tools) under a name, and put it back in one click.") {
            return;
        }
        // The name field opens on request, so the Listen tab has no text field until then.
        let id = egui::Id::unique("new profile name");
        let Some(mut name) = ui.data_mut(|d| d.get_temp::<String>(id)) else {
            let mut gone = None;
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!self.prefs.profiles.is_empty(), |ui| {
                    ui.menu_button("📂  Load profile", |ui| {
                        for (name, p) in &self.prefs.profiles {
                            ui.horizontal(|ui| {
                                if ui.button(name).on_hover_text(format!("Apply: {} {}", mode_info(p.mode).0, fmt_hz(p.bandwidth_hz))).clicked() {
                                    *s = RadioSettings { volume: s.volume, ..p.clone() };
                                    ui.close();
                                }
                                if trash(ui).on_hover_text("Delete this profile").clicked() {
                                    gone = Some(name.clone());
                                }
                            });
                        }
                    })
                    .response
                    .on_hover_text("Put back a saved profile's settings")
                    .on_disabled_hover_text("No profiles saved yet: save one first");
                });
                if ui.button("Save as profile…").on_hover_text("Save this receiver's settings under a name").clicked() {
                    ui.data_mut(|d| d.insert_temp(id, String::new()));
                }
            });
            if let Some(n) = gone {
                self.prefs.profiles.remove(&n);
            }
            return;
        };
        let mut keep = true;
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut name).hint_text("Name").desired_width(120.0));
            if ui.add_enabled(!name.trim().is_empty(), egui::Button::new("Save profile")).on_hover_text("Save this receiver's settings under the name (one with the same name is replaced)").clicked() {
                self.prefs.profiles.insert(name.trim().to_string(), s.clone());
                keep = false;
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
        ui.data_mut(|d| {
            if keep {
                d.insert_temp(id, name);
            } else {
                d.remove::<String>(id);
            }
        });
    }

    /// The receivers (VFOs) on this source: select, remove, transcribe, add.
    fn receivers_section(&mut self, ui: &mut egui::Ui) {
        self.source_picker(ui);
        if !theme::fold(ui, "Receivers (VFO)", "Each receiver (VFO, variable-frequency oscillator) listens to its own frequency inside the band the radio sees. You hear all of them together. Click one to select it; the Sound tab then acts on it.") {
            return;
        }
        let mut remove = None;
        let mut select = None;
        let mut switch = None;
        #[cfg(not(target_arch = "wasm32"))]
        let mut transcribe = None;
        for c in &self.rig.channels {
            let sel = self.rig.selected == Some(c.id);
            let frame = egui::Frame::new()
                .fill(if sel { *theme::HOVER } else { *theme::RAISED })
                .inner_margin(egui::Margin::symmetric(8, 6))
                .stroke(if sel {
                    Stroke::new(1.0, c.color)
                } else {
                    Stroke::NONE
                });
            // Sense on the scope (registered before its contents) so the ✖ button inside stays clickable.
            let r = ui
                .scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                    frame.show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let (dot, _) =
                                ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                            ui.painter().rect_filled(
                                egui::Rect::from_center_size(dot.center(), Vec2::splat(9.0)),
                                0.0,
                                c.color,
                            );
                            ui.label(
                                RichText::new(fmt_hz(self.rig.center_hz + c.offset_hz)).monospace(),
                            );
                            ui.label(
                                RichText::new(mode_info(c.settings.mode).0)
                                    .small()
                                    .color(theme::TEXT_DIM),
                            );
                            // Decode health: signal above the noise floor, and decodes in the
                            // last 10 s, so a weak or mistuned receiver reads low on both.
                            if let Some(floor) = c.floor_db {
                                let above = c.level_db - floor;
                                let col = if above >= 10.0 {
                                    theme::GOOD
                                } else if above >= 3.0 {
                                    theme::WARN
                                } else {
                                    theme::BAD
                                };
                                ui.label(RichText::new(format!("{above:+.0} dB")).small().color(col))
                                    .on_hover_text("How far this receiver's signal sits above its own noise floor. Low or negative means weak or mistuned.");
                            }
                            let decodes = c.decode_rate.count(self.now);
                            if decodes > 0 {
                                ui.label(RichText::new(format!("{decodes}/10s")).small().color(theme::GOOD))
                                    .on_hover_text("Messages decoded from this receiver in the last 10 seconds.");
                            }
                            let mut on = !c.settings.off;
                            if ui.checkbox(&mut on, "").on_hover_text("Switch this receiver on or off. Off, it is silent and uses no processing; its settings stay.").changed() {
                                switch = Some((c.id, RadioSettings { off: !on, ..c.settings.clone() }));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if self.rig.channels.len() > 1
                                        && theme::named(
                                            trash(ui).on_hover_text("Remove this receiver: stop listening to it."),
                                            "Remove receiver",
                                        )
                                        .clicked()
                                    {
                                        remove = Some(c.id);
                                    }
                                    #[cfg(not(target_arch = "wasm32"))]
                                    if crate::ui::transcribe::row_button(ui, self.rig.stt.is_on(c.id)) {
                                        transcribe = Some(c.id);
                                    }
                                },
                            );
                        });
                    })
                })
                .response
                .on_hover_text("Click to select this receiver: the mode, filter, squelch and volume controls then act on it. In the spectrum, drag its coloured band to move it and drag its edges to change the bandwidth.");
            if r.clicked() {
                select = Some(c.id);
            }
        }
        if let Some(id) = select {
            self.rig.selected = Some(id);
            if let Some(c) = self.selected_channel() {
                self.rig.step_hz = mode_info(c.settings.mode).3;
            }
        }
        if let Some(id) = remove {
            self.rig.engine.send(Command::RemoveChannel { id });
        }
        if let Some((id, s)) = switch {
            self.send_settings(id, s);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(id) = transcribe {
            self.toggle_transcribe(id);
        }
        ui.add_space(4.0);
        if ui
            .add(egui::Button::new("➕  Add receiver").fill(theme::ACCENT.linear_multiply(0.5)))
            .on_hover_text(
                "Listen to another signal at the same time. The new receiver appears in the middle of the view with the current mode; drag it onto a signal.",
            )
            .clicked()
        {
            self.add_vfo(self.rig.view.center);
        }
        let hardware = self.rig.device.as_ref().is_some_and(|d| d.driver != "file");
        if hardware && self.rig.channels.len() > 1 {
            let freqs: Vec<f64> = self.rig.channels.iter().map(|c| self.rig.center_hz + c.offset_hz).collect();
            let clash = !centre_suits(self.rig.center_hz, &freqs);
            let text = if clash { "⚠  Fit all receivers" } else { "Fit all receivers" };
            if ui.button(text).on_hover_text("Move the radio's centre so every receiver is at least 20 kHz from its centre spike and no receiver's mirror image falls within 25 kHz of another receiver. The receivers stay on their frequencies.").clicked() {
                match fit_centre(&freqs, self.rig.rate) {
                    Some(c) if self.reachable(c) => {
                        self.rig.engine.send(Command::SetFrequency { hz: c });
                        let ids: Vec<(u32, f64)> = self.rig.channels.iter().zip(&freqs).map(|(ch, f)| (ch.id, f - c)).collect();
                        for (id, off) in ids {
                            self.set_offset(id, off);
                        }
                        self.rig.view.center = 0.0;
                        self.clamp_view();
                    }
                    Some(_) => {}
                    None => self.toast("No centre fits every receiver: they are too far apart for this sample rate, or their mirror images always meet", true),
                }
            }
        }
    }

    /// The Radio page's settings tab: the source picker and the hardware, or playback for a recording.
    pub(crate) fn radio_settings(&mut self, ui: &mut egui::Ui) {
        self.source_picker(ui);
        if self.rig.device.is_none() {
            ui.label(RichText::new("No radio is open in this source yet: pick one on the start page, or switch to another source above.").color(theme::TEXT_DIM));
            return;
        }
        if let Some(len) = self.rig.dev_settings["length_s"].as_f64() {
            self.playback_section(ui, len);
        } else if !self.rig.sample_rates.is_empty() || self.rig.dev_settings.is_object() {
            self.receiver_section(ui);
        } else {
            ui.label(RichText::new("A recording has no radio settings: its frequency and sample rate were fixed when it was made.").color(theme::TEXT_DIM));
        }
    }

    /// Morse on (selected VFO to CW) or off (every CW VFO back to USB).
    pub(crate) fn toggle_cw(&mut self, on_now: bool) {
        if on_now {
            let cw: Vec<(u32, RadioSettings)> = self
                .rig
                .channels
                .iter()
                .filter(|c| c.settings.mode == Mode::Cw)
                .map(|c| (c.id, c.settings.clone()))
                .collect();
            for (id, mut s) in cw {
                s.mode = Mode::Usb;
                s.bandwidth_hz = s.mode.default_bandwidth();
                self.send_settings(id, s);
            }
        } else if let Some(c) = self.selected_channel() {
            // Where you tuned and how loud, but nothing else left over from listening.
            let (id, mut s) = (c.id, crate::ui::decoders::decoder_receiver(&c.settings));
            s.mode = Mode::Cw;
            s.bandwidth_hz = s.mode.default_bandwidth();
            self.send_settings(id, s);
            self.show_decoder = true;
        }
    }

    /// Only one decoder or tool runs at a time: stops every running one.
    pub(crate) fn stop_decoders(&mut self) {
        // Closing these stops them (the radio goes back) on the next frame.
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.stop_monitors();
            self.radar.open = false;
        }
        if self.rig.adsb.is_some() || self.rig.adsb_pending {
            self.stop_adsb();
        }
        if self
            .rig
            .channels
            .iter()
            .any(|c| c.settings.mode == Mode::Cw)
        {
            self.toggle_cw(true);
        }
        self.show_analysis = false;
        if self.rig.dec.running.is_some() {
            self.stop_decoder();
        }
        // Scans, calibration, satellite following: the rest of `ui::radio_use`.
        self.stop_radio_users();
    }

    /// Searchable list of well-known channels; picking one tunes the selected VFO.
    fn channel_picker(&mut self, ctx: &egui::Context) {
        if !self.channels.open || self.rig.device.is_none() {
            return;
        }
        if self.channels.all.is_empty() {
            self.reload_channels();
        }
        let mut open = true;
        let (mut pick, mut edit, mut delete): (Option<sdr_ch_radio::presets::Preset>, _, _) =
            (None, None, None);
        self.managed_window(ctx, "channels", "Presets", &mut open, [460.0, 560.0], |app, ui| {
                app.channel_editor(ui);
                ui.horizontal(|ui| {
                    if ui.add_enabled(app.rig.selected.is_some(), egui::Button::new("⭐  Save as preset").small()).on_hover_text("Save the selected receiver (frequency, mode, filter, squelch and decoder) to your presets").clicked() {
                        app.draft_from_receiver();
                    }
                    app.channel_files(ui);
                });
                let picker = &mut app.channels;
                let search = ui.add(egui::TextEdit::singleline(&mut picker.query).hint_text("Search: name, service or MHz (e.g. \"marine 16\", \"121.5\", \"sine\")").desired_width(f32::INFINITY)).on_hover_text("Filter the list by name, service or frequency. Enter tunes to the first match.");
                if std::mem::take(&mut picker.focus) {
                    search.request_focus();
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.selectable_label(picker.group.is_none(), "All").on_hover_text("Show channels from every group").clicked() {
                        picker.group = None;
                    }
                    for g in &picker.groups {
                        if ui.selectable_label(picker.group.as_ref() == Some(g), g).on_hover_text(format!("Show only {g} channels")).clicked() {
                            picker.group = Some(g.clone());
                        }
                    }
                });
                #[cfg(not(target_arch = "wasm32"))]
                ui.horizontal(|ui| {
                    if ui.small_button("✏  Edit my channels…").on_hover_text("Opens the folder with your channel lists (*.jsonl, one channel per line). Add your own channels there, change or hide built-in ones. A copy of the built-in list (built-in.jsonl.txt) is saved next to it to copy from.").clicked() {
                        match crate::ui::channel_lists::export_builtin(&picker.store) {
                            Ok(dir) => crate::ui::channel_lists::reveal(&dir),
                            Err(e) => picker.problems = vec![format!("Could not create the channel folder: {e}")],
                        }
                    }
                    if ui.small_button("🔄  Reload").on_hover_text("Read your channel files again after editing them").clicked() {
                        (picker.all, picker.problems) = sdr_ch_radio::presets::load(&picker.store);
                        picker.groups = sdr_ch_radio::presets::groups(&picker.all);
                        picker.shown = None;
                    }
                });
                ui.separator();
                if !picker.problems.is_empty() {
                    let n = picker.problems.len();
                    ui.colored_label(theme::WARN, format!("⚠ {n} line(s) in your channel files were skipped"))
                        .on_hover_text(picker.problems.join("\n"));
                }
                // Owned: the scan controls below need the app mutably.
                // Searched again only when the query, the group or the lists change.
                if picker.shown.as_ref().is_none_or(|(q, g, _)| *q != picker.query || *g != picker.group) {
                    let hits = sdr_ch_radio::presets::search(&picker.all, picker.group.as_deref(), &picker.query).into_iter().cloned().collect();
                    picker.shown = Some((picker.query.clone(), picker.group.clone(), hits));
                }
                let hits = picker.shown.as_ref().map(|(.., h)| h.clone()).unwrap_or_else(|| std::sync::Arc::from([]));
                if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && let Some(first) = hits.first() {
                    pick = Some((*first).clone());
                }
                app.chanscan_controls(ui, &hits.iter().collect::<Vec<_>>());
                ui.separator();
                if hits.is_empty() {
                    ui.label(RichText::new("No channel matches. Type a frequency in the display at the top to tune anywhere.").color(theme::TEXT_FAINT));
                }
                let row_h = 40.0;
                let ranges = &app.rig.frequency_ranges;
                egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, hits.len(), |ui, range| {
                    for preset in &hits[range] {
                        let (label, ..) = mode_info(preset.mode);
                        // Out of this radio's range: dimmed (picking it says why).
                        let far = !ranges.is_empty() && !ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&preset.hz));
                        let dim = |c: Color32| if far { c.gamma_multiply(0.4) } else { c };
                        let resp = ui
                            .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                                ui.set_min_size(Vec2::new(ui.available_width(), row_h - 4.0));
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new(&preset.name).strong().color(dim(*theme::TEXT)));
                                        let note = if preset.note.is_empty() { preset.group.to_string() } else { format!("{} · {}", preset.group, preset.note) };
                                        ui.label(RichText::new(note).small().color(dim(*theme::TEXT_DIM)));
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(RichText::new(label).small().strong().color(dim(*theme::ACCENT)));
                                        let f = match preset.range {
                                            Some((to, step)) => format!("{} – {} / {}", fmt_hz(preset.hz), fmt_hz(to), fmt_hz(step)),
                                            None => fmt_hz(preset.hz),
                                        };
                                        ui.label(RichText::new(f).monospace().color(dim(*theme::TEXT)));
                                    });
                                });
                            })
                            .response;
                        if resp.hovered() {
                            ui.painter().rect_filled(resp.rect, 0.0, theme::RAISED.linear_multiply(0.5));
                        }
                        resp.context_menu(|ui| {
                            if ui.button("✏  Edit…").clicked() {
                                edit = Some((*preset).clone());
                            }
                            if ui.button("🗑  Delete").on_hover_text("Built-in channels are hidden; your own are removed").clicked() {
                                delete = Some((*preset).clone());
                            }
                        });
                        let tip = if far { "This radio does not receive this frequency. Right-click to edit or delete." } else { "Tune the selected receiver here, with the right mode and filter width. Right-click to edit or delete." };
                        if resp.on_hover_text(tip).clicked() {
                            pick = Some((*preset).clone());
                        }
                    }
                });
        });
        self.channels.open = open;
        if let Some(preset) = pick {
            self.channels.scan = None; // a channel picked by hand ends the scan
            self.apply_preset(&preset);
        }
        if let Some(p) = edit {
            self.channels.draft = Some(crate::ui::channel_lists::Draft::of(&p, true));
        }
        if let Some(p) = delete {
            self.delete_channel(&p);
        }
    }

    pub(crate) fn apply_preset(&mut self, preset: &sdr_ch_radio::presets::Preset) {
        if preset.name.contains("ADS-B") {
            self.start_adsb();
            return;
        }
        if self.rig.selected.is_none() {
            // Applied when the receiver appears (`Event::ChannelAdded`).
            self.rig.preset_pending = Some(preset.clone());
            self.add_vfo(0.0);
            return;
        }
        if let Some(c) = self.selected_channel() {
            let (id, mut s) = (c.id, c.settings.clone());
            s.mode = preset.mode;
            s.bandwidth_hz = preset.bandwidth_hz.min(self.rig.rate * 0.9);
            s.squelch_db = preset.squelch_db.or(s.squelch_db);
            self.send_settings(id, s);
        }
        self.tune_centred(preset.hz);
        self.keep_radio_here();
        if let Some(d) = preset.decoder.as_deref().and_then(crate::ui::decoders::def) {
            self.start_decoder(d.id);
            self.tune_centred(preset.hz); // the decoder tunes to its own band first
        }
        let note = if preset.note.is_empty() {
            String::new()
        } else {
            format!(" — {}", preset.note)
        };
        self.toast(
            format!("{}  {}{note}", preset.name, fmt_hz(preset.hz)),
            false,
        );
    }

    /// Decoded text of the VFOs that have a decoder (Morse in CW mode), one tab each.
    fn decoder_panel(&mut self, ui: &mut egui::Ui) {
        let decoding: Vec<u32> = self
            .rig
            .channels
            .iter()
            .filter(|c| c.settings.mode == Mode::Cw)
            .map(|c| c.id)
            .collect();
        if !self.decoder_tab.is_some_and(|t| decoding.contains(&t)) {
            self.decoder_tab = self
                .rig
                .selected
                .filter(|s| decoding.contains(s))
                .or(decoding.first().copied());
        }
        let center = self.rig.center_hz;
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("DECODED TEXT")
                    .small()
                    .strong()
                    .color(theme::TEXT_DIM),
            );
            ui.add_space(8.0);
            for c in self
                .rig
                .channels
                .iter()
                .filter(|c| decoding.contains(&c.id))
            {
                let speed = if c.wpm > 0.0 {
                    format!(" · {:.0} WPM", c.wpm)
                } else {
                    String::new()
                };
                let label =
                    RichText::new(format!("Morse  {}{speed}", fmt_hz(center + c.offset_hz))).color(
                        if self.decoder_tab == Some(c.id) {
                            c.color
                        } else {
                            *theme::TEXT_DIM
                        },
                    );
                if ui
                    .selectable_label(self.decoder_tab == Some(c.id), label)
                    .on_hover_text("Morse decoded from this receiver. Click to show it.")
                    .clicked()
                {
                    self.decoder_tab = Some(c.id);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("✖")
                    .on_hover_text("Hide this panel (bring it back from the status bar)")
                    .clicked()
                {
                    self.show_decoder = false;
                }
                if ui
                    .small_button("Clear")
                    .on_hover_text("Erase the text decoded so far from this receiver")
                    .clicked()
                {
                    clear = true;
                }
                if let Some(c) = self
                    .rig
                    .channels
                    .iter()
                    .find(|c| Some(c.id) == self.decoder_tab)
                    && ui
                        .small_button("Copy")
                        .on_hover_text("Copy the text to the clipboard")
                        .clicked()
                {
                    ui.ctx().copy_text(c.decoded.clone());
                }
            });
        });
        ui.add_space(4.0);
        let tab = self.decoder_tab;
        if let Some(c) = self.rig.channels.iter_mut().find(|c| Some(c.id) == tab) {
            if clear {
                c.decoded.clear();
            }
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                if c.decoded.trim().is_empty() {
                    ui.label(RichText::new("Listening… Tune the receiver onto a Morse signal (a steady line keyed on and off in the waterfall). Letters appear here as they are decoded; the speed is learned automatically.").color(theme::TEXT_FAINT));
                } else {
                    ui.add(egui::Label::new(RichText::new(&c.decoded).monospace().size(16.0).color(theme::TEXT)).wrap());
                }
            });
        }
    }

    /// Hardware controls. Shown only for settings the device reports, so each driver gets the right subset.
    /// Automatic gain, from how hard the converter is driven: a notch (about 3 dB) down while it
    /// clips or peaks within 1 dB of full scale, about 2 dB up after 5 s with more than 12 dB of
    /// headroom. Between the two it stays put, so it does not hunt.
    pub(crate) fn auto_gain_step(&mut self, peak_dbfs: f32, clipped: f32) {
        if !self.rig.auto_gain {
            return;
        }
        let gains: Vec<f64> = self.rig.dev_settings["gains_db"].as_array().map(|g| g.iter().filter_map(|v| v.as_f64()).collect()).unwrap_or_default();
        let Some(g) = self.rig.dev_settings["gain_db"].as_f64() else { return };
        // The Mini SDR's own USB link interferes above about 75 dB (see the Radio tab's warning).
        let max = if self.rig.device.as_ref().is_some_and(|d| d.driver == "msi2500") { 70.0 } else { f64::INFINITY };
        if let Some(t) = gain_target(&gains, g, max, peak_dbfs, clipped, self.now - self.rig.gain_changed_at) {
            self.rig.dev_settings["gain_db"] = t.into();
            self.rig.gain_changed_at = self.now;
            self.rig.engine.send(Command::SetDeviceSettings(serde_json::json!({ "gain_db": t })));
        }
    }

    /// The radio's gain controls (one table, separate stages, preamps), shown wherever gain is set.
    /// Edits `s`; true when something changed.
    fn gain_grid(&mut self, ui: &mut egui::Ui, s: &mut serde_json::Value, id: &str) -> bool {
        let mut changed = false;
        egui::Grid::new(id).num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
            if let Some(gains) = s["gains_db"].as_array().map(|g| g.iter().filter_map(|v| v.as_f64()).collect::<Vec<_>>()).filter(|g| !g.is_empty()) {
                ui.label("Gain").on_hover_text(GAIN_TIP);
                ui.vertical(|ui| {
                    if ui
                        .checkbox(&mut self.rig.auto_gain, "Automatic")
                        .on_hover_text("RustSDR sets the gain: lower while the radio is overloaded (its converter clips), higher when there is plenty of room. Moving the slider turns this off.")
                        .changed()
                    {
                        // From the radio's own AGC (no number) to a number RustSDR can step.
                        if s["gain_db"].is_null() {
                            s["gain_db"] = serde_json::json!(gains[gains.len() / 2]);
                            changed = true;
                        }
                        self.rig.gain_changed_at = 0.0;
                    }
                    if let Some(g) = s["gain_db"].as_f64() {
                        let mut idx = gains.iter().position(|v| *v >= g - 0.05).unwrap_or(gains.len() - 1);
                        let label = format!("{:.1} dB", gains[idx]);
                        let resp = ui.add(egui::Slider::new(&mut idx, 0..=gains.len() - 1).show_value(false).text(label)).on_hover_text(GAIN_TIP);
                        if resp.changed() {
                            s["gain_db"] = serde_json::json!(gains[idx]);
                            self.rig.auto_gain = false;
                            changed = true;
                        }
                        if let Some((peak, clipped)) = self.rig.input {
                            let (text, colour) = if clipped > 1e-4 || peak > -1.0 {
                                (format!("Overloaded: {:.2} % of samples clip. Lower the gain.", clipped * 100.0), theme::BAD)
                            } else {
                                (format!("Peak {peak:.0} dBFS: {:.0} dB of room before the radio overloads", -peak), theme::TEXT_DIM)
                            };
                            ui.label(RichText::new(text).small().color(colour));
                        }
                        // Measured on a Mini SDR: at 89 dB its own USB link raised the noise every
                        // 756 samples by ~7 dB; at 60 dB it was clean.
                        // shortcut: 75 dB is between the two measurements; refine with more radios.
                        if g > 75.0 && self.rig.device.as_ref().is_some_and(|d| d.driver == "msi2500") {
                            ui.label(RichText::new("⚠  Above about 75 dB this radio picks up interference from its own USB link, which hides weak signals and fakes busy ones. Try 50–70 dB.").small().color(theme::WARN));
                        }
                    }
                });
                ui.end_row();
            }
            // HackRF-style separate gain stages.
            for (key, label, max, step, help) in [
                ("lna_db", "RF gain", 40, 8, "Low-noise amplifier at the antenna (0–40 dB). Raise it first for weak signals."),
                ("vga_db", "IF gain", 62, 2, "Baseband amplifier after the mixer (0–62 dB). Use it to fill the display once RF gain is set."),
            ] {
                if let Some(mut v) = s[key].as_u64() {
                    let tip = format!("{help}\nIf the signal meter turns red or ghost signals appear across the waterfall, lower it.");
                    ui.label(label).on_hover_text(&tip);
                    if ui.add(egui::Slider::new(&mut v, 0..=max).step_by(step as f64).suffix(" dB")).on_hover_text(&tip).changed() {
                        s[key] = v.into();
                        changed = true;
                    }
                    ui.end_row();
                }
            }
            if let Some(mut on) = s["amp"].as_bool() {
                let tip = "Extra RF amplifier. Helps very weak signals, but strong nearby stations will overload it: turn it off if the signal meter goes red.";
                ui.label("Preamp").on_hover_text(tip);
                if ui.checkbox(&mut on, "+14 dB").on_hover_text(tip).changed() {
                    s["amp"] = on.into();
                    changed = true;
                }
                ui.end_row();
            }
            if let Some(mut on) = s["lna"].as_bool() {
                let tip = "The preamp in front of the shortwave input. Helps weak signals on a quiet antenna; turn it off if strong stations overload the radio.";
                ui.label("Preamp").on_hover_text(tip);
                if ui.checkbox(&mut on, "HF LNA").on_hover_text(tip).changed() {
                    s["lna"] = on.into();
                    changed = true;
                }
                ui.end_row();
            }
        });
        changed
    }

    fn receiver_section(&mut self, ui: &mut egui::Ui) {
        if self.rig.dev_settings["atsmini"].is_object() {
            self.atsmini_section(ui);
        }
        let mut s = self.rig.dev_settings.clone();
        let mut hand_ppm = None;
        let mut changed = false;
        // The two things people change: how loud the radio hears, and how wide the view is.
        let has_gain = ["gains_db", "lna_db", "vga_db", "amp", "lna"].iter().any(|k| !s[*k].is_null());
        if !has_gain || theme::fold(ui, "Gain", GAIN_TIP) {
            changed |= self.gain_grid(ui, &mut s, "receiver-gain");
        }
        if !self.rig.sample_rates.is_empty() && theme::fold(ui, "View width", VIEW_WIDTH_TIP) {
            egui::ComboBox::from_id_salt("rate").width(ui.available_width().min(260.0)).selected_text(crate::ui::nodes::rate_label(&self.rig, self.rig.rate)).show_ui(ui, |ui| {
                for r in self.rig.sample_rates.clone() {
                    if ui.selectable_label((r - self.rig.rate).abs() < 1.0, crate::ui::nodes::rate_label(&self.rig, r)).clicked() {
                        self.rig.engine.send(Command::SetSampleRate { hz: r });
                        self.rig.dec.raised_from = None; // the user's choice stays
                    }
                }
            }).response.on_hover_text(VIEW_WIDTH_TIP).widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "View width (sample rate)"));
        }
        ui.add_space(8.0);
        theme::more(ui, "radio settings", |ui| {
            if theme::advanced() && !theme::fold(ui, "Radio settings", "Frequency correction, antenna, shortwave input and fixes for the radio's converter. Kept per kind of radio.") {
                return;
            }
            egui::Grid::new("receiver").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                if !self.rig.frequency_ranges.is_empty() {
                    ui.label("Tunes");
                    ui.label(sdr_core::describe_ranges(&self.rig.frequency_ranges))
                        .on_hover_text("Where this radio can tune (with the converter's shift). Other frequencies are refused with a message, and the radio is not retuned.");
                    ui.end_row();
                }
                if let Some(mut ppm) = s["ppm"].as_i64() {
                    let tip = "Crystal error in parts per million. If stations sit slightly off their known frequency, adjust until they line up. Drag sideways or click to type; most dongles need -5 to +5 ppm, cheap ones up to about 50.";
                    ui.label("Correction").on_hover_text(tip);
                    ui.horizontal(|ui| {
                        if ui.add(egui::DragValue::new(&mut ppm).range(-200..=200).suffix(" ppm")).on_hover_text(tip).changed() {
                            s["ppm"] = ppm.into();
                            changed = true;
                            hand_ppm = Some(ppm);
                        }
                        if ui.small_button("Calibrate…").on_hover_text("Measure the error against a known signal or a phone mast, and keep the correction for this dongle").clicked() {
                            self.rig.calibrate.open = true;
                        }
                    });
                    ui.end_row();
                }
                if let Some(ds) = s["direct_sampling"].as_u64() {
                    let tip = "Direct sampling receives HF (below ~14 MHz) without the tuner. Needs a dongle with an HF input, e.g. RTL-SDR Blog V3: use the Q input. Leave Off for VHF/UHF.";
                    ui.label("Shortwave").on_hover_text(tip);
                    let names = ["Off", "I input", "Q input (Blog V3)"];
                    egui::ComboBox::from_id_salt("ds").selected_text(names[ds.min(2) as usize]).show_ui(ui, |ui| {
                        for (i, n) in names.iter().enumerate() {
                            if ui.selectable_label(ds == i as u64, *n).clicked() && ds != i as u64 {
                                s["direct_sampling"] = i.into();
                                changed = true;
                            }
                        }
                    }).response.on_hover_text(tip).widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Shortwave"));
                    ui.end_row();
                }
                // Radios with several inputs (through SoapySDR) name them; pick the one the antenna is on.
                let antennas: Vec<String> = s["antennas"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect();
                if antennas.len() > 1 {
                    let tip = "Which of the radio's inputs to receive on: the socket your antenna is plugged into. The names are the radio driver's.";
                    let now = s["antenna"].as_str().unwrap_or("").to_string();
                    ui.label("Antenna").on_hover_text(tip);
                    egui::ComboBox::from_id_salt("antenna").selected_text(&now).show_ui(ui, |ui| {
                        for a in &antennas {
                            if ui.selectable_label(*a == now, a).clicked() && *a != now {
                                s["antenna"] = a.as_str().into();
                                changed = true;
                            }
                        }
                    }).response.on_hover_text(tip).widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Antenna"));
                    ui.end_row();
                }
                if let Some(mut on) = s["bias_tee"].as_bool() {
                    let tip = "Sends about 4.5 V (up to 180 mA) up the antenna cable to power an active antenna or LNA. Leave off for passive antennas: only feed a device built for it — a cable short, held a long time, can damage the regulator.";
                    ui.label("Antenna power").on_hover_text(tip);
                    if ui.checkbox(&mut on, "Bias tee").on_hover_text(tip).changed() {
                        s["bias_tee"] = on.into();
                        changed = true;
                    }
                    ui.end_row();
                }
                if let Some(mut on) = s["compression"].as_bool() {
                    let tip = "The SDR++ Server packs its samples with zstd before sending them: less network traffic (for a slow link or Wi-Fi), a little more work for both computers.";
                    ui.label("Network").on_hover_text(tip);
                    if ui.checkbox(&mut on, "Compressed samples").on_hover_text(tip).changed() {
                        s["compression"] = on.into();
                        changed = true;
                    }
                    ui.end_row();
                }
                if let Some(d) = s["decimation"].as_u64() {
                    ui.label("Corrections").on_hover_text("Fixes for what the radio's converter gets wrong. They work on every radio and are kept per kind of radio.");
                    ui.vertical(|ui| {
                        for (key, text, tip) in [
                            ("swap_iq", "Swap I/Q", "Swaps the I and Q samples, which mirrors the spectrum: for a sound card or a stream wired the other way round, where signals sit on the wrong side of the centre and sideband modes are reversed."),
                            ("dc_block", "Remove DC", "Removes the spike at the centre of the spectrum that the radio's own offset makes."),
                            ("iq_balance", "IQ balance", "Learns the gain and phase mismatch between I and Q and takes it out, so strong signals no longer show a weaker mirror image on the other side of the centre. Also removes DC."),
                        ] {
                            let mut on = s[key].as_bool().unwrap_or(false);
                            if ui.checkbox(&mut on, text).on_hover_text(tip).changed() {
                                s[key] = on.into();
                                changed = true;
                            }
                        }
                    });
                    ui.end_row();
                    let tip = "Narrows the view: the radio keeps its sample rate and the samples are filtered and thinned by this factor, for finer detail around the centre and less work for the decoders.";
                    ui.label("Decimation").on_hover_text(tip);
                    let name = |f: u64| if f == 1 { "Off".to_string() } else { format!("÷{f}  ({:.3} MS/s)", self.rig.rate * d as f64 / f as f64 / 1e6) };
                    egui::ComboBox::from_id_salt("decimation").selected_text(name(d)).show_ui(ui, |ui| {
                        for f in [1u64, 2, 4, 8, 16, 32, 64] {
                            if ui.selectable_label(f == d, name(f)).clicked() && f != d {
                                s["decimation"] = f.into();
                                changed = true;
                            }
                        }
                    }).response.on_hover_text(tip).widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Decimation"));
                    ui.end_row();
                    if let Some(mut ppm) = s["fine_ppm"].as_f64() {
                        let tip = "A fractional crystal correction in parts per million, on top of the radio's own whole-number one: for when a station sits a few hertz off even after calibrating. Any radio; same sign as Correction.";
                        ui.label("Fine correction").on_hover_text(tip);
                        if ui.add(egui::DragValue::new(&mut ppm).speed(0.01).range(-100.0..=100.0).fixed_decimals(2).suffix(" ppm")).on_hover_text(tip).changed() {
                            s["fine_ppm"] = ppm.into();
                            changed = true;
                        }
                        ui.end_row();
                    }
                    if let Some(hz) = s["offset_hz"].as_f64() {
                        let tip = "Offset tuning: the radio tunes this far above the centre and RustSDR shifts the samples back, so the spike every radio has at its own centre moves out of the way of a signal you watch there. 0 = off. Up to a quarter of the radio's sample rate.";
                        let quarter = (self.rig.rate * d as f64 / 4.0 / 1e3).floor();
                        let mut khz = hz / 1e3;
                        ui.label("Offset tuning").on_hover_text(tip);
                        if ui.add(egui::DragValue::new(&mut khz).speed(1.0).range(-quarter..=quarter).suffix(" kHz")).on_hover_text(tip).changed() {
                            s["offset_hz"] = (khz * 1e3).into();
                            changed = true;
                        }
                        ui.end_row();
                    }
                }
                // Null: the driver picks the filter from the rate; a number: the user's.
                if let Some(bw) = s.get("bandwidth_hz").map(|v| v.as_f64()) {
                    let tip = "The radio's own filter before its converter. Automatic follows the sample rate; a narrower one keeps a strong signal just outside the view from overloading it.";
                    ui.label("Filter").on_hover_text(tip);
                    ui.horizontal(|ui| {
                        let mut auto = bw.is_none();
                        if ui.checkbox(&mut auto, "Automatic").on_hover_text(tip).changed() {
                            s["bandwidth_hz"] = if auto { serde_json::Value::Null } else { (self.rig.rate.clamp(1.75e6, 8e6)).into() };
                            changed = true;
                        }
                        if let Some(hz) = bw {
                            let mut mhz = hz / 1e6;
                            if ui.add(egui::DragValue::new(&mut mhz).speed(0.05).range(0.2..=28.0).fixed_decimals(2).suffix(" MHz")).on_hover_text(tip).changed() {
                                s["bandwidth_hz"] = (mhz * 1e6).into();
                                changed = true;
                            }
                        }
                    });
                    ui.end_row();
                }
                if let Some(lo) = s["converter_hz"].as_f64() {
                    let tip = "A converter in front of the radio: an LNB on a satellite dish, or an up-converter for shortwave. Frequencies are then shown and typed as the real ones. QO-100: 9750 MHz LNB (needs an LNB power injector; the bias tee is too weak).";
                    static KINDS: std::sync::OnceLock<Vec<sdr_catalog::Converter>> = std::sync::OnceLock::new();
                    let kinds = KINDS.get_or_init(|| sdr_catalog::load_once("converters"));
                    ui.label("Converter").on_hover_text(tip);
                    ui.horizontal(|ui| {
                        let name = kinds.iter().find(|k| (k.hz - lo).abs() < 1.0).map_or("Custom", |k| k.name.as_str());
                        egui::ComboBox::from_id_salt("converter").selected_text(name).show_ui(ui, |ui| {
                            for k in kinds {
                                let (n, hz) = (k.name.as_str(), k.hz);
                                if ui.selectable_label((hz - lo).abs() < 1.0, n).clicked() {
                                    s["converter_hz"] = hz.into();
                                    changed = true;
                                }
                            }
                        }).response.on_hover_text(tip).widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Converter"));
                        let mut mhz = lo / 1e6;
                        if ui.add(egui::DragValue::new(&mut mhz).speed(1.0).range(-100_000.0..=100_000.0).suffix(" MHz")).on_hover_text("Real frequency minus the radio's frequency: the LNB's LO, or minus the up-converter's LO").changed() {
                            s["converter_hz"] = (mhz * 1e6).into();
                            changed = true;
                        }
                    });
                    ui.end_row();
                }
            });
            if let Some(t) = s["tuner"].as_str().filter(|t| !t.is_empty()) {
                ui.label(
                    egui::RichText::new(format!("Tuner chip: {t}"))
                        .small()
                        .color(theme::TEXT_FAINT),
                );
            }
        });
        if changed {
            self.rig.dev_settings = s.clone();
            self.rig.engine.send(Command::SetDeviceSettings(s));
        }
        if let Some(ppm) = hand_ppm {
            self.keep_correction(ppm, "set by hand".into());
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        // Right side first, so the key hints only get the space that is left and never overlap it.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.rig.rate > 0.0 && self.rig.device.is_some() {
                    let mut txt = format!("Centre {}  ·  {:.3} MS/s", fmt_hz(self.rig.center_hz), self.rig.rate / 1e6);
                    if theme::advanced() {
                        txt += &format!("  ·  {} per bin  ·  {:.1}× zoom", fmt_hz(self.rig.rate / self.rig.fft_size as f64), self.rig.rate / self.rig.view.span);
                    }
                    ui.label(RichText::new(txt).size(11.5).color(theme::TEXT_DIM)).on_hover_text("Centre: the frequency the hardware is tuned to (middle of the band).\nMS/s: sample rate, which sets the view width.\nPer bin: the finest detail the spectrum shows (Settings › Display › Resolution).\nZoom: how far in you are; double-click the spectrum to zoom out fully.");
                }
                let (_, lost, at) = self.rig.frames_lost;
                if lost > 0 && self.now - at < 10.0 {
                    ui.label(RichText::new(format!("{lost} dropped frames")).size(11.5).color(theme::WARN)).on_hover_text("The screen fell behind the radio (a busy computer, or the window was hidden), so some spectrum lines are missing from the waterfall. On the desktop the sound is not affected. A lower resolution (Settings › Display) or fewer open tools help. This goes away 10 s after the last one.");
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
                if self.rig.device.is_some() && self.rig.rate > 0.0 {
                    self.record_button(ui);
                }
                if self.rig.device.is_some() {
                    if ui.add(egui::Button::selectable(self.colours_shown(), "🎨  Colours")).on_hover_text("Show or hide the waterfall colour controls under the waterfall (Spectrum tab): colour gain to make weak signals stand out, and noise darkness").clicked() {
                        if self.prefs.advanced {
                            self.prefs.hide_colours = !self.prefs.hide_colours;
                        } else {
                            self.colours_open = !self.colours_open;
                        }
                        self.save_prefs();
                    }
                    let (label, tip) = if self.rig.paused { ("▶  Resume display", "Let the spectrum and waterfall move again (P)") } else { ("⏸  Pause display", "Freeze the spectrum and waterfall to study them; sound keeps playing (P)") };
                    if ui.add(egui::Button::selectable(self.rig.paused, label)).on_hover_text(tip).clicked() {
                        self.rig.paused = !self.rig.paused;
                    }
                }
                if !self.show_decoder && self.rig.channels.iter().any(|c| c.settings.mode == Mode::Cw) && ui.small_button("Show decoded text").on_hover_text("Bring back the panel with the decoded Morse text").clicked() {
                    self.show_decoder = true;
                }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let hints: &[(&str, &str, &str)] = if self.rig.device.is_some() {
                    &[
                        ("Click", "tune", "Click a signal in the spectrum or waterfall to tune the selected receiver to it. Clicking another receiver selects it."),
                        ("Drag", "move receiver · edges = bandwidth", "Drag a receiver's coloured band to move it; drag its edges to make the filter wider or narrower. Drag it to the left or right edge of the view to keep scrolling onto frequencies that are off-screen."),
                        ("Scroll", "zoom", "Scroll over the spectrum to zoom in and out around the mouse. Double-click to see the whole band again."),
                        ("Space + drag", "pan · ruler tunes", "Hold Space (or the right mouse button) and drag the spectrum to slide the view sideways when zoomed in. Hold Space and drag the frequency ruler at the bottom to tune the selected receiver to follow the pointer."),
                        ("Right-click", "marker", "Right-click the spectrum to put a marker there; its frequency and level are listed under the waterfall. Right-click a marker to remove it."),
                        (crate::ui::mark::MARK_KEY, "mark a signal", "Hold Option (Alt) and drag a box around a signal in the waterfall, even one that has already gone: the last minute of radio is kept. Then measure and look it up, or open it as a recording to listen and decode. P freezes the waterfall while you aim."),
                        ("⬅ ➡", "step", "Arrow keys tune the selected receiver down or up by one tuning step (Listen tab)."),
                        ("Space", "start/stop", "Tap Space to start or stop receiving."),
                        ("P", "pause display", "P freezes the spectrum and waterfall so you can study them; sound keeps playing."),
                        ("?", "help", "? or F1 opens the help with every shortcut."),
                    ]
                } else {
                    &[("?", "help", "? or F1 opens the help with every keyboard and mouse shortcut.")]
                };
                let font = egui::FontId::proportional(11.5);
                for (key, what, tip) in hints {
                    // Roughly how wide this hint is; drop the rest when it would not fit.
                    let w = ui.fonts_mut(|f| f.layout_no_wrap(format!(" {key}  {what}"), font.clone(), *theme::TEXT).size().x) + 22.0;
                    if w > ui.available_width() {
                        break;
                    }
                    ui.label(RichText::new(format!(" {key} ")).monospace().size(11.0).color(theme::TEXT).background_color(theme::RAISED)).on_hover_text(*tip);
                    ui.label(RichText::new(*what).size(11.5).color(theme::TEXT_DIM)).on_hover_text(*tip);
                    ui.add_space(6.0);
                }
            });
        });
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        // Pis appear and disappear on the network; look again now and then while choosing.
        if cfg!(not(target_arch = "wasm32")) && self.now - self.last_scan > 4.0 {
            self.last_scan = self.now;
            self.rig.engine.send(Command::ListDevices);
        }
        let width = 760.0f32.min(ui.available_width() - 32.0);
        let in_use = self.devices_in_use();
        let radios: Vec<DeviceInfo> = self
            .devices
            .iter()
            .filter(|d| !matches!(d.driver.as_str(), "file" | sdr_dev_demo::DRIVER))
            .cloned()
            .collect();
        let mut action: Option<Result<DeviceInfo, u8>> = None;
        let mut journey: Option<(Journey, Option<DeviceInfo>)> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.08).max(20.0));
                ui.label(RichText::new("RustSDR").size(40.0).strong().color(theme::TEXT));
                ui.add_space(4.0);
                ui.label(RichText::new("Explore the radio spectrum. Open a radio, or pick what you want to do.").size(16.0).color(theme::TEXT_DIM));
                ui.add_space(26.0);
            });
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("YOUR RADIOS").small().strong().color(theme::TEXT_DIM));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("🔄  Rescan").on_hover_text("Look for newly plugged-in devices").clicked() {
                                self.rig.engine.send(Command::ListDevices);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    theme::card().show(ui, |ui| {
                        ui.set_width(width - 26.0);
                        if radios.is_empty() {
                            ui.label(RichText::new("No radio found").strong().color(theme::TEXT));
                            ui.label(RichText::new("Plug in an RTL-SDR, HackRF or Mini SDR (MSi2500), then press Rescan. Meanwhile, try the demo below.").color(theme::TEXT_DIM));
                        }
                        #[cfg(target_arch = "wasm32")]
                        if ui.button("🔌  Connect a USB radio…").on_hover_text("Choose an RTL-SDR or HackRF plugged into this computer. Needs Chrome or Edge, and the page served over https or from localhost.").clicked() {
                            self.connect_usb(ui.ctx());
                        }
                        for (i, d) in radios.iter().enumerate() {
                            if i > 0 {
                                ui.separator();
                            }
                            let busy = in_use.contains(&d.id);
                            let tip = if busy { "This radio is already open in another tab. Switch to that tab to use it, or close it there first." } else { "Open this radio in this tab and start receiving." };
                            let row = theme::clickable(ui, egui::Frame::new().inner_margin(6), !busy, &format!("Open {}", d.label), |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(driver_icon(&d.driver)).size(22.0));
                                    ui.vertical(|ui| {
                                        // Leave room on the right for "Open ›" (or "Open in another tab").
                                        ui.set_max_width((ui.available_width() - 150.0).max(120.0));
                                        ui.add(egui::Label::new(RichText::new(&d.label).strong().color(theme::TEXT)).wrap());
                                        ui.add(egui::Label::new(RichText::new(driver_blurb(&d.driver)).small().color(theme::TEXT_DIM)).wrap());
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let (txt, col) = if busy { ("Open in another tab", theme::TEXT_FAINT) } else { ("Open  ›", theme::ACCENT) };
                                        ui.label(RichText::new(txt).strong().color(col));
                                    });
                                });
                            });
                            if row.on_hover_text(tip).clicked() {
                                action = Some(Ok(d.clone()));
                            }
                        }
                        ui.add_space(2.0);
                        if ui.small_button("🔍  Radio not listed or not working? Diagnose…").on_hover_text("Make a report on the connected USB radios, to send to the developers so a driver can be added").clicked() {
                            self.diagnose.open = true;
                        }
                    });
                    ui.add_space(22.0);
                    // The radio a journey opens: the first one free, else the demo.
                    let radio = radios.iter().find(|d| !in_use.contains(&d.id)).cloned();
                    let uses = radio.as_ref().map_or("Opens the demo radio when one is needed: no radio is plugged in".to_string(), |d| format!("Opens your {} when a radio is needed", d.label));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("I WANT TO…").small().strong().color(theme::TEXT_DIM));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(uses).small().color(theme::TEXT_FAINT));
                        });
                    });
                    ui.add_space(4.0);
                    let shown: Vec<_> = JOURNEYS.iter().filter(|j| cfg!(not(target_arch = "wasm32")) || !matches!(j.3, Journey::Drones)).collect();
                    for row in shown.chunks(3) {
                        ui.columns(3, |cols| {
                            for (ui, (icon, title, body, j)) in cols.iter_mut().zip(row) {
                                let needs = match j {
                                    Journey::Demo | Journey::Antenna | Journey::Drones => "No radio needed",
                                    _ => "",
                                };
                                let resp = theme::clickable(ui, theme::card(), true, title, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.set_height(86.0);
                                    // Columns justify text; descriptions read better ragged.
                                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(*icon).size(20.0));
                                            ui.label(RichText::new(*title).size(15.0).strong().color(theme::TEXT));
                                        });
                                        ui.add(egui::Label::new(RichText::new(*body).color(theme::TEXT_DIM)).wrap());
                                        if !needs.is_empty() {
                                            ui.label(RichText::new(needs).small().color(theme::ACCENT));
                                        }
                                    });
                                });
                                if resp.clicked() {
                                    journey = Some((*j, radio.clone()));
                                }
                            }
                        });
                        ui.add_space(6.0);
                    }
                    ui.add_space(14.0);
                    egui::CollapsingHeader::new(RichText::new("More ways to connect").color(theme::TEXT_DIM))
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new("For radios on another computer, streams from other programs, and files typed by path.").small().color(theme::TEXT_FAINT)).wrap());
                            ui.add_space(6.0);
                            if cfg!(not(target_arch = "wasm32")) {
                                ui.label(RichText::new("A radio on another computer").strong().color(theme::TEXT));
                                self.node_row(ui, "Raspberry Pi (rustsdr-node):");
                                if self.rtltcp_row(ui, "rtl_tcp, rsp_tcp, KiwiSDR or SDR++ Server:") {
                                    action = Some(Err(3));
                                }
                                ui.add_space(8.0);
                                ui.label(RichText::new("Another program or receiver").strong().color(theme::TEXT));
                                if self.rawiq_row(ui, "Raw IQ stream or sound card:") {
                                    action = Some(Err(4));
                                }
                                if let Some(d) = self.atsmini_row(ui, "ATS-Mini (USB serial + sound card):") {
                                    action = Some(Ok(d));
                                }
                                ui.add_space(8.0);
                            }
                            ui.label(RichText::new("A recording by its path").strong().color(theme::TEXT));
                            if self.path_row(ui, "Path:") {
                                action = Some(Err(2));
                            }
                        });
                });
            });
        });
        if let Some(a) = action {
            self.start_source(ui.ctx(), a);
        }
        if let Some((j, radio)) = journey {
            self.start_journey(ui.ctx(), j, radio);
        }
    }

    /// Starts a start-page journey: opens what it needs, and runs the rest once the radio's
    /// receiver appears ([`Self::finish_journey`]).
    fn start_journey(&mut self, ctx: &egui::Context, j: Journey, radio: Option<DeviceInfo>) {
        match j {
            Journey::Recording => self.pick_file(ctx),
            Journey::Demo => self.open_demo(),
            Journey::Antenna => self.go_to("vna"),
            Journey::Drones => self.drones.show = true,
            Journey::Listen | Journey::Aircraft | Journey::Decoder(_) | Journey::Identify => {
                match radio {
                    Some(d) => self.open_device(&d.driver, d.id),
                    None => self.open_demo(),
                }
                self.rig.journey_pending = Some(j);
            }
        }
    }

    fn finish_journey(&mut self, j: Journey) {
        match j {
            Journey::Aircraft => self.start_adsb(),
            Journey::Decoder(id) => {
                self.start_decoder(id);
                self.go_to("decoded");
            }
            Journey::Identify => self.go_to("identify"),
            _ => {}
        }
    }

    /// Opens what the start page or the new-source page picked: a radio, or 0 = choose a file,
    /// 1 = the demo, 2 = the typed path, 3 = the typed rtl_tcp address, 4 = the typed raw IQ stream.
    fn start_source(&mut self, ctx: &egui::Context, a: Result<DeviceInfo, u8>) {
        match a {
            Ok(d) => self.open_device(&d.driver, d.id),
            Err(0) => self.pick_file(ctx),
            Err(1) => self.open_demo(),
            Err(3) => {
                let id = self.net_addr.trim().to_string();
                self.open_device(net_driver(&id), id)
            }
            Err(4) => {
                let id = self.iq_in.trim().to_string();
                match sdr_dev_rawiq::DRIVERS.into_iter().find(|d| id.starts_with(&format!("{d}://"))) {
                    Some(d) => self.open_device(d, id),
                    None => self.toast("Start the address with iqtcp://, iqudp://, soundiq:// or loopback://", true),
                }
            }
            Err(_) => self.open_file(self.path.trim().to_string()),
        }
    }

    /// The typed-path row; true when Open (or Enter) was pressed.
    fn path_row(&mut self, ui: &mut egui::Ui, label: &str) -> bool {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(theme::TEXT_DIM));
            let edit = ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(ui.available_width() - 70.0).hint_text("capture.cu8?rate=2048000&freq=100e6")).on_hover_text("Path to an IQ file on this computer. If the file does not say its sample rate and frequency, add them: ?rate=2048000&freq=100e6. Press Enter to open.");
            ui.button("Open").on_hover_text("Open the file typed on the left").clicked() || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        })
        .inner
    }

    /// The rtl_tcp address row; true when Connect (or Enter) was pressed.
    fn rtltcp_row(&mut self, ui: &mut egui::Ui, label: &str) -> bool {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(theme::TEXT_DIM));
            let edit = ui.add(egui::TextEdit::singleline(&mut self.net_addr).desired_width(ui.available_width() - 80.0).hint_text("host:1234")).on_hover_text("Address of a radio another computer shares, e.g. 192.168.1.20:1234. Press Enter to connect.\n• host:port: rtl_tcp or rustsdr rtl-tcp\n• rsptcp://host:port: an SDRplay RSP shared with rsp_tcp -E\n• kiwi://host:port: a KiwiSDR (port 8073), one of its channels as IQ, about 12 kHz wide\n• sdrpp://host:port: SDR++ started with --server (port 5259); its gain and radio are set on that computer");
            ui.add_enabled(!self.net_addr.trim().is_empty(), egui::Button::new("Connect")).on_hover_text("Connect to the server and use its radio like a local one").on_disabled_hover_text("Type the server's address on the left first").clicked() || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        })
        .inner
            | self.kiwi_password_row(ui)
    }

    /// Under a `kiwi://` address: the password for a Kiwi that wants one, kept with the secrets
    /// per Kiwi; true when Enter was pressed in it.
    fn kiwi_password_row(&mut self, ui: &mut egui::Ui) -> bool {
        let id = self.net_addr.trim();
        if net_driver(id) != "kiwi" {
            return false;
        }
        let key = kiwi_secret(id);
        let mut pass = self.ai_keys.get(&key).cloned().unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(RichText::new("KiwiSDR password:").color(theme::TEXT_DIM));
            let edit = theme::named(ui.add(egui::TextEdit::singleline(&mut pass).password(true).desired_width(180.0).hint_text("only if it asks for one")), "KiwiSDR password")
                .on_hover_text("For a KiwiSDR that wants a password (public ones do not). Kept with the other secrets on this computer, for this address only.");
            if edit.changed() {
                if pass.is_empty() {
                    self.ai_keys.remove(&key);
                } else {
                    self.ai_keys.insert(key, pass);
                }
                if self.save_secrets().is_err() {
                    self.error("Could not save the KiwiSDR password");
                }
            }
            edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
        })
        .inner
    }

    /// The raw IQ stream row; true when Open (or Enter) was pressed.
    fn rawiq_row(&mut self, ui: &mut egui::Ui, label: &str) -> bool {
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(theme::TEXT_DIM));
            let edit = ui.add(egui::TextEdit::singleline(&mut self.iq_in).desired_width(ui.available_width() - 70.0).hint_text("iqtcp://host:5000?fmt=cs16&rate=2048000&freq=100e6")).on_hover_ui(|ui| {
                ui.label("Raw IQ samples from another program, as a radio. Nothing connects or listens until you press Open, and only where you type:\n• iqtcp://HOST:PORT connects to a program that sends IQ over TCP\n• iqudp://HOST:PORT listens for IQ datagrams on that address (127.0.0.1: from this computer only)\n• soundiq://NAME takes a sound input as IQ, left = I, right = Q (no name: the default input)\n• loopback://NAME takes a receiver's IQ that this window sends as a loopback (Radio tab, Share)\nAdd ?fmt=cu8, cs8, cs16 or cf32 (default cu8), &rate= the stream's sample rate (needed for TCP and UDP) and &freq= its centre frequency.");
                #[cfg(not(target_arch = "wasm32"))]
                ui.label(format!("Sound inputs: {}", sdr_audio::inputs().join(", ")));
            });
            ui.add_enabled(!self.iq_in.trim().is_empty(), egui::Button::new("Open")).on_hover_text("Open the stream typed on the left").on_disabled_hover_text("Type the stream's address on the left first").clicked() || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
        })
        .inner
    }

    /// The page of a source added with ➕ Add source, laid out like the start page: the radios
    /// first, then the common ways in as cards, the rare ones under More ways to connect.
    fn new_source_page(&mut self, ui: &mut egui::Ui) {
        if cfg!(not(target_arch = "wasm32")) && self.now - self.last_scan > 4.0 {
            self.last_scan = self.now;
            self.rig.engine.send(Command::ListDevices);
        }
        let width = 760.0f32.min(ui.available_width() - 32.0);
        // The other sources: (index, title, device id).
        let others: Vec<(usize, String, Option<String>)> = (0..self.rigs.len())
            .filter(|&i| i != self.active)
            .filter_map(|i| self.rigs[i].as_ref().map(|r| (i, r.title(), r.device.as_ref().map(|d| d.id.clone()))))
            .collect();
        let radios: Vec<DeviceInfo> = self
            .devices
            .iter()
            .filter(|d| !matches!(d.driver.as_str(), "file" | sdr_dev_demo::DRIVER))
            .cloned()
            .collect();
        let (mut action, mut show, mut cancel): (Option<Result<DeviceInfo, u8>>, Option<usize>, bool) = (None, None, false);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.add_space(24.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Add a source").size(26.0).strong().color(theme::TEXT));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Cancel").on_hover_text("Go back without adding a source").clicked() {
                                cancel = true;
                            }
                        });
                    });
                    ui.label(RichText::new("Open another radio or recording. Every source keeps receiving in the background.").color(theme::TEXT_DIM))
                        .on_hover_text("Record aircraft on one radio while you listen to FM on a second, or compare two antennas. Switch between sources on the Sources tab.");
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("YOUR RADIOS").small().strong().color(theme::TEXT_DIM));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("🔄  Rescan").on_hover_text("Look for newly plugged-in devices").clicked() {
                                self.rig.engine.send(Command::ListDevices);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    theme::card().show(ui, |ui| {
                        ui.set_width(width - 26.0);
                        if radios.is_empty() {
                            ui.label(RichText::new("No radio found").strong().color(theme::TEXT));
                            ui.label(RichText::new("Plug in an RTL-SDR, HackRF or Mini SDR, directly or through a powered hub. It appears here by itself.").color(theme::TEXT_DIM));
                        }
                        #[cfg(target_arch = "wasm32")]
                        if ui.button("🔌  Connect a USB radio…").on_hover_text("Choose an RTL-SDR or HackRF plugged into this computer. Needs Chrome or Edge, and the page served over https or from localhost.").clicked() {
                            self.connect_usb(ui.ctx());
                        }
                        for (i, d) in radios.iter().enumerate() {
                            if i > 0 {
                                ui.separator();
                            }
                            let busy = others.iter().find(|o| o.2.as_deref() == Some(d.id.as_str()));
                            let tip = if busy.is_some() { "This radio is already open in another source: go there." } else { "Open this radio in this source and start receiving." };
                            let row = theme::clickable(ui, egui::Frame::new().inner_margin(6), true, &format!("Open {}", d.label), |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(driver_icon(&d.driver)).size(22.0));
                                    ui.vertical(|ui| {
                                        ui.set_max_width((ui.available_width() - 150.0).max(120.0));
                                        ui.add(egui::Label::new(RichText::new(&d.label).strong().color(theme::TEXT)).wrap());
                                        ui.add(egui::Label::new(RichText::new(driver_blurb(&d.driver)).small().color(theme::TEXT_DIM)).wrap());
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let txt = if busy.is_some() { "Already open · show it  ›" } else { "Open  ›" };
                                        ui.label(RichText::new(txt).strong().color(theme::ACCENT));
                                    });
                                });
                            });
                            if row.on_hover_text(tip).clicked() {
                                match busy {
                                    Some(o) => show = Some(o.0),
                                    None => action = Some(Ok(d.clone())),
                                }
                            }
                        }
                        ui.add_space(2.0);
                        if ui.small_button("🔍  Radio not listed or not working? Diagnose…").on_hover_text("Make a report on the connected USB radios, to send to the developers so a driver can be added").clicked() {
                            self.diagnose.open = true;
                        }
                    });
                    ui.add_space(22.0);
                    ui.label(RichText::new("OR").small().strong().color(theme::TEXT_DIM));
                    ui.add_space(4.0);
                    // (icon, title, one line, button name, what it opens)
                    let mut cards: Vec<(&str, &str, &str, &str, u8)> = vec![
                        ("📁", "Play a recording", "An IQ file from RustSDR, SDR++, gqrx or rtl_sdr; or drop one here.", "Choose a file…", 0),
                        ("✨", "The demo radio", "A virtual radio with FM, aircraft, ships and more.", "Open the demo", 1),
                    ];
                    if cfg!(not(target_arch = "wasm32")) {
                        cards.push(("🔭", "Watch for drones", "Drones' Remote ID, heard by this computer's Bluetooth.", "Drones…", 5));
                    }
                    let n = cards.len();
                    ui.columns(n, |cols| {
                        for (ui, (icon, title, body, name, what)) in cols.iter_mut().zip(&cards) {
                            let tip = match what {
                                0 => format!("Choose an IQ file (.wav, .cu8, .cs8, .cs16, .cf32). It plays like a live radio, so every decoder works on it. ({})", crate::ui::settings::cmd("O")),
                                1 => "Good for learning the controls; it can stay open next to a real radio.".to_string(),
                                _ => "No radio needed: watch for drones' Remote ID broadcasts nearby.".to_string(),
                            };
                            let resp = theme::clickable(ui, theme::card(), true, name, |ui| {
                                ui.set_width(ui.available_width());
                                ui.set_height(70.0);
                                ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(*icon).size(20.0));
                                        ui.label(RichText::new(*title).size(15.0).strong().color(theme::TEXT));
                                    });
                                    ui.add(egui::Label::new(RichText::new(*body).color(theme::TEXT_DIM)).wrap());
                                });
                            });
                            if resp.on_hover_text(tip).clicked() {
                                match what {
                                    5 => self.drones.show = true,
                                    w => action = Some(Err(*w)),
                                }
                            }
                        }
                    });
                    ui.add_space(14.0);
                    egui::CollapsingHeader::new(RichText::new("More ways to connect").color(theme::TEXT_DIM))
                        .default_open(theme::advanced())
                        .show(ui, |ui| {
                            ui.label(RichText::new("Radios on another computer, streams from other programs, and files typed by path.").small().color(theme::TEXT_FAINT));
                            ui.add_space(6.0);
                            if cfg!(not(target_arch = "wasm32")) {
                                ui.label(RichText::new("A radio on another computer").strong().color(theme::TEXT));
                                self.node_row(ui, "Raspberry Pi (rustsdr-node):");
                                if self.rtltcp_row(ui, "rtl_tcp, rsp_tcp, KiwiSDR or SDR++ Server:") {
                                    action = Some(Err(3));
                                }
                                ui.add_space(8.0);
                                ui.label(RichText::new("Another program or receiver").strong().color(theme::TEXT));
                                if self.rawiq_row(ui, "Raw IQ stream or sound card:") {
                                    action = Some(Err(4));
                                }
                                if let Some(d) = self.atsmini_row(ui, "ATS-Mini (USB serial + sound card):") {
                                    action = Some(Ok(d));
                                }
                                ui.add_space(8.0);
                            }
                            ui.label(RichText::new("A recording by its path").strong().color(theme::TEXT));
                            if self.path_row(ui, "Path:") {
                                action = Some(Err(2));
                            }
                        });
                });
            });
        });
        let me = self.active;
        if let Some(a) = action {
            self.start_source(ui.ctx(), a);
        } else if let Some(i) = show {
            // Go to the source that has the radio and drop this empty one.
            self.switch_to(i);
            self.close_rig(me);
        } else if cancel {
            self.close_rig(me);
        }
    }

    /// Device ids open in any tab.
    fn devices_in_use(&self) -> Vec<String> {
        self.rigs
            .iter()
            .flatten()
            .chain([&self.rig])
            .filter_map(|r| r.device.as_ref().map(|d| d.id.clone()))
            .collect()
    }

    pub(crate) fn switch_to(&mut self, i: usize) {
        if i == self.active || i >= self.rigs.len() {
            return;
        }
        let next = self.rigs[i].take().expect("inactive tabs hold their rig");
        self.rigs[self.active] = Some(std::mem::replace(&mut self.rig, next));
        self.active = i;
    }

    pub(crate) fn add_rig(&mut self) {
        let mut rig = Rig::new(&self.files, &self.ctx);
        rig.engine.send(Command::SetSpectrumOptions(self.prefs.spec.fft));
        if let Some(m) = &self.prefs.monitor {
            rig.sweep.mon = m.clone();
        }
        self.rigs.push(Some(rig));
        self.switch_to(self.rigs.len() - 1);
        // The new tab opens on its Add a source page.
        self.tabs.active = None;
    }

    /// Close a tab, which stops its engine and releases its device. The last tab goes back to the welcome screen.
    fn close_rig(&mut self, i: usize) {
        if self.rigs.len() == 1 {
            self.free_marked(self.rig.device.clone());
            self.rig.engine.send(Command::CloseDevice);
            return;
        }
        if i == self.active {
            self.switch_to(if i > 0 { i - 1 } else { 1 });
        }
        self.free_marked(self.rigs[i].as_ref().and_then(|r| r.device.clone()));
        self.rigs.remove(i);
        self.schedule.tab_closed(i);
        if self.active > i {
            self.active -= 1;
        }
    }

    /// A recording opened from a marked box lives only in memory: closing its tab frees it.
    fn free_marked(&self, dev: Option<sdr_core::DeviceInfo>) {
        if let Some(d) = dev.filter(|d| d.driver == "file" && d.id.starts_with(crate::ui::mark::MARKED)) {
            self.files.remove(d.id.split('?').next().unwrap_or_default());
        }
    }

    /// The rig of source tab `t`, in front or not.
    pub(crate) fn tab_rig_mut(&mut self, t: usize) -> Option<&mut Rig> {
        if t == self.active { Some(&mut self.rig) } else { self.rigs.get_mut(t)?.as_mut() }
    }

    /// Runs `f` with source tab `t` as `self.rig` (put in front for the call if it is not).
    pub(crate) fn on_tab<R>(&mut self, t: usize, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if t == self.active {
            return Some(f(self));
        }
        let mut r = self.rigs.get_mut(t)?.take()?;
        std::mem::swap(&mut self.rig, &mut r);
        let was = std::mem::replace(&mut self.in_background, true);
        let out = f(self);
        self.in_background = was;
        std::mem::swap(&mut self.rig, &mut r);
        self.rigs[t] = Some(r);
        Some(out)
    }

    /// Events from the tabs in the background: they keep running (and playing) while hidden.
    fn poll_background(&mut self, dt: f64) {
        for i in 0..self.rigs.len() {
            let Some(mut r) = self.rigs[i].take() else {
                continue;
            };
            std::mem::swap(&mut self.rig, &mut r);
            self.in_background = true;
            for ev in self.rig.engine.poll(dt) {
                self.apply(ev);
            }
            // Monitors and scans keep going too (none of these draws): logs, alerts, and a
            // finished scan handing the radio back.
            self.activity_frame();
            self.sweep_poll();
            self.dvbt_poll();
            self.dab_poll();
            self.cells_poll();
            self.fpv_poll();
            self.dvscan_poll();
            self.band_scans_poll();
            // Trunk following goes on in every tab: its timeouts end calls and tune queued grants.
            self.trunk_tick();
            self.in_background = false;
            std::mem::swap(&mut self.rig, &mut r);
            self.rigs[i] = Some(r);
        }
    }

    /// The left rail: the one job you are doing. Picking one replaces the whole main area.
    fn rail(&mut self, ui: &mut egui::Ui) {
        let front = self.tabs.active;
        // Exactly one item is lit: the job of the view in front.
        let job = front.and_then(crate::ui::winctl::job_of);
        let item = |ui: &mut egui::Ui, on: bool, label: &str, tip: &str| {
            ui.add(egui::Button::selectable(on, RichText::new(label).size(14.0)).min_size(Vec2::new(ui.available_width(), 32.0)))
                .on_hover_text(tip)
                .clicked()
        };
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        if item(ui, front.is_none() || job.is_none(), "📻 Listen", "The spectrum and waterfall, with tuning and sound beside them.") {
            self.tabs.active = None;
        }
        if item(ui, job == Some("decode"), "🔍 Decode", "Turn signals into data: pick a decoder; what it decodes fills the page. One decoder runs at a time.") && job != Some("decode") {
            self.go_to(if self.rig.dec.running.is_some() { "decoded" } else { "decode" });
        }
        for (key, label, tip) in [
            ("identify", "🔬 Identify", "What is this signal? Measure it, see its likely matches, ask the AI, or browse the signal database."),
            ("sweep", "🛡 Survey", "What is around you: sweep a room, compare with a place's normal, watch a band (or Bluetooth and Wi-Fi), and what this computer gives off."),
            ("aircraft", "🗺 Map", "Where things are: aircraft, ships, stations, balloons, drones and your GPS fix, or the satellites and their passes."),
            ("tools", "🛠 Tools", "Level meter, antenna analyser, transcript, schedule, sky map and more, each on a page of its own."),
        ] {
            if item(ui, job == Some(key), label, tip) {
                self.go_to(key);
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(8.0);
            if item(ui, job == Some("settings"), "⚙ Settings", "Settings: sound, display, location, data folders and more") {
                self.go_to("settings");
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let w = (ui.available_width() - 2.0) / 2.0;
                for (adv, name, tip) in [(false, "Simple", "The main controls, with the rest a click away"), (true, "Advanced", "Every tool and setting in view")] {
                    if ui.add(egui::Button::selectable(self.prefs.advanced == adv, RichText::new(name).small()).min_size(Vec2::new(w, 22.0))).on_hover_text(tip).clicked() {
                        self.prefs.advanced = adv;
                    }
                }
            });
        });
    }

    /// Listen's tabs at the top of the side panel: equal tabs, icon over name, that fit one row at
    /// any panel width. Station shows for broadcast FM, Receivers in Advanced mode. Screen readers
    /// get the full name.
    fn radio_tabs(&mut self, ui: &mut egui::Ui) {
        use crate::ui::settings::SideTab;
        let wfm = self.selected_channel().is_some_and(|c| c.settings.mode == Mode::Wfm);
        let tabs = [
            (SideTab::Tune, "📻", "Tune", "📻 Tune", "How to receive: mode, filter width and tuning step for the selected receiver."),
            (SideTab::Sound, "🔊", "Sound", "🔊 Sound", "What you hear: volume, squelch and cleaning up noise."),
            (SideTab::Station, "📰", "Station", "📰 Station", "The station you hear: its name and programme, the station list, traffic messages."),
            (SideTab::Receivers, "🎧", "Receivers", "🎧 Receivers (VFO)", "The receivers on this source (other radio apps call them VFOs): select, add, remove, transcribe."),
        ];
        let shows = |t: SideTab| match t {
            SideTab::Station => wfm,
            SideTab::Receivers => self.prefs.advanced,
            _ => true,
        };
        if !shows(self.side_tab) {
            self.side_tab = SideTab::Tune;
        }
        let n = tabs.iter().filter(|t| shows(t.0)).count() as f32;
        let gap = 4.0;
        let w = ((ui.available_width() - gap * (n - 1.0)) / n).max(40.0);
        let order = self.prefs.window.side_order(tabs.len());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for &i in order.iter().filter(|&&i| shows(tabs[i].0)) {
                let (tab, icon, name, full, tip) = tabs[i];
                let on = self.side_tab == tab;
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 44.0), egui::Sense::click_and_drag());
                // Drag a tab onto another to swap them (Settings › Window resets the order).
                if resp.drag_started() {
                    egui::DragAndDrop::set_payload(ui.ctx(), i);
                }
                if let Some(from) = resp.dnd_release_payload::<usize>() {
                    let mut o = order.clone();
                    if let (Some(a), Some(b)) = (o.iter().position(|&x| x == *from), o.iter().position(|&x| x == i)) {
                        o.swap(a, b);
                    }
                    self.prefs.window.side_order = o;
                }
                if resp.dnd_hover_payload::<usize>().is_some() {
                    ui.painter().rect_stroke(rect, 0.0, egui::Stroke::new(1.5, theme::ACCENT), egui::StrokeKind::Inside);
                }
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, full));
                let fill = if on {
                    ui.visuals().selection.bg_fill
                } else if resp.hovered() {
                    *theme::HOVER
                } else {
                    egui::Color32::TRANSPARENT
                };
                let p = ui.painter_at(rect);
                p.rect_filled(rect, 0.0, fill);
                let col = if on || resp.hovered() { *theme::TEXT } else { *theme::TEXT_DIM };
                p.text(rect.center_top() + Vec2::new(0.0, 6.0), egui::Align2::CENTER_TOP, icon, egui::FontId::proportional(16.0), col);
                p.text(rect.center_bottom() - Vec2::new(0.0, 5.0), egui::Align2::CENTER_BOTTOM, name, egui::FontId::proportional(11.5), col);
                if resp.on_hover_text(tip).clicked() {
                    self.side_tab = tab;
                }
            }
        });
        ui.add_space(8.0);
    }

    /// Top of the Radio tab: switch to another open source (or add one) without going to Sources.
    fn source_picker(&mut self, ui: &mut egui::Ui) {
        let titles: Vec<String> = (0..self.rigs.len())
            .map(|i| if i == self.active { self.rig.title() } else { self.rigs[i].as_ref().map_or_else(String::new, Rig::title) })
            .collect();
        let mut pick = None;
        if !theme::fold(ui, "Source", "The radio or recording these settings belong to.") {
            return;
        }
        egui::ComboBox::from_id_salt("source-pick")
            .width(ui.available_width())
            .selected_text(&titles[self.active])
            .show_ui(ui, |ui| {
                for (i, t) in titles.iter().enumerate() {
                    if ui.selectable_label(i == self.active, t).clicked() {
                        pick = Some(i);
                    }
                }
                ui.separator();
                if ui.selectable_label(false, "➕  Add source…").clicked() {
                    pick = Some(usize::MAX);
                }
            })
            .response
            .on_hover_text("The radio or recording these settings belong to. Pick another open source to switch to it; all of them keep receiving in the background.")
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Source"));
        match pick {
            Some(usize::MAX) => self.add_rig(),
            Some(i) => self.switch_to(i),
            None => {}
        }
        ui.add_space(6.0);
    }

    /// The Sources tab: every open radio or recording, one row each, and Add source.
    pub(crate) fn sources_section(&mut self, ui: &mut egui::Ui) {
        if ui
            .add(theme::primary("➕  Add source", false))
            .on_hover_text(format!("Open another device or recording and use it at the same time. ({})", crate::ui::settings::cmd("T")))
            .clicked()
        {
            self.add_rig();
        }
        if !theme::fold(ui, "Open sources", "Each source is a separate radio or recording. All of them keep receiving and playing in the background; click one to show it, 🗑 closes it.") {
            return;
        }
        ui.vertical(|ui| {
            let mut action = None;
            for i in 0..self.rigs.len() {
                let rig = if i == self.active {
                    &self.rig
                } else {
                    self.rigs[i].as_ref().expect("inactive tab")
                };
                let playing = rig.running && rig.device.is_some();
                let color = theme::VFO_COLORS[i % theme::VFO_COLORS.len()];
                let sel = i == self.active;
                let frame = egui::Frame::new()
                    .fill(if sel { *theme::HOVER } else { *theme::RAISED })
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .stroke(if sel { Stroke::new(1.0, color) } else { Stroke::NONE });
                // Sense on the scope (registered before its contents) so the 🗑 button inside stays clickable.
                let r = ui
                    .scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                        frame.show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            // 🗑 first (right edge), then the title shortened with … into what is left.
                            let row = Vec2::new(ui.available_width(), ui.spacing().interact_size.y);
                            ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if theme::named(
                                    trash(ui).on_hover_text("Close this source: stops it and releases the device. Closing the last one goes back to the start page."),
                                    "Close source",
                                )
                                .clicked()
                                {
                                    action = Some((i, true));
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    if let Some((col, tip)) = crate::ui::nodes::health(rig) {
                                        let (dot, resp) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                                        ui.painter().circle_filled(dot.center(), 4.0, col);
                                        resp.on_hover_text(tip);
                                    }
                                    ui.label(RichText::new(if playing { "🔊" } else { "🔇" }).color(if playing { color } else { *theme::TEXT_DIM }));
                                    ui.add(egui::Label::new(RichText::new(rig.title()).color(if sel { theme::TEXT } else { theme::TEXT_DIM })).truncate());
                                });
                            });
                        })
                    })
                    .response
                    .on_hover_text("Click to show this source. 🔊 means it is playing.");
                if r.clicked() && action.is_none() {
                    action = Some((i, false));
                }
                ui.add_space(4.0);
            }
            match action {
                Some((i, true)) => self.close_rig(i),
                Some((i, false)) => self.switch_to(i),
                None => {}
            }
        });
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_help;
        egui::Window::new("How RustSDR works").open(&mut open).collapsible(false).resizable(false).default_width(540.0).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.label(RichText::new("Settings are saved automatically; change or reset them under ☰ › Settings. Every key below can be changed in Settings › Window.").color(theme::TEXT_DIM));
            ui.separator();
            ui.label(RichText::new("The screen").strong());
            ui.label("The top half is the spectrum: signal strength (up) across frequency (left to right). The bottom half is the waterfall: the same picture scrolling down over time, so you can spot signals that come and go.");
            ui.add_space(6.0);
            ui.label(RichText::new("Receivers").strong());
            ui.label("A receiver (other radio apps call it a VFO) is a listening point you place on a signal; the coloured band shows what it hears. Click a signal to tune to it, drag the band to move it, and drag its edges to change the bandwidth. Add more receivers to listen to several signals at once.");
            ui.add_space(6.0);
            ui.label(RichText::new("Modes").strong());
            egui::Grid::new("help_modes").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                for m in Mode::ALL {
                    let (l, d, ..) = mode_info(m);
                    ui.label(RichText::new(l).strong());
                    ui.label(d);
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Keyboard and mouse").strong());
            egui::Grid::new("help_keys").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                for (k, d) in [
                    ("Space (tap)", "Start / stop"),
                    ("⬅ / ➡", "Tune down / up by one step"),
                    ("⬆ / ⬇  or  + / −", "Zoom in / out"),
                    ("Scroll on the spectrum", "Zoom around the mouse"),
                    ("Space + drag  or  right-drag", "Pan the view"),
                    ("Double-click the spectrum", "Zoom out to the whole view"),
                    ("Drag the frequency ruler up / down", "Share the space between spectrum and waterfall"),
                    ("Space + drag on the ruler", "Tune the selected receiver along it"),
                    (crate::ui::mark::MARK_KEY, "Box a signal in the waterfall (last minute kept): look it up or open it as a recording"),
                    ("Scroll on a digit", "Change that digit of the frequency"),
                    ("Click the signal meter", "Set the squelch level"),
                    ("M", "Mute / unmute"),
                    ("C", "Channel picker (airband, marine, PMR…)"),
                    ("0–9 / Enter", "Type a frequency: 433.92, 7074k, 1.09G"),
                    ("? or F1", "This help"),
                ] {
                    ui.label(RichText::new(k).monospace());
                    ui.label(d);
                    ui.end_row();
                }
            });
        });
        self.show_help = open;
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|t| t.until > self.now);
        if self.toasts.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -40.0))
            .show(ctx, |ui| {
                for t in &self.toasts {
                    egui::Frame::new()
                        .fill(*theme::RAISED)
                        .stroke(Stroke::new(
                            1.0,
                            if t.error { theme::BAD } else { theme::BORDER },
                        ))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(420.0);
                            ui.label(
                                RichText::new(format!(
                                    "{}  {}",
                                    if t.error { "⚠" } else { "✔" },
                                    t.text
                                ))
                                .color(if t.error {
                                    theme::BAD
                                } else {
                                    theme::TEXT
                                }),
                            );
                        });
                    ui.add_space(6.0);
                }
            });
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

/// This window's instance name (`sdr-app --instance NAME`), as JS8Call's `--rig-name`: a named
/// instance keeps its own settings folder, so two instances (two radios, two setups) do not share one.
pub static INSTANCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// An instance name becomes part of a folder name: letters, digits, `-` and `_`, up to 32.
pub fn instance_name_ok(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Per-user config folder for RustSDR (settings, map tile cache); `rustsdr-NAME` for a named instance.
pub(crate) fn config_dir() -> Option<std::path::PathBuf> {
    let home = std::env::home_dir()?;
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(Into::into).unwrap_or(home)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(Into::into)
            .unwrap_or(home.join(".config"))
    };
    Some(base.join(INSTANCE.get().map_or_else(|| "rustsdr".to_string(), |n| format!("rustsdr-{n}"))))
}

#[cfg(not(target_arch = "wasm32"))]
/// `path` with `.tmp` added (settings.json.tmp).
pub(crate) fn tmp_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".tmp");
    p.into()
}

/// Default days of tyre-sensor sightings to keep for the follower warning.
fn default_follower_days() -> u32 {
    90
}

/// Settings kept between runs: the sound output and, per kind of radio, how it was last used.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Prefs {
    audio_output: Option<String>,
    /// Follow RDS alternative frequencies when the signal falls below this many dB above the noise
    /// (`None`: off).
    pub(crate) af_fade_db: Option<f32>,
    /// Waterfall colours with automatic brightness: how many dB lower the hottest colour starts
    /// (weak signals look brighter), and how far the dark end moves up (hides noise) or down.
    pub(crate) colour_gain_db: f32,
    pub(crate) noise_shift_db: f32,
    /// Keep the last minute of raw radio, to mark a signal after it has gone (Option-drag). Off by
    /// default: it costs work on the radio's thread for every block.
    pub(crate) keep_iq: bool,
    /// Send the Position tab's estimate to MQTT and assistants (off: it stays local).
    pub(crate) share_position: bool,
    /// Broadcast each radiosonde fix as a Chasemapper/horus_udp PAYLOAD_SUMMARY on UDP 55672 (off:
    /// no network output), for sonde-chase software on this machine or the LAN.
    pub(crate) chasemapper: bool,
    /// The one-time notice before the first BeaconDB lookup was accepted.
    pub(crate) beacondb_noticed: bool,
    /// The one-time notice before the first SondeHub nearby-sondes request was accepted.
    pub(crate) sondehub_noticed: bool,
    /// Radiosondes heard per 10 kHz channel (kHz → weight, Unix time of the last), fading with a
    /// 14-day half-life: the sonde scan stays longer where they usually are.
    pub(crate) sonde_busy: std::collections::BTreeMap<u32, (f64, f64)>,
    /// Hide the colour controls under the waterfall (🎨 Colours in the status bar).
    pub(crate) hide_colours: bool,
    /// Spectrum: keep each frequency's highest level (a second line), and average this many
    /// frames into the main line (0 or 1 = off).
    pub(crate) peak_hold: bool,
    /// Spectrum: leave out the repeater callsigns over the waterfall.
    pub(crate) hide_repeaters: bool,
    /// Spectrum: leave out the user's saved channels.
    pub(crate) hide_saved_channels: bool,
    /// Spectrum: the band plan drawn along its bottom (a name from `ui::overlays::plans`).
    pub(crate) band_plan: Option<String>,
    pub(crate) averaging: u8,
    /// Spectrum and waterfall display options (Settings › Display).
    pub(crate) spec: crate::ui::spectrum_opts::SpectrumPrefs,
    /// Clicking the spectrum recentres the view on the new frequency.
    pub(crate) click_centres: bool,
    /// Clicks snap to the tuning step instead of the exact mouse position.
    pub(crate) snap_clicks: bool,
    /// Play the raw analog demod while a data-only decoder (ADS-B, pager, FT8…) runs. Off by
    /// default so those modes don't hiss; voice/broadcast decoders always replace the analog sound.
    pub(crate) hear_data_audio: bool,
    /// Advanced mode: every tool and setting in view. Off (Simple), the rail keeps the tools under
    /// More tools and panels show their main controls, with the rest a click away.
    pub(crate) advanced: bool,
    radios: std::collections::HashMap<String, RadioPrefs>,
    /// Frequency correction per dongle ("driver:id"), applied whenever that dongle opens.
    pub(crate) calibrations: std::collections::HashMap<String, crate::ui::calibrate::Calibration>,
    /// Dongles already offered a calibration when first opened, so the offer comes once.
    pub(crate) calibrate_offered: std::collections::BTreeSet<String>,
    /// Trunked systems' channel tables (channel number → downlink Hz), by system key.
    pub(crate) trunk_tables: std::collections::BTreeMap<String, std::collections::BTreeMap<u16, f64>>,
    pub(crate) ai: sdr_ai::Config,
    /// Where the user is (lat, lon), for satellite passes and Doppler.
    pub(crate) location: Option<(f64, f64)>,
    /// Antenna rotator: off until switched on in the Sky tab.
    pub(crate) rotator: crate::ui::sky::RotatorPrefs,
    /// Satellites (NORAD numbers) with a pass alarm.
    pub(crate) sat_alarms: Vec<u64>,
    /// Background decoding jobs.
    pub(crate) schedule: Vec<crate::ui::schedule::Job>,
    /// rustsdr-node addresses typed on the start page (mDNS finds the others).
    pub(crate) nodes: Vec<String>,
    /// Digital voice: talkgroups and radios the user named, prioritised or locked out.
    pub(crate) talkgroups: Vec<crate::ui::talkgroups::Entry>,
    /// Country of the DMR repeater list.
    pub(crate) dmr_country: Option<String>,
    /// Digital voice scan list.
    pub(crate) scan_list: Vec<crate::ui::dvscan::ScanEntry>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) net: crate::ui::network::NetPrefs,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) stt: crate::ui::transcribe::SttPrefs,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) tx: crate::ui::transmit::TxPrefs,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) mcp: crate::ui::assistants::McpPrefs,
    /// AIS forwarding to a chart plotter.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) nmea: crate::ui::nmea::NmeaPrefs,
    /// Decoded devices to Home Assistant over MQTT.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) mqtt: crate::ui::mqtt::MqttPrefs,
    /// The DX cluster's address and the callsign to log in with.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) dx: crate::ui::dxcluster::DxPrefs,
    /// The APRS-IS iGate's callsign and server (the passcode is with the secrets).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) igate: crate::ui::igate::IgatePrefs,
    /// The SondeHub upload: off, and marked as test data, until the user changes them.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) sondehub: crate::ui::sondehub::SondehubPrefs,
    /// The Packet BBS gateway (its arm switch is not saved).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) packet: crate::ui::packet_bbs::PacketPrefs,
    /// JS8Call's filters and API.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) js8: crate::ui::js8call::Js8Prefs,
    /// The JS8 logbook's outputs to other programs.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) js8log: crate::ui::js8log::LogPrefs,
    /// The Monitor's overnight watch list.
    pub(crate) watch: crate::ui::watch::WatchPrefs,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) jog: crate::ui::jog::JogPrefs,
    /// The Monitor's band, range and signals that count, as last used.
    pub(crate) monitor: Option<crate::ui::sweep::Monitor>,
    /// Station pictures (DAB slideshow) the user blocked, by content hash (`ui::decoders::art_hash`).
    pub(crate) blocked_art: Vec<String>,
    /// ISM protocols switched off (names from `sdr_ch_ism::decoders::names`).
    pub(crate) ism_off: Vec<String>,
    /// The 433/868 MHz decoder leaves out the bursts that look like Z-Wave (its own decoder reads them).
    pub(crate) ism_hide_zwave: bool,
    /// … and the bursts that look like the 868 MHz home automation radios (tado°, MAX!, Homematic, PCA 301).
    pub(crate) ism_hide_homeauto: bool,
    /// The one ISM protocol to run when auto-detection picks the wrong family; empty = all.
    pub(crate) ism_force: String,
    /// ISM bursts weaker than this (dBFS) are ignored.
    pub(crate) ism_min_rssi_db: Option<f32>,
    /// Devices the user marked as their own (keyed "<kind> <protocol> <id>"): a 24-hour-of-day tally
    /// of when each fixed ID is heard, so they see what a nearby receiver could log (`ui::decoders`).
    pub(crate) own_devices: std::collections::BTreeMap<String, crate::ui::decoders::OwnDevice>,
    /// Follower warning opted in: tyre sensors then get a stable hash and their places are kept, so
    /// a vehicle heard at several of your places can be flagged. Off keeps the per-run hash.
    pub(crate) tpms_follower: bool,
    /// How many days of tyre-sensor sightings to keep for the follower warning.
    #[serde(default = "default_follower_days")]
    pub(crate) tpms_follower_days: u32,
    /// The install salt (hex) for the stable tyre-sensor hash; made when the follower warning is
    /// first opted in, then kept so a sensor keeps its code.
    pub(crate) tpms_salt: String,
    /// Tyre sensors heard at the user's places over time, for the follower warning.
    pub(crate) followers: sdr_session::followers::Followers,
    /// Flag an aircraft's position as degraded (for the GNSS interference map) when its navigation
    /// integrity category is at or below this; None means the default (4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) gnss_bad_nic: Option<u8>,
    /// Days of GNSS interference cells kept on disk; None means the default (30).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) gnss_cells_days: Option<u32>,
    /// Watch areas drawn on the Map (circles, polygons, corridors).
    pub(crate) watch_areas: Vec<sdr_session::areas::Area>,
    /// Mobile cells heard at your places over your own scans, with their estimated tower positions
    /// (`sdr_session::cell_towers`); kept on this computer, exported only when you ask.
    #[serde(default, skip_serializing_if = "sdr_session::cell_towers::Towers::is_empty")]
    pub(crate) cell_towers: sdr_session::cell_towers::Towers,
    /// Workbench: demodulation, decoding chain, sync and fields per group of undecoded bursts.
    pub(crate) workbench: std::collections::BTreeMap<String, crate::ui::workbench::Setup>,
    /// Payload length of old ShockBurst links for the nRF24 decoder; 0 = Enhanced ShockBurst only.
    pub(crate) nrf24_shockburst_len: u8,
    /// Every decoded message goes to a daily JSONL file (`ui::decode_log`).
    pub(crate) decode_log: bool,
    /// Frequencies hidden as known in the Monitor's log (a local repeater, your own router), Hz.
    pub(crate) known_signals: Vec<f64>,
    /// Frequencies pinned to the top of the Survey's overviews (the room report and the Monitor's log), Hz.
    pub(crate) pinned_signals: Vec<f64>,
    /// Fixed stations and where this station heard them strongest (`ui::heard`).
    pub(crate) where_heard: std::collections::BTreeMap<String, crate::ui::heard::Heard>,
    /// The Map leaves the where-heard points out.
    pub(crate) hide_heard: bool,
    /// ⏺ Record's folder, formats, what to leave out and its schedule.
    pub(crate) rec: crate::ui::record::RecPrefs,
    /// Tune past the radio's stated range ("no limits").
    pub(crate) no_limits: bool,
    /// DJI DroneID may run (off unless the user switches it on: it reveals where pilots stand).
    pub(crate) droneid: bool,
    /// Receive profiles: named receiver settings (mode, filter, noise tools…) to apply in one go.
    pub(crate) profiles: std::collections::BTreeMap<String, RadioSettings>,
    /// Theme, scale, keys and layout (Settings › Window).
    pub(crate) window: crate::ui::window::WindowPrefs,
    /// The callbook a right-click on a callsign opens (`ui::calllookup`).
    pub(crate) call_lookup: crate::ui::calllookup::CallLookup,
    /// The noise source's ENR table for the noise-figure measurement (`MHz dB` per line).
    pub(crate) enr_table: String,
    /// Events that play a sound with their notice, and the output they play through (`None`: the sound output).
    pub(crate) sounds: crate::ui::settings::Sounds,
    pub(crate) notify_output: Option<String>,
    /// ACARS/VDL2/HFDL alert keywords: a message whose text holds one raises a notice and an MQTT alert.
    pub(crate) acars_alerts: AcarsAlerts,
    /// Watch rules over decodes (`ui::decodewatch`): a match raises a notice, MQTT and an opt-in push.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) decode_watch: crate::ui::decodewatch::DecodeWatchPrefs,
}

/// Whole-word keywords whose appearance in an ACARS/VDL2/HFDL message raises an alert, and whether
/// they are watched. The words are comma-separated; matching ignores case and requires whole words.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct AcarsAlerts {
    pub on: bool,
    pub words: String,
}

impl Default for AcarsAlerts {
    fn default() -> Self {
        Self { on: true, words: sdr_ch_acars::message::ALERT_KEYWORDS.join(", ") }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct RadioPrefs {
    center_hz: f64,
    rate: f64,
    device: serde_json::Value,
    #[serde(default)]
    auto_gain: bool,
    vfos: Vec<(f64, RadioSettings)>,
}

impl Prefs {
    /// The saved settings, or defaults and an error for the user when they are damaged (they are
    /// set aside as settings.json.bad first, so the next save does not destroy them).
    fn load() -> (Self, Option<String>) {
        let store = crate::platform::Store::user();
        match store.read("settings.json").map(|t| serde_json::from_str(&t)) {
            None => (Self::default(), None),
            Some(Ok(p)) => (p, None),
            Some(Err(e)) => {
                let kept = match store.rename("settings.json", "settings.json.bad") {
                    Ok(()) => format!("they were kept as {}", store.path("settings.json.bad").map_or_else(|| "settings.json.bad".into(), |p| p.display().to_string())),
                    Err(e) => format!("could not keep a copy ({e})"),
                };
                (Self::default(), Some(format!("Your settings could not be read ({e}), so defaults are used; {kept}.")))
            }
        }
    }

    fn write(json: &str) -> Result<(), String> {
        crate::platform::Store::user().write("settings.json", json, false)
    }

    fn remember(&mut self, rig: &Rig) {
        let Some(dev) = rig.device.as_ref().filter(|d| {
            !is_stream(&d.driver) && rig.rate > 0.0
        }) else {
            return;
        };
        let vfos = rig
            .channels
            .iter()
            .map(|c| (c.offset_hz, c.settings.clone()))
            .collect();
        self.radios.insert(
            dev.driver.clone(),
            RadioPrefs {
                center_hz: rig.center_hz,
                rate: rig.rate,
                device: rig.dev_settings.clone(),
                auto_gain: rig.auto_gain,
                vfos,
            },
        );
    }
}

impl App {
    /// Forget every saved setting and reopen the current source with its defaults.
    fn reset_settings(&mut self) {
        // The directory is the user's own data, not a setting.
        let talkgroups = std::mem::take(&mut self.prefs.talkgroups);
        self.replace_prefs(Prefs { talkgroups, ..Default::default() });
        self.toast("Settings reset to defaults", false);
    }

    /// Uses `p` as every setting from now on (a reset, or a named configuration) and reopens the
    /// current source with it.
    pub(crate) fn replace_prefs(&mut self, p: Prefs) {
        self.prefs = p;
        self.set_audio_output(self.prefs.audio_output.clone());
        self.apply_window();
        #[cfg(not(target_arch = "wasm32"))]
        self.apply_network();
        self.rig.fft_size = 4096;
        self.rig.engine.send(Command::SetFftSize(4096));
        self.rig.engine.send(Command::SetSpectrumOptions(Default::default()));
        (self.rig.plot_range, self.rig.wf_zoom) = (None, 1.0);
        self.rig.auto_range = true;
        self.rig.step_hz = 12.5e3;
        if let Some(d) = self.rig.device.clone() {
            self.rig.engine.send(Command::CloseDevice);
            self.open_device(&d.driver, d.id);
        }
        self.saved_prefs.clear();
    }

    fn reset_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_reset {
            return;
        }
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("reset")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.label(RichText::new("Reset all settings?").size(17.0).strong());
            ui.add_space(6.0);
            ui.label("Forgets the saved frequency, gain, sample rate and receivers of every radio, and the sound output. The current source reopens with its defaults.");
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Reset").strong().color(Color32::WHITE)).fill(theme::BAD)).on_hover_text("Forget every saved setting now. This cannot be undone.").clicked() {
                    choice = Some(true);
                }
                if ui.button("Cancel").on_hover_text("Keep your settings (Esc)").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    choice = Some(false);
                }
            });
        });
        if let Some(reset) = choice {
            self.confirm_reset = false;
            if reset {
                self.reset_settings();
            }
        }
    }
}

impl App {
    /// Writes the settings file when something changed. Tests (no audio) never touch it.
    pub(crate) fn save_prefs(&mut self) {
        if !self.audio_enabled {
            return;
        }
        self.prefs.audio_output = self.audio_output.clone();
        // Cmd/Ctrl with + and − change the scale too.
        self.prefs.window.scale = self.ctx.zoom_factor();
        self.prefs.monitor = Some(self.rig.sweep.mon.clone());
        self.prefs.remember(&self.rig);
        for rig in self.rigs.iter().flatten() {
            self.prefs.remember(rig);
        }
        let json = serde_json::to_string_pretty(&self.prefs).unwrap_or_default();
        if json != self.saved_prefs {
            if let Err(e) = Prefs::write(&json) {
                self.error(e);
            }
            self.saved_prefs = json;
        }
    }
}

impl eframe::App for App {
    fn on_exit(&mut self) {
        self.save_prefs();
        #[cfg(not(target_arch = "wasm32"))]
        self.stop_transcription();
        #[cfg(not(target_arch = "wasm32"))]
        self.tx.stop();
        #[cfg(not(target_arch = "wasm32"))]
        self.sdr_tx_stop();
        #[cfg(not(target_arch = "wasm32"))]
        self.limerfe_close();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (dt, now) = ctx.input(|i| (i.unstable_dt as f64, i.time));
        self.now = now;
        theme::set_advanced(self.prefs.advanced);
        for ev in self.rig.engine.poll(dt) {
            self.apply(ev);
        }
        // Spectra the engine left out while the screen was behind, and frames that came late.
        let (seen, n, at) = &mut self.rig.frames_lost;
        let dropped = self.rig.engine.dropped_spectra();
        let late = usize::from(self.rig.running && dt > 0.25);
        if dropped > *seen || late > 0 {
            (*n, *at) = (*n + dropped.saturating_sub(*seen) + late, now);
            *seen = dropped;
        }
        self.trunk_tick();
        self.narrow_mode_sync();
        // Keep the AIS land-stranding check pointed at the downloaded coastline (cheap Arc clone).
        self.rig.dec.ais_spoof.set_land(self.mapdata.land.clone());
        self.gnss_cells_store();
        self.sonde_freq_sync();
        for e in sdr_catalog::take_errors() {
            self.error(e);
        }
        self.poll_background(dt);
        self.hunt_relay();
        self.update_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_rigctl();
        #[cfg(not(target_arch = "wasm32"))]
        self.follow_rig_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_mcp();
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_js8_api();
        #[cfg(not(target_arch = "wasm32"))]
        if self.rig.dec.running == Some("js8") {
            self.js8_missing_frames(None);
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.drones_poll();
        self.areas_check();
        #[cfg(not(target_arch = "wasm32"))]
        self.jog_poll(dt);
        #[cfg(not(target_arch = "wasm32"))]
        self.mqtt_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.dx_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.igate_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.sondehub_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.spots_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.hamdv_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.js8_band_hop();
        #[cfg(not(target_arch = "wasm32"))]
        self.bandopen_listen();
        self.handle_files(&ctx);
        self.menu_shortcuts(&ctx);
        self.keyboard(&ctx);

        #[cfg(not(target_arch = "wasm32"))]
        self.tx_bar(ui);
        #[cfg(not(target_arch = "wasm32"))]
        self.sdr_tx_bar(ui);
        #[cfg(not(target_arch = "wasm32"))]
        self.packet_bar(ui);
        self.update_bar(ui);
        if !self.errors.is_empty() {
            egui::Panel::top("errors")
                .frame(
                    egui::Frame::new()
                        .fill(*theme::ERROR_BG)
                        .stroke(egui::Stroke::new(1.0, theme::BAD))
                        .inner_margin(egui::Margin::symmetric(12, 4)),
                )
                .show(ui, |ui| self.error_banners(ui));
        }
        egui::Panel::top("top")
            .exact_size(58.0)
            .frame(
                egui::Frame::new()
                    .fill(*theme::PANEL)
                    .inner_margin(egui::Margin::symmetric(10, 0)),
            )
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .exact_size(28.0)
            .frame(
                egui::Frame::new()
                    .fill(*theme::BG)
                    .inner_margin(egui::Margin::symmetric(12, 0)),
            )
            .show(ui, |ui| self.status_bar(ui));
        if self.rigs.len() > 1 || self.rig.device.is_some() {
            let r = egui::Panel::left("rail")
                .default_size(self.prefs.window.panel("rail", 132.0))
                .size_range(120.0..=260.0)
                .resizable(true)
                .frame(egui::Frame::new().fill(*theme::BG).inner_margin(egui::Margin::symmetric(8, 0)))
                .show(ui, |ui| self.rail(ui));
            self.keep_panel("rail", r.response.rect.width());
        }
        // Only Listen has a side panel: every other job gets the full width.
        if (self.rigs.len() > 1 || self.rig.device.is_some()) && self.tabs.active.is_none() {
            let r = egui::Panel::left("side")
                .default_size(self.prefs.window.panel("side", 300.0))
                .min_size(250.0)
                .resizable(true)
                .frame(egui::Frame::new().fill(*theme::PANEL).inner_margin(14))
                .show(ui, |ui| {
                    self.radio_tabs(ui);
                    egui::ScrollArea::vertical().show(ui, |ui| self.side_panel(ui));
                });
            self.keep_panel("side", r.response.rect.width());
        }
        if self.rig.device.is_some()
            && self.show_decoder
            && self
                .rig
                .channels
                .iter()
                .any(|c| c.settings.mode == Mode::Cw)
        {
            let r = egui::Panel::bottom("decoder")
                .default_size(self.prefs.window.panel("decoder", 170.0))
                .min_size(90.0)
                .resizable(true)
                .frame(
                    egui::Frame::new()
                        .fill(*theme::PANEL)
                        .inner_margin(egui::Margin::symmetric(12, 8)),
                )
                .show(ui, |ui| self.decoder_panel(ui));
            self.keep_panel("decoder", r.response.rect.height());
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(*theme::BG))
            .show(ui, |ui| {
                (self.tabs.rect, self.tabs.strip) = (None, false);
                if self.needs_page_bar(ui.ctx()) {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(10, 4))
                        .show(ui, |ui| self.page_bar(ui));
                }
                if self.tabs.active.is_none() {
                    if self.rig.device.is_some() {
                        if !self.colours_shown() {
                            self.spectrum_view(ui);
                        } else {
                            // Colours and spectrum line options across the bottom, under the waterfall, live.
                            let full = ui.available_rect_before_wrap();
                            let (view, strip) = full.split_top_bottom_at_y(full.bottom() - 62.0);
                            ui.scope_builder(egui::UiBuilder::new().max_rect(view), |ui| self.spectrum_view(ui));
                            ui.scope_builder(egui::UiBuilder::new().max_rect(strip.shrink2(Vec2::new(10.0, 4.0))), |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Waterfall colours").color(theme::TEXT_DIM));
                                    ui.spacing_mut().item_spacing.x = 14.0;
                                    self.colour_controls_in(ui, true);
                                });
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Spectrum line").color(theme::TEXT_DIM));
                                    ui.spacing_mut().item_spacing.x = 14.0;
                                    self.trace_controls(ui);
                                });
                            });
                        }
                    } else if self.rigs.len() > 1 {
                        self.new_source_page(ui);
                    } else {
                        self.welcome(ui);
                    }
                } else {
                    let full = ui.available_rect_before_wrap();
                    let mut top = full.top();
                    self.tabs.strip = self.rig.device.is_some() && self.tabs.active.is_some_and(crate::ui::winctl::wants_strip);
                    if self.tabs.strip {
                        // A spectrum + waterfall strip stays above every tab; drag its lower edge to resize it.
                        let id = egui::Id::unique("strip-height");
                        let max = (full.height() - 120.0).max(60.0);
                        let saved = ui.ctx().data_mut(|d| d.get_persisted::<f32>(id)).or(self.prefs.window.panels.get("strip").copied());
                        let h = saved.unwrap_or((full.height() * 0.25).clamp(90.0, 200.0)).clamp(60.0, max);
                        let strip = egui::Rect::from_min_size(full.min, Vec2::new(full.width(), h));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(strip), |ui| self.spectrum_view(ui));
                        let grip = egui::Rect::from_min_size(egui::pos2(full.left(), strip.bottom()), Vec2::new(full.width(), 6.0));
                        let r = ui.interact(grip, id, egui::Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeVertical).on_hover_text("Drag to make the spectrum and waterfall taller or shorter");
                        if r.dragged() {
                            let nh = (h + r.drag_delta().y).clamp(60.0, max);
                            ui.ctx().data_mut(|d| d.insert_persisted(id, nh));
                            self.keep_panel("strip", nh);
                        }
                        if r.hovered() || r.dragged() {
                            ui.painter().hline(grip.x_range(), grip.center().y, egui::Stroke::new(2.0, theme::ACCENT));
                        }
                        top = strip.bottom() + 6.0;
                    }
                    // A page with no strip starts under a little air.
                    let top = if self.tabs.strip { top } else { top + 8.0 };
                    self.tabs.rect = Some(egui::Rect::from_min_max(
                        egui::pos2(full.left() + 10.0, top),
                        full.max - Vec2::new(10.0, 6.0),
                    ));
                }
            });
        self.help_window(&ctx);
        self.settings_window(&ctx);
        self.about_window(&ctx);
        self.disclaimer_window(&ctx);
        self.channel_picker(&ctx);
        if self.rig.dec.map_goto.is_some() {
            self.show_map();
            self.tabs.active = Some("aircraft");
        }
        self.aircraft_window(&ctx);
        self.bigfreq_window(&ctx);
        self.per_window(&ctx);
        self.instruments_window(&ctx);
        self.identify_window(&ctx);
        self.picks_frame();
        self.activity_frame();
        self.sweep_frame(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.radar_frame(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.packet_frame(&ctx);
        self.sdr_tx_frame(&ctx);
        self.mark_sync();
        self.dvbt_poll();
        self.dab_poll();
        self.cells_poll();
        self.fpv_poll();
        self.dvscan_poll();
        self.band_scans_poll();
        self.chanscan_poll();
        self.radio_use_poll();
        self.record_poll();
        #[cfg(not(target_arch = "wasm32"))]
        self.emissions_frame(&ctx);
        if !self.prefs.sat_alarms.is_empty() {
            self.sat_alarms_poll();
            ctx.request_repaint_after(std::time::Duration::from_secs(20));
        }
        self.decoded_window(&ctx);
        self.antenna_frame(&ctx);
        self.astro_frame(&ctx);
        self.fox_frame(&ctx);
        self.vna_frame(&ctx);
        self.sky_frame(&ctx);
        self.meteors_frame(&ctx);
        self.sid_frame(&ctx);
        self.fieldstrength_frame(&ctx);
        self.position_frame(&ctx);
        self.spectro3d_frame(&ctx);
        self.qrss_frame(&ctx);
        self.schedule_frame(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.eibi_frame(&ctx);
        self.flow_frame(&ctx);
        self.workbench_frame(&ctx);
        self.decoder_page_window(&ctx);
        self.decode_frame(&ctx);
        self.tools_frame(&ctx);
        self.radio_frame(&ctx);
        self.directory_window(&ctx);
        self.drones_window(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.transcribe_frame(&ctx);
        self.keys_frame(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.sigid_frame();
        self.space_weather_window(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.scpi_window(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.iot_window(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.limerfe_window(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.connections_window(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.licences_frame();
        self.pairing_window(&ctx);
        self.calibrate_window(&ctx);
        self.diagnose_window(&ctx);
        self.pi_log_window(&ctx);
        self.reset_dialog(&ctx);
        self.tabs.end_frame();
        if (now % 2.0) < dt {
            self.save_prefs();
        }
        self.toasts(&ctx);

        // On the web the DSP runs in this loop, so keep frames coming while playing.
        if cfg!(target_arch = "wasm32")
            && (self.rig.running || self.rigs.iter().flatten().any(|r| r.running))
        {
            ctx.request_repaint();
        }
    }
}

/// A source whose rate and frequency come with it (a recording, the demo, a raw IQ stream): nothing
/// to remember or restore for its kind.
pub(crate) fn is_stream(driver: &str) -> bool {
    matches!(driver, "file" | sdr_dev_demo::DRIVER | sdr_dev_atsmini::DRIVER) || sdr_dev_rawiq::DRIVERS.contains(&driver) || sdr_dev_remote::DRIVERS.iter().any(|(d, _)| *d == driver)
}

/// Where a KiwiSDR's password is kept in the secrets: per `host:port`.
fn kiwi_secret(id: &str) -> String {
    format!("kiwi:{}", sdr_dev_remote::address(id, "kiwi", sdr_dev_remote::kiwi::DEFAULT_PORT))
}

/// The driver for an address typed in the network row: by its scheme, rtl_tcp without one.
fn net_driver(id: &str) -> &'static str {
    ["rsptcp", "kiwi", "sdrpp"].into_iter().find(|d| id.starts_with(&format!("{d}://"))).unwrap_or("rtltcp")
}

fn driver_icon(driver: &str) -> &'static str {
    match driver {
        "hackrf" => "📶",
        "msi2500" => "📻",
        "node" => "🌐",
        _ => "📡",
    }
}

fn driver_blurb(driver: &str) -> &'static str {
    match driver {
        "rtlsdr" => "Receives 26 MHz – 1.7 GHz (shortwave with direct sampling)",
        "hackrf" => "Receives 1 MHz – 6 GHz",
        "msi2500" => "Receives about 0.15 – 30 MHz, 64 – 960 MHz and 1.45 – 1.68 GHz",
        "node" => "A radio on a Raspberry Pi or another computer running rustsdr-node",
        "soapy" => "A radio through SoapySDR and its installed module",
        "atsmini" => "Pocket receiver, 150 kHz – 30 MHz and 64 – 108 MHz: its sound through a sound card's input (3 kHz, no wide view), its dial over USB",
        _ => "SDR receiver",
    }
}

/// A quiet 🗑 button inside a list card (remove a receiver, close a source).
fn trash(ui: &mut egui::Ui) -> egui::Response {
    ui.add(egui::Button::new(RichText::new("🗑").color(theme::TEXT_DIM)).frame(false))
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_centre_clear_of_the_spike_and_the_mirror_images() {
        use super::{centre_suits, fit_centre};
        // Two receivers 100 kHz apart: their middle puts each on the other's mirror image.
        let freqs = [446.0e6, 446.1e6];
        assert!(!centre_suits(446.05e6, &freqs));
        let c = fit_centre(&freqs, 2.4e6).expect("a centre");
        assert!(centre_suits(c, &freqs), "{c}");
        assert!((c - 446.05e6).abs() <= 13e3, "nearest the middle: {c}");
        // A receiver on the centre spike is moved off it.
        let one = fit_centre(&[145.5e6], 2.4e6).unwrap();
        assert!((one - 145.5e6).abs() >= 20e3);
        // Too far apart for one span.
        assert_eq!(fit_centre(&[100e6, 105e6], 2.4e6), None);
    }

    #[test]
    fn the_monitor_settings_survive_a_restart() {
        let mut p = Prefs::default();
        let m = crate::ui::sweep::Monitor { band: None, lo: 446e6, hi: 446.2e6, ch_hz: 12.5e3, kind: "Any signal".into() };
        p.monitor = Some(m.clone());
        let back: Prefs = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.monitor, Some(m));
        // Settings files from before have no monitor: the default band is used.
        assert_eq!(serde_json::from_str::<Prefs>("{}").unwrap().monitor, None);
    }
    #[test]
    fn automatic_gain_backs_off_when_clipping_and_creeps_up_with_room() {
        let gains: Vec<f64> = vec![0.0, 0.9, 1.4, 2.7, 3.7, 7.7, 8.7, 12.5, 14.4, 15.7, 16.6, 19.7, 20.7, 22.9, 25.4, 28.0, 29.7, 32.8, 33.8, 36.4, 37.2, 38.6, 40.2, 42.1, 43.4, 43.9, 44.5, 48.0, 49.6];
        let t = |g, peak, clipped, since| super::gain_target(&gains, g, f64::INFINITY, peak, clipped, since);
        // Clipping: about 3 dB down at once, however recently it changed.
        assert_eq!(t(22.9, -0.2, 0.002, 0.0), Some(19.7));
        // Peak at full scale, nothing counted as clipped yet: down too.
        assert_eq!(t(22.9, -0.5, 0.0, 0.0), Some(19.7));
        // Plenty of room for 5 s: about 2 dB up; not sooner; and not past the ceiling.
        assert_eq!(t(22.9, -20.0, 0.0, 6.0), Some(25.4));
        assert_eq!(t(22.9, -20.0, 0.0, 2.0), None);
        assert_eq!(super::gain_target(&gains, 22.9, 24.0, -20.0, 0.0, 6.0), None);
        // In between: stays.
        assert_eq!(t(22.9, -6.0, 0.0, 60.0), None);
        // At the bottom it stays at the bottom.
        assert_eq!(t(0.0, 0.0, 0.01, 0.0), None);
    }

    use super::*;

    #[test]
    fn instance_names_stay_inside_the_settings_folder() {
        assert!(instance_name_ok("portable") && instance_name_ok("IC-7300_2"));
        for bad in ["", "../x", "a/b", "a b", "a.b", &"x".repeat(33)] {
            assert!(!instance_name_ok(bad), "{bad}");
        }
    }

    #[test]
    fn stale_offset_echoes_are_skipped() {
        let mut c = ChannelView {
            id: 1,
            offset_hz: 0.0,
            settings: Default::default(),
            level_db: 0.0,
            floor_db: None,
            squelch_open: true,
            digital: false,
            color: Color32::WHITE,
            decoded: String::new(),
            wpm: 0.0,
            decode_rate: Default::default(),
            heard: Default::default(),
            sent_offsets: vec![100.0, 200.0, 300.0],
        };
        c.offset_hz = 300.0;
        // The echoes of 100 and 200 arrive after 300 was set: the receiver stays on 300.
        assert!(!c.offset_reported(100.0));
        assert!(!c.offset_reported(200.0));
        assert_eq!(c.offset_hz, 300.0);
        assert!(c.offset_reported(300.0));
        // Moved from elsewhere (rigctl): applied.
        assert!(c.offset_reported(-50.0));
        assert_eq!((c.offset_hz, c.sent_offsets.len()), (-50.0, 0));
    }
}

/// What the start page offers to do ("I want to…").
#[derive(Clone, Copy, Debug)]
pub(crate) enum Journey {
    Listen,
    Aircraft,
    Decoder(&'static str),
    Identify,
    Recording,
    Demo,
    Antenna,
    Drones,
}

/// (icon, title, what it does, journey), in the order shown.
const JOURNEYS: [(&str, &str, &str, Journey); 9] = [
    ("📻", "Listen to the radio", "FM music, aircraft talking, shortwave: tune and listen.", Journey::Listen),
    ("✈", "See aircraft overhead", "Planes near you on a map, from their 1090 MHz signals.", Journey::Aircraft),
    ("⚓", "Follow ships", "Ships near the coast on a map, from their AIS signals.", Journey::Decoder("ais")),
    ("🏠", "Read sensors nearby", "Weather stations, doorbells and other 433 MHz devices.", Journey::Decoder("ism")),
    ("🔍", "Find out what a signal is", "Point at something on the waterfall and get its name.", Journey::Identify),
    ("📁", "Play a recording", "IQ files from RustSDR, SDR++, SDRangel, gqrx or rtl_sdr; or drop a file anywhere.", Journey::Recording),
    ("✨", "Learn with the demo", "A virtual radio with FM, airband, aircraft, ships, pagers and more.", Journey::Demo),
    ("📉", "Measure an antenna", "What is this antenna good for? SWR and bands from a NanoVNA.", Journey::Antenna),
    ("🔭", "Watch for drones", "Drones' Remote ID broadcasts, heard by this computer.", Journey::Drones),
];
