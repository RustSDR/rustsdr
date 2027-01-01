//! Renders the real UI offscreen for visual review:
//! `RUSTSDR_SHOTS=/some/dir cargo test --release -p sdr-app --test ui_render -- --ignored`

use egui_kittest::Harness;
use sdr_app::app::{App, Options};

/// Each test runs its own (unpaced, debug-built) radio engine; one per core starves them all, so
/// at most `slots()` tests hold an app at once: one per 2.5 cores, 1 to 4 (a 4-core CI machine
/// runs one). The slot is freed when the test's thread ends.
fn slots() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() * 2 / 5).clamp(1, 4))
}
static RUNNING: (std::sync::Mutex<usize>, std::sync::Condvar) =
    (std::sync::Mutex::new(0), std::sync::Condvar::new());
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        *RUNNING.0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        RUNNING.1.notify_one();
    }
}
thread_local!(static SLOT: std::cell::RefCell<Option<Slot>> = const { std::cell::RefCell::new(None) });

fn harness(open: Option<&str>) -> Harness<'static, App> {
    harness_sized(open, (1440.0, 900.0))
}

/// A harness with a given content size; a tall one fits long lists without scrolling, so every
/// widget is laid out on screen and clickable.
fn harness_sized(open: Option<&str>, size: (f32, f32)) -> Harness<'static, App> {
    if SLOT.with_borrow(Option::is_none) {
        let mut n = RUNNING.0.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= slots() {
            n = RUNNING.1.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        *n += 1;
        SLOT.set(Some(Slot));
    }
    let wait = open.is_some();
    let open = open.map(str::to_string);
    // Decoded broadcast text (RDS, pagers) may hold characters no font draws; the app shows a
    // box for them, so do the tests. The app's own strings are checked in tests/glyphs.rs.
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_size(eframe::egui::Vec2::new(size.0, size.1))
        .build_eframe(move |cc| App::new(cc, Options { open, audio: false }));
    // Everything in view, as the tests click through it; simple_mode_* tests switch back.
    h.state_mut().set_advanced(true);
    // The source opens on the engine thread. Until it has a receiver and a first spectrum the
    // side panel says "Waiting for the source…", and when they arrive the layout shifts; a slow
    // machine (CI) would otherwise click into that change. A source that never opens is left to
    // the test to report.
    if wait {
        for _ in 0..1500 {
            h.step();
            let s = h.state();
            if !s.centre_and_offset().1.is_nan() && !s.shown_spectrum().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        run_for(&mut h, 200);
    }
    h
}

/// Steps frames while the real-time DSP thread produces data.
fn run_for(h: &mut Harness<'static, App>, ms: u64) {
    for _ in 0..ms / 20 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Opens the Survey tab on its Band monitor page.
fn open_band_monitor(h: &mut Harness<'static, App>) {
    use egui_kittest::kittest::Queryable;
    assert!(wait_until(h, |h| h.query_by_label("🛡 Survey").is_some()), "no Survey in the rail");
    h.get_by_label("🛡 Survey").click();
    assert!(wait_until(h, |h| h.query_by_label("📶 Band monitor").is_some()), "no Band monitor page");
    h.get_by_label("📶 Band monitor").click();
    run_for(h, 100);
}

/// Shows one of the band monitor's tabs (Live, Log, Watch list) by the start of its label, which
/// may end in a count.
fn monitor_tab(h: &mut Harness<'static, App>, start: &str) {
    use egui_kittest::kittest::Queryable;
    assert!(wait_until(h, |h| h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with(start))).count() > 0), "no {start} tab in the band monitor");
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with(start))).next().unwrap().hover();
    run_for(h, 20);
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with(start))).next().unwrap().click();
    run_for(h, 100);
}

/// Opens a view from the Tools menu in the main tab bar.
fn open_tool(h: &mut Harness<'static, App>, label: &str) {
    use egui_kittest::kittest::Queryable;
    // The tools are cards on the rail's Tools page.
    assert!(wait_until(h, |h| h.query_by_label("🛠 Tools").is_some()), "no Tools in the rail");
    h.get_by_label("🛠 Tools").click();
    run_for(h, 100);
    assert!(wait_until(h, |h| h.query_by_label(label).is_some()), "no {label} on the Tools page");
    h.get_by_label(label).click();
    run_for(h, 200);
}

/// Shows a tool page's tab by its exact label (hovered first: a click right after another can be lost).
fn tool_tab(h: &mut Harness<'static, App>, label: &str) {
    use egui_kittest::kittest::Queryable;
    assert!(wait_until(h, |h| h.query_by_label(label).is_some()), "no {label} tab");
    h.get_by_label(label).hover();
    run_for(h, 20);
    h.get_by_label(label).click();
    run_for(h, 100);
}

/// Clicks a tab of Listen's side panel, or of the Radio page (Sources, Radio settings, Share), which
/// opens from the source button in the top bar.
fn side_tab(h: &mut Harness<'static, App>, label: &str) {
    use egui_kittest::kittest::Queryable;
    if h.query_by_label(label).is_none() {
        if ["📡 Radio", "🔌 Sources", "📤 Share"].iter().any(|t| label.starts_with(t)) {
            let chip = h
                .query_all_by(|n| n.label().is_some_and(|l| l.ends_with("  ⏷") && ["📡  ", "📁  ", "○  "].iter().any(|i| l.starts_with(i))))
                .next()
                .expect("no source button in the top bar");
            chip.click();
            run_for(h, 100);
            h.get_by_label("📡  Radio and sources…").click();
        } else {
            h.get_by_label("📻 Listen").click();
        }
        run_for(h, 200);
    }
    assert!(wait_until(h, |h| h.query_by_label(label).is_some()), "no {label} tab");
    // Hover first: a click right after another moves the pointer and can be lost.
    h.get_by_label(label).hover();
    run_for(h, 20);
    h.get_by_label(label).click();
    run_for(h, 100);
}

/// Brings the decoder list in front when `label` (a Start button or a decoder's row) is not on
/// screen: Decode in the rail, then Back from a running decoder's page to the list.
fn to_list(h: &mut Harness<'static, App>, label: &str) {
    use egui_kittest::kittest::Queryable;
    for back in ["🔍 Decode", "⬅  All decoders"] {
        if h.query_by_label(label).is_none() && h.query_by_label(back).is_some() {
            h.get_by_label(back).click();
            run_for(h, 200);
        }
    }
}

/// Shows a tab of the running decoder's page: Table, Map, Signal, Send or Settings.
fn decoder_tab(h: &mut Harness<'static, App>, label: &str) {
    use egui_kittest::kittest::Queryable;
    if wait_until(h, |h| h.query_by_label(label).is_some()) {
        // Hover first: a click right after another moves the pointer and can be lost.
        h.get_by_label(label).hover();
        run_for(h, 20);
        h.get_by_label(label).click();
        run_for(h, 200);
    }
}

/// Answers "… is running. Stop it and start …?" with Start, when a decoder was started while
/// another one ran.
fn confirm_switch(h: &mut Harness<'static, App>) {
    use egui_kittest::kittest::Queryable;
    run_for(h, 100);
    let button = |h: &Harness<'static, App>| h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Stop it and start"))).next().is_some();
    if button(h) {
        let b = h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Stop it and start"))).next().unwrap();
        b.hover();
        run_for(h, 20);
        h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Stop it and start"))).next().unwrap().click();
        run_for(h, 200);
    }
}

/// Opens a decoder's page (its full card and background) from its row in the Decode catalogue.
fn open_page(h: &mut Harness<'static, App>, title: &str) {
    use egui_kittest::kittest::Queryable;
    to_list(h, title);
    h.get_by_label(title).scroll_to_me();
    run_for(h, 200);
    h.get_by_label(title).click();
    run_for(h, 300);
}

/// The labels on screen, for a failure message that shows where a test was.
fn on_screen(h: &Harness<'static, App>) -> Vec<String> {
    use egui_kittest::kittest::{NodeT, Queryable};
    h.query_all_by(|n| n.label().is_some_and(|l| !l.is_empty())).filter_map(|n| n.accesskit_node().label()).take(60).collect()
}

/// Saves a screenshot when RUSTSDR_SHOTS names a folder. Otherwise nothing is rendered: a GPU
/// render (software on CI) only makes the picture, and can time out on a busy machine.
fn save(h: &mut Harness<'static, App>, name: &str) {
    if let Ok(dir) = std::env::var("RUSTSDR_SHOTS") {
        h.render().expect("render").save(format!("{dir}/{name}.png")).unwrap();
    }
}

#[test]
#[ignore]
fn render_screens() {
    let mut h = harness(None);
    run_for(&mut h, 200);
    save(&mut h, "welcome");

    let mut h = harness(Some("demo"));
    run_for(&mut h, 3000);
    save(&mut h, "demo");

    use egui_kittest::kittest::Queryable;
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 300);
    save(&mut h, "decode");
    h.get_by_label("🗺 Map").click();
    run_for(&mut h, 500);
    save(&mut h, "map");
    side_tab(&mut h, "🔊 Sound");
    h.get_by_label("📻 Listen").click();
    run_for(&mut h, 300);
    save(&mut h, "sound");
}

#[test]
#[ignore]
fn render_two_sources() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    run_for(&mut h, 1000);
    side_tab(&mut h, "🔌 Sources");
    run_for(&mut h, 100);
    h.get_by_label("➕  Add source").click();
    run_for(&mut h, 200);
    save(&mut h, "second_tab_welcome");
    h.get_by_label("Open the demo").click();
    run_for(&mut h, 3000);
    save(&mut h, "two_sources");
}

/// ➕ Add source opens the new-source page (not the start page) and Cancel goes back; the Radio
/// tab can switch sources from its top.
#[test]
fn add_source_page_and_cancel() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
    side_tab(&mut h, "📡 Radio settings");
    run_for(&mut h, 100);
    assert!(h.query_by_label("Source").is_some(), "no source picker on the Radio tab");
    side_tab(&mut h, "🔌 Sources");
    run_for(&mut h, 100);
    h.get_by_label("➕  Add source").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Add a source").is_some()), "no new-source page");
    assert!(h.query_by_label("Learn with the demo").is_none(), "showed the start page");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "add_source");
    }
    h.get_by_label("Cancel").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Add a source").is_none()), "Cancel did not go back");
    side_tab(&mut h, "🔌 Sources");
    assert!(h.query_by_label("🔌 Sources").is_some(), "the empty source was not dropped");
}

/// Steps frames until `cond` holds (the engine answers on its own thread), up to 5 s.
/// How many times longer to wait on CI: its two-core runners run the demo engine (a debug build)
/// next to other tests and can fall far behind.
fn patience() -> u32 {
    if std::env::var_os("CI").is_some() { 3 } else { 1 }
}

fn wait_until(
    h: &mut Harness<'static, App>,
    cond: impl Fn(&Harness<'static, App>) -> bool,
) -> bool {
    // 15 s: under a parallel `cargo test` the demo engine shares the CPU with heavy DSP tests.
    for _ in 0..750 * patience() {
        h.step();
        if cond(h) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

/// A preset picked with no receiver adds one and is applied to it once it appears.
#[test]
fn preset_without_receiver_is_queued() {
    let mut h = harness(Some("demo"));
    let dial = |h: &Harness<'static, App>| {
        let (c, o) = h.state().centre_and_offset();
        c + o
    };
    assert!(wait_until(&mut h, |h| !dial(h).is_nan()), "demo did not open");
    h.state_mut().remove_receivers();
    assert!(wait_until(&mut h, |h| dial(h).is_nan()), "the receiver was not removed");
    assert!(h.state_mut().pick_preset("PMR ch 8"));
    assert!(
        wait_until(&mut h, |h| (dial(h) - 446_093_750.0).abs() < 1.0
            && h.state().receiver_mode_and_width().is_some_and(|m| m.0 == "Nfm")),
        "the queued preset was not applied: {} Hz, {:?}",
        dial(&h),
        h.state().receiver_mode_and_width()
    );
}

/// Regression: the VFO card's click area used to cover its ✖ button.
#[test]
fn vfo_can_be_removed() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    let removes = |h: &Harness<'static, App>| h.query_all_by_label("Remove receiver").count();
    // VFO remove buttons appear once there are two VFOs.
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()),
        "demo did not open"
    );
    side_tab(&mut h, "🎧 Receivers (VFO)");
    assert!(
        wait_until(&mut h, |h| h.query_by_label("➕  Add receiver").is_some()),
        "no Receivers tab"
    );
    assert_eq!(removes(&h), 0);
    h.get_by_label("➕  Add receiver").click();
    assert!(
        wait_until(&mut h, |h| removes(h) == 2),
        "second receiver did not appear"
    );
    h.get_all_by_label("Remove receiver")
        .last()
        .unwrap()
        .click();
    assert!(
        wait_until(&mut h, |h| removes(h) == 0),
        "Receiver was not removed"
    );
}

#[test]
#[ignore]
fn render_morse_decoder() {
    use eframe::egui::{Event, Key, Modifiers};
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("CW").is_some()));
    h.get_by_label("CW").click();
    run_for(&mut h, 300);
    // The demo's Morse signal: 100.42 MHz, typed (a click is only good to ~2 kHz on a 2 MHz span).
    h.event(Event::Text("100.42".into()));
    h.step();
    h.step();
    h.event(Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    run_for(&mut h, 9000);
    save(&mut h, "morse");
}

#[test]
#[ignore]
fn render_welcome_and_channels() {
    use eframe::egui::{Event, Key, Modifiers};
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 1500);
    save(&mut h, "welcome");
    h.get_by_label("Learn with the demo").click();
    assert!(wait_until(&mut h, |h| h
        .query_by_label("📻  Presets")
        .is_some()));
    h.get_by_label("📻  Presets").click();
    run_for(&mut h, 200);
    h.event(Event::Text("marine".into()));
    run_for(&mut h, 300);
    save(&mut h, "channels");
    let _ = (Key::Enter, Modifiers::NONE);
}

/// A start-page journey lands where it says: "Follow ships" opens the demo radio when no radio
/// is plugged in and starts the AIS decoder there. Skipped with a real radio attached, so the
/// test never opens hardware.
#[test]
fn journey_follow_ships_starts_ais() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 1500);
    if h.query_all_by_label_contains("Opens the demo radio").next().is_none() {
        eprintln!("a radio is plugged in: skipped");
        return;
    }
    h.get_by_label("Follow ships").click();
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("Radio: Ships (AIS)").count() > 0),
        "the journey did not start the AIS decoder"
    );
}

/// Simple mode: the rail keeps the tools under More tools, the Decode list offers the popular
/// decoders with the topics closed, and the Sound panel keeps its expert settings under More.
#[test]
fn simple_mode_hides_the_rare_things() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    h.state_mut().set_advanced(false);
    run_for(&mut h, 100);
    assert!(h.query_by_label("📉 Antenna analyser").is_none() && h.query_by_label("🛠 Tools").is_some(), "the tools are not on their own page");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("POPULAR").is_some(), "no Popular group");
    assert!(h.query_by_label("Start TETRA (professional radio)").is_none(), "topics open in Simple mode");
    h.get_by_label("📻 Listen").click();
    run_for(&mut h, 100);
    side_tab(&mut h, "🔊 Sound");
    run_for(&mut h, 200);
    assert!(h.query_by_label("Speech denoiser").is_some(), "no one-click clean-up");
    save(&mut h, "simple_sound");
    side_tab(&mut h, "📻 Tune");
    assert!(h.query_by_label("Soft").is_none() && h.query_by_label_contains("More filter settings").is_some(), "filter edges not folded");
    save(&mut h, "simple_tune");
    h.state_mut().set_advanced(true);
    run_for(&mut h, 100);
    assert!(h.query_by_label("Soft").is_some(), "Advanced mode does not show the filter edges");
}

/// Typing digits anywhere opens the frequency entry; Enter tunes the VFO.
#[test]
fn type_a_frequency() {
    use eframe::egui::{Event, Key, Modifiers};
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()));
    side_tab(&mut h, "🎧 Receivers (VFO)");
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label_contains("100.2000 MHz")
            .is_some()),
        "demo receiver"
    );
    h.event(Event::Text("100.35".into()));
    h.step();
    h.step();
    h.event(Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label_contains("100.3500 MHz")
            .is_some()),
        "Receiver did not move to 100.35 MHz"
    );
}

#[test]
#[ignore]
fn render_error_banner() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("/nonexistent/capture.cu8"));
    run_for(&mut h, 800);
    save(&mut h, "error_banner");
    // The short line on the strip; Details opens the whole advice and Copy error.
    h.get_by_label("Details").click();
    run_for(&mut h, 100);
    assert!(h.query_by_label("📋  Copy error").is_some(), "no Copy error under Details");
    save(&mut h, "error_banner_details");
}

#[test]
#[ignore]
fn render_menu_and_settings() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h
        .query_by_label("🔍 Decode")
        .is_some()));
    run_for(&mut h, 1500);
    save(&mut h, "demo_tabs");
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    save(&mut h, "menu");
    h.get_by_label_contains("Settings…").click();
    run_for(&mut h, 200);
    save(&mut h, "settings");
    h.get_by_label("🖥  Display").click();
    run_for(&mut h, 200);
    save(&mut h, "settings_display");
    h.get_by_label("📡  Transmit (radio)").click();
    run_for(&mut h, 200);
    save(&mut h, "settings_transmit");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    save(&mut h, "decode_tab");
    // The JS8 window's transmit box: greyed out until a callsign is set.
    to_list(&mut h, "Start JS8 chat");
    h.get_by_label("Start JS8 chat").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start JS8 chat").click();
    run_for(&mut h, 1500);
    save(&mut h, "js8_transmit");
    assert!(
        h.query_by_label_contains("Cannot transmit: set your callsign")
            .is_some()
    );
}

/// The Radio page's tabs, Listen's side-panel tabs, the new-source page and every Settings page and
/// tab, in Advanced (`<name>`) and Simple (`<name>_simple`) mode.
#[test]
#[ignore]
fn render_side_panel_and_settings() {
    use egui_kittest::kittest::Queryable;
    for advanced in [true, false] {
        let mut h = harness(Some("demo"));
        h.state_mut().set_advanced(advanced);
        let tag = if advanced { "" } else { "_simple" };
        assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
        run_for(&mut h, 500);
        let mut tabs = vec![("📡 Radio settings", "radio_tab"), ("📤 Share", "share_tab"), ("📰 Station", "station_tab"), ("🔊 Sound", "sound_tab"), ("📻 Tune", "tune_tab")];
        if advanced {
            tabs.push(("🎧 Receivers (VFO)", "receivers_tab"));
        }
        tabs.push(("🔌 Sources", "sources_tab"));
        for (tab, name) in tabs {
            side_tab(&mut h, tab);
            run_for(&mut h, 300);
            save(&mut h, &format!("{name}{tag}"));
        }
        h.get_by_label("➕  Add source").click();
        run_for(&mut h, 300);
        save(&mut h, &format!("add_source{tag}"));
        h.get_by_label("Cancel").click();
        run_for(&mut h, 200);
        h.get_by_label("Menu").click();
        run_for(&mut h, 200);
        h.get_by_label_contains("Settings…").click();
        run_for(&mut h, 200);
        for (page, name) in [
            ("🎯  Tuning", "tuning"),
            ("🖥  Display", "display"),
            ("🎨  Window", "window"),
            ("🎧  Sound", "sound"),
            ("🔬  AI analysis", "ai"),
            ("🌐  Network", "network"),
            ("💬  Transcription", "transcription"),
            ("📡  Transmit (radio)", "transmit"),
            ("✨  Assistants (MCP)", "assistants"),
            ("📜  Licences", "licences"),
            ("💾  Saved settings", "saved"),
        ] {
            h.get_by_label(page).click();
            run_for(&mut h, 200);
            save(&mut h, &format!("settings_{name}{tag}"));
            let sub: &[(&str, &str)] = match name {
                "window" => &[("⌨ Keys and mouse", "keys"), ("💾 Set-ups", "setups"), ("🔄 Updates", "updates"), ("🎨 Look", "look")],
                "network" => &[("🔌 Other programs", "programs"), ("📶 Ham networks", "ham"), ("🏠 Home Assistant", "home")],
                _ => &[],
            };
            for (label, sub) in sub {
                h.get_by_label(label).hover();
                run_for(&mut h, 20);
                h.get_by_label(label).click();
                run_for(&mut h, 200);
                save(&mut h, &format!("settings_{name}_{sub}{tag}"));
            }
        }
    }
}

/// The whole "Learn with the demo" card is a button, and P freezes the display.
#[test]
fn demo_card_click_and_pause() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 300);
    h.get_by(|n| {
        n.role() == egui::accesskit::Role::Button && n.label().as_deref() == Some("Learn with the demo")
    })
    .click();
    let opened = wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some());
    if !opened || h.query_by_label_contains("Pause display").is_none() {
        panic!(
            "opened={opened}; pause={:?} resume={:?}",
            h.query_by_label_contains("Pause").map(|n| n.rect()),
            h.query_by_label_contains("display").map(|n| n.rect())
        );
    }
    run_for(&mut h, 500);
    h.key_press(egui::Key::P);
    run_for(&mut h, 100);
    assert!(
        h.query_by_label_contains("Resume display").is_some(),
        "P did not pause"
    );
    let frozen = h.state().shown_spectrum().to_vec();
    run_for(&mut h, 600);
    assert_eq!(
        h.state().shown_spectrum(),
        frozen,
        "spectrum moved while paused"
    );
    h.get_by_label_contains("Resume display").click();
    run_for(&mut h, 600);
    assert_ne!(
        h.state().shown_spectrum(),
        frozen,
        "spectrum did not resume"
    );
}

/// Tool views open as main-area tabs under a spectrum strip; 📻 Spectrum hides them, ✖ closes them.
#[test]
fn channels_open_as_a_tab() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h
        .query_by_label("📻  Presets")
        .is_some()));
    h.get_by_label("📻  Presets").click();
    run_for(&mut h, 300);
    let search = |h: &Harness<'static, App>| {
        h.query_by_role(egui::accesskit::Role::TextInput)
            .map(|n| n.rect().width())
    };
    let w = search(&h).expect("the Channels tab shows its search field");
    assert!(w > 850.0, "search field {w}: the tab does not fill the main area");
    save(&mut h, "channels_tab");
    h.get_by_label("📻 Listen").click();
    run_for(&mut h, 300);
    assert!(search(&h).is_none(), "the tab still draws behind the spectrum");
    h.get_by_label("📻  Presets").click();
    run_for(&mut h, 300);
    assert!(search(&h).is_some(), "the Channels page did not come back");
    h.get_by_label("⬅  Listen").click();
    run_for(&mut h, 300);
    assert!(search(&h).is_none(), "Back did not close the page");
}

/// "What is this signal?" measures the selected VFO and shows the result (no AI key in tests).
#[test]
fn analyse_signal() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 300);
    h.get_by(|n| {
        n.role() == egui::accesskit::Role::Button && n.label().as_deref() == Some("Learn with the demo")
    })
    .click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()),
        "demo did not open"
    );
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "side panel did not appear"
    );
    // Hover first, and once more if a busy machine lost the click.
    let decode = |h: &mut Harness<'static, App>| {
        h.get_by_label("🔍 Decode").hover();
        run_for(h, 20);
        h.get_by_label("🔍 Decode").click();
        wait_until(h, |h| h.query_by_label("Start What is this signal?").is_some())
    };
    assert!(decode(&mut h) || decode(&mut h), "the Decode page did not show What is this signal?");
    to_list(&mut h, "Start What is this signal?");
    h.get_by_label("Start What is this signal?").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start What is this signal?").click();
    run_for(&mut h, 100);
    let shown =
        |h: &Harness<'static, App>| h.query_by_label_contains("Signal above noise").is_some();
    assert!(wait_until(&mut h, |h| shown(h)), "no measurements shown");
    assert!(
        h.query_by_label_contains("Settings › AI analysis")
            .is_some(),
        "missing set-up hint"
    );
    // The answer leads; in Simple mode the measurements fold away.
    assert!(h.query_by_label("Most likely").is_some(), "no answer at the top");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "analysis");
    }
    // Advanced mode: the Workbench is Identify's third tab.
    h.get_by_label("🔧 Workbench").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Aircraft Doppler").is_some(), "no Workbench in Identify");
    h.get_by_label("This signal").hover();
    run_for(&mut h, 20);
    h.get_by_label("This signal").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Most likely").is_some(), "not back on the measurement");
    h.state_mut().set_advanced(false);
    run_for(&mut h, 200);
    assert!(h.query_by_label("🔧 Workbench").is_none(), "the Workbench tab shows in Simple mode");
    assert!(h.query_by_label_contains("Signal above noise").is_none(), "measurements not folded in Simple mode");
    assert!(h.query_by_label("More measurements").is_some(), "measurements not a click away");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "analysis_simple");
    }
}

/// The Map's kind tab whose label starts with `label` is the one picked.
fn map_tab_on(h: &Harness<'static, App>, label: &str) -> bool {
    use egui_kittest::kittest::{NodeT, Queryable};
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with(label))).any(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
}

/// The demo RS41 radiosonde decodes end to end: its serial and telemetry show in the decoder view,
/// and it is placed on the map.
#[test]
fn demo_sonde_on_map() {
    use egui_kittest::kittest::Queryable;
    // A tall window so the whole decoder list lays out on screen (the side panel is in a scroll
    // area, and a clipped button cannot be clicked), with the sonde card in view.
    let mut h = harness_sized(Some("demo"), (1440.0, 5200.0));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    // Starting the decoder tunes the demo radio to 405.1 MHz itself. The first click may only add a
    // receiver (the demo then asks to press Start again), so click Start a few times until running.
    for _ in 0..4 {
        if h.query_by_label("Stop Radiosondes (weather balloons)").is_some() {
            break;
        }
        to_list(&mut h, "Start Radiosondes (weather balloons)");
        h.get_by_label("Start Radiosondes (weather balloons)").scroll_to_me();
        run_for(&mut h, 200);
        h.get_by_label("Start Radiosondes (weather balloons)").click();
        run_for(&mut h, 300);
    }
    assert!(
        h.query_by_label("Stop Radiosondes (weather balloons)").is_some(),
        "sonde decoder did not start"
    );
    // The demo balloon's serial appears once a frame decodes, with its telemetry panel.
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("V3920848").is_some()),
        "sonde was not decoded"
    );
    assert!(
        h.query_by_label("TELEMETRY").is_some(),
        "no telemetry panel for the selected balloon"
    );
    // The decoder was told where it is tuned, so the frames carry it (the SNR value is checked in
    // the plugin's tests).
    assert!(
        wait_until(&mut h, |h| h.query_by_label("405.100 MHz").is_some()),
        "the frames carry no frequency"
    );
    // And it is shown on the map, which opens on the balloons.
    h.get_by_label("Show on the map").click();
    assert!(
        wait_until(&mut h, |h| map_tab_on(h, "🎈  Balloons")),
        "map did not open on the balloons"
    );
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "sonde");
    }
}

/// The demo GSM beacon decodes end to end: its broadcast cell identity shows in the cell-info
/// panel, and the decoded System Information can be exported to a Wireshark-readable pcap.
#[test]
fn demo_gsm_cell_and_pcap_export() {
    use egui_kittest::kittest::Queryable;
    // A very tall window so the whole (long) decoder list lays out unclipped — the GSM card sits
    // low in the list, and a clipped button cannot be clicked.
    let mut h = harness_sized(Some("demo"), (1440.0, 9000.0));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    // Starting the decoder tunes the demo radio to 947.0 MHz itself; the first click may only add a
    // receiver, so click Start a few times until it is running.
    for _ in 0..6 {
        if h.query_by_label("Stop GSM cell info").is_some() {
            break;
        }
        to_list(&mut h, "Start GSM cell info");
        h.get_by_label("Start GSM cell info").scroll_to_me();
        run_for(&mut h, 200);
        h.get_by_label("Start GSM cell info").click();
        run_for(&mut h, 300);
    }
    assert!(
        h.query_by_label("Stop GSM cell info").is_some(),
        "gsm decoder did not start"
    );
    // The demo cell's network (MCC 238) appears once an SI block decodes, with the cell-info panel.
    assert!(
        // MCC 238 can appear in more than one label (panel + list), so count, don't single-match.
        wait_until(&mut h, |h| h.query_all_by_label_contains("238").count() > 0),
        "gsm cell was not decoded"
    );
    assert!(h.query_by_label("CELL INFO").is_some(), "no cell-info panel");
    // The decoded blocks export to a valid pcap: classic libpcap µs magic, then at least one record.
    let pcap = h.state().gsm_pcap();
    assert_eq!(&pcap[0..4], &0xa1b2_c3d4u32.to_le_bytes(), "pcap magic");
    assert!(pcap.len() > 24 + 16, "no exported records: {} bytes", pcap.len());
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "gsm");
    }
}
/// The demo TETRA cell decodes end to end: the unencrypted SDS text shows in the message list, and
/// the encrypted call is marked (and its speech stays silent — the decoder never decrypts).
#[test]
fn demo_tetra_sds_and_encrypted_flag() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 5600.0));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    // Starting the decoder tunes the demo radio to 390.0 MHz itself; the first click may only add a
    // receiver, so click Start a few times until it is running.
    for _ in 0..4 {
        if h.query_by_label("Stop TETRA (professional radio)").is_some() {
            break;
        }
        to_list(&mut h, "Start TETRA (professional radio)");
        h.get_by_label("Start TETRA (professional radio)").scroll_to_me();
        run_for(&mut h, 200);
        h.get_by_label("Start TETRA (professional radio)").click();
        run_for(&mut h, 300);
    }
    assert!(
        h.query_by_label("Stop TETRA (professional radio)").is_some(),
        "TETRA decoder did not start"
    );
    // The unencrypted demo SDS appears once a signalling block decodes (the cell loops, so the text
    // may show on several rows — match any).
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("RustSDR TETRA OK").count() > 0),
        "TETRA SDS was not decoded"
    );
    // The encrypted call is flagged in the message list (and left silent).
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("encrypted").count() > 0),
        "encrypted TETRA call was not flagged"
    );
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "tetra");
    }
}

/// A Space tap starts/stops; holding Space and dragging pans the view instead.
#[test]
#[ignore]
fn space_tap_and_space_drag() {
    use egui::{Event, PointerButton, Pos2};
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 300);
    h.get_by(|n| {
        n.role() == egui::accesskit::Role::Button && n.label().as_deref() == Some("Learn with the demo")
    })
    .click();
    assert!(wait_until(&mut h, |h| h
        .query_by_label("🔊 Sound")
        .is_some()));
    run_for(&mut h, 300);
    let (running, _) = h.state().running_and_view();
    h.key_down(egui::Key::Space);
    h.step();
    h.key_up(egui::Key::Space);
    run_for(&mut h, 100);
    assert_ne!(
        h.state().running_and_view().0,
        running,
        "Space tap did not start/stop"
    );
    h.key_down(egui::Key::Space);
    h.step();
    h.key_up(egui::Key::Space);
    run_for(&mut h, 100);
    assert_eq!(h.state().running_and_view().0, running);

    // Zoom in so there is room to pan, then Space + drag across the spectrum.
    h.key_press(egui::Key::ArrowUp);
    h.key_press(egui::Key::ArrowUp);
    run_for(&mut h, 100);
    let before = h.state().running_and_view();
    let (a, b) = (Pos2::new(900.0, 250.0), Pos2::new(700.0, 250.0));
    h.key_down(egui::Key::Space);
    h.event(Event::PointerMoved(a));
    h.step();
    h.event(Event::PointerButton {
        pos: a,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    h.step();
    for i in 1..=10 {
        h.event(Event::PointerMoved(a + (b - a) * (i as f32 / 10.0)));
        h.step();
    }
    h.event(Event::PointerButton {
        pos: b,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    h.step();
    h.key_up(egui::Key::Space);
    run_for(&mut h, 100);
    let after = h.state().running_and_view();
    assert_eq!(after.0, before.0, "Space + drag must not start/stop");
    assert!(
        after.1 > before.1 + 1.0,
        "dragging left should move the view up in frequency: {before:?} -> {after:?}"
    );
}

/// Without a speech model, 💬 on a receiver opens Settings › Transcription (with a model: the Transcript window).
#[test]
fn transcribe_button_leads_to_model_settings() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()));
    side_tab(&mut h, "🎧 Receivers (VFO)");
    assert!(wait_until(&mut h, |h| h
        .query_by_label("Transcribe")
        .is_some()));
    // Under load the row can still move after 💬 first shows, so a click may miss: click again.
    let opened = (0..4).any(|_| {
        h.get_by_label("Transcribe").click();
        wait_until(&mut h, |h| h
            .query_all_by_label_contains("Whisper speech model")
            .count()
            > 0
            || h.query_all_by_label_contains("Transcribing ").count() > 0)
    });
    assert!(opened, "💬 opened neither Settings › Transcription nor a transcript");
    run_for(&mut h, 300);
    save(&mut h, "transcription_settings");
}

/// A Pi nobody paired with yet: the pairing dialog opens, and a refused code says so.
#[test]
fn node_pairing_dialog() {
    use egui_kittest::kittest::Queryable;
    use sdr_dev_node::proto;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    // A fake node that knows nobody's code.
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let mut s = s;
            let hello = proto::Hello {
                version: proto::VERSION,
                node_id: "fake1".into(),
                name: "Attic Pi".into(),
                devices: vec![],
                nonce: "n".into(),
                feeds: vec![],
            };
            let _ = proto::write_json(&mut s, proto::HELLO, &hello);
            if let Ok((proto::AUTH, _)) = proto::read_frame(&mut s) {
                let _ = proto::write_json(
                    &mut s,
                    proto::REPLY,
                    &proto::Reply {
                        ok: false,
                        error: Some("wrong pairing code".into()),
                        state: None,
                    },
                );
            }
        }
    });
    let mut h = harness(Some(&format!("node://{addr}")));
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("Attic Pi").is_some()),
        "pairing dialog"
    );
    save(&mut h, "node_pairing");
    // The code field has focus already.
    h.event(eframe::egui::Event::Text("ABCD-EFGH-JKMN-PQRS-TVWX".into()));
    h.step();
    h.step();
    h.get_by_label("Pair").click();
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label_contains("not accepted")
            .is_some()),
        "refused code"
    );
}

/// A live node tab (status dot, Mbit/s on the rate menu). Needs a running rustsdr-node:
/// `RUSTSDR_NODE_ADDR=127.0.0.1:7373 RUSTSDR_NODE_CODE=… RUSTSDR_SHOTS=dir cargo test … -- --ignored render_node_tab`
#[test]
#[ignore]
fn render_node_tab() {
    let (Ok(addr), Ok(code)) = (
        std::env::var("RUSTSDR_NODE_ADDR"),
        std::env::var("RUSTSDR_NODE_CODE"),
    ) else {
        return;
    };
    sdr_dev_node::set_key("*", &code);
    let mut h = harness(Some(&format!("node://{addr}")));
    run_for(&mut h, 5000);
    save(&mut h, "node_tab");
}

/// The log of what a node's own decoders found (`rustsdr-node --decode …`), followed after pairing.
/// `RUSTSDR_FEED_ADDR=127.0.0.1:7373 RUSTSDR_NODE_CODE=… RUSTSDR_SHOTS=dir cargo test … -- --ignored render_pi_log`
#[test]
#[ignore]
fn render_pi_log() {
    use egui_kittest::kittest::Queryable;
    let (Ok(addr), Ok(code)) = (
        std::env::var("RUSTSDR_FEED_ADDR"),
        std::env::var("RUSTSDR_NODE_CODE"),
    ) else {
        return;
    };
    sdr_dev_node::set_key("*", &code);
    sdr_dev_node::remember(&addr);
    let mut h = harness(None);
    let button = |h: &Harness<'static, App>| h.query_by_label_contains("🌐  Pis (").is_some();
    // The start page looks for nodes every few seconds.
    let found = (0..4).any(|_| wait_until(&mut h, button));
    save(&mut h, "pi_log_start");
    assert!(
        found,
        "no button; messages: {}",
        sdr_dev_node::decoded_len()
    );
    run_for(&mut h, 3000);
    h.get_by_label_contains("🌐  Pis (").click();
    run_for(&mut h, 500);
    save(&mut h, "pi_log");
}

/// The DSC card tunes the demo radio to channel 70 and the decoded calls appear.
#[test]
fn dsc_card_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    // The card is far down the tab: scroll it into view first.
    h.get_by_label("Start DSC (marine distress calls)")
        .scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start DSC (marine distress calls)").click();
    // The demo sends a call every 9–11 s; both propose FM telephony.
    let heard = (0..6).any(|_| {
        wait_until(&mut h, |h| {
            h.query_by_label_contains("FM telephony").is_some()
        })
    });
    assert!(heard, "no DSC call decoded");
}

/// The DAB card tunes the demo radio to block 5A and lists the ensemble's stations, the first playing.
#[test]
fn dab_card_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start DAB+ digital radio");
    h.get_by_label("Start DAB+ digital radio").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start DAB+ digital radio").click();
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label_contains("RustSDR Tone")
            .is_some()
            && h.query_by_label_contains("RustSDR Plus").is_some()),
        "no DAB station list"
    );
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label_contains("1 kHz test tone")
            .is_some()),
        "no DAB dynamic label"
    );
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label("Slideshow: rustsdr.png")
            .is_some()),
        "no DAB slideshow picture"
    );
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "dab_slide");
    }
}

/// Starting the DRM decoder on the demo radio tunes to the 3965 kHz station and the station-info
/// panel shows its label and its text message.
#[test]
fn drm_station_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    h.query_by_label_contains("Start DRM").expect("DRM decode card").scroll_to_me();
    run_for(&mut h, 200);
    h.query_by_label_contains("Start DRM").unwrap().click();
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("RustSDR DRM").count() > 0),
        "the DRM station-info panel never showed the demo station"
    );
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("Welcome to the RustSDR DRM demo").is_some()),
        "the DRM page never showed the demo station's text message"
    );
}

/// The FreeDV card on the demo radio: started, the page tells how things stand. Without the
/// decoder it offers to install it; with it (this computer built it) it listens.
#[test]
fn freedv_page_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    let card = "Start FreeDV digital voice (shortwave)";
    h.query_by_label_contains(card).expect("FreeDV decode card").scroll_to_me();
    run_for(&mut h, 200);
    h.query_by_label_contains(card).unwrap().click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("Install FreeDV decoder").is_some() || h.query_by_label_contains("Listening for FreeDV").is_some()),
        "the FreeDV page shows neither the install button nor the listening line"
    );
    assert!(wait_until(&mut h, |h| h.query_by_label("RADE V1").is_some() && h.query_by_label("Transcribe").is_some()), "no mode choice or transcribe button");
    save(&mut h, "freedv");
}

/// The amateur digital TV card on the demo radio: its first band is the QO-100 beacon through
/// an LNB (741.5 MHz), which shows as DVB-S2 QPSK 4/5 with the test stream's service names.
#[test]
fn datv_beacon_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    let card = "Start Amateur digital TV (DVB-S/S2, QO-100)";
    h.query_by_label_contains(card).expect("DATV decode card").scroll_to_me();
    run_for(&mut h, 200);
    h.query_by_label_contains(card).unwrap().click();
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("RustSDR One").count() > 0),
        "the demo beacon's services never showed"
    );
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("QPSK 4/5").count() > 0), "no MODCOD shown");
    save(&mut h, "datv");
}

/// Starting a voice/data decoder mutes the active receiver's analog audio: the top bar shows the
/// decoder (not "NFM" with a live speaker), so no raw analog hiss can be heard underneath.
#[test]
fn decoder_mutes_analog_audio() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    // Before any decoder: the receiver plays analog audio (the unmuted speaker is shown).
    assert!(
        h.query_by_label("🔊").is_some(),
        "analog audio should play before a decoder starts"
    );
    // Start the digital-voice decoder on the active receiver.
    h.query_by_label_contains("Start Digital voice")
        .expect("digital decoder card")
        .scroll_to_me();
    run_for(&mut h, 200);
    h.query_by_label_contains("Start Digital voice").unwrap().click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("Decoding").is_some()),
        "top bar did not switch to the decoder's state"
    );
    // The unmute speaker is gone: the demod is muted for as long as the decoder runs.
    assert!(
        h.query_by_label("🔊").is_none(),
        "the receiver still offers to play raw analog audio under the decoder"
    );
}

/// A DAB ensemble scan on the demo radio sweeps Band III and lists at least one ensemble.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn dab_scan_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, "DAB+ digital radio");
    h.get_by_label("🔍  Scan ensembles").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("🔍  Scan ensembles").click();
    // The demo has an ensemble on block 5A; the scan should find and list it.
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label_contains("RustSDR DAB")
            .is_some()),
        "the DAB scan listed no ensemble"
    );
}

/// The FM station list on the demo radio: Scan FM band (Listen tab, broadcast FM) sweeps
/// 87.5–108 MHz on the shared scan engine and lists the demo's stations, the RDS one by its name.
#[test]
fn fm_station_list_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    // The Station tab shows for broadcast FM, which the demo starts in.
    side_tab(&mut h, "📰 Station");
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍  Scan FM band").is_some()), "no station list in broadcast FM");
    h.get_by_label("🔍  Scan FM band").scroll_to_me();
    run_for(&mut h, 200);
    // A click lands where the button was a frame before: again if the layout moved it meanwhile.
    let started = |h: &Harness<'static, App>| h.query_by_label("■  Stop scan").is_some() || h.query_by_label_contains("Scan done").is_some();
    for _ in 0..3 {
        if started(&h) {
            break;
        }
        h.get_by_label("🔍  Scan FM band").click();
        wait_until(&mut h, started);
    }
    let done = (0..6).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("Scan done").is_some()));
    assert!(done, "the FM scan did not finish");
    let stations = h.query_all_by_label_contains(" MHz · ").count();
    assert!(stations >= 10, "only {stations} stations listed");
    assert!(h.query_by_label_contains("100.2 MHz · RUSTSDR").is_some(), "the RDS station is not named");
    save(&mut h, "fm_stations");
}

/// The pager card's band scan on the demo: it listens on each pager band and lists DAPNET, where the
/// demo pages every 10 s; clicking the row starts the pager decoder there.
/// Nearby sondes asks before anything goes to SondeHub: the button shows the one-time question,
/// and Cancel leaves it unanswered with nothing sent (the test never presses Send: no network).
#[test]
fn nearby_sondes_asks_before_sending() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    assert!(!h.state_mut().set_location((55.68, 12.57)), "the notice starts unanswered");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, "Radiosondes (weather balloons)");
    assert!(wait_until(&mut h, |h| h.query_by_label("Nearby sondes (SondeHub)").is_some()), "no Nearby sondes button: {:?}", on_screen(&h));
    h.get_by_label("Nearby sondes (SondeHub)").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label_contains("rounded to about 10 km, to SondeHub").is_some(), "no notice: {:?}", on_screen(&h));
    assert!(h.query_by_label("Asking SondeHub…").is_none(), "sent before the answer");
    h.get_by_label("Cancel").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label_contains("rounded to about 10 km, to SondeHub").is_none(), "the notice stayed");
    assert!(!h.state_mut().set_location((55.68, 12.57)), "Cancel accepted the notice");
}

#[test]
fn pager_band_scan_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, "Pagers (POCSAG / FLEX)");
    h.get_by_label("🔍  Scan bands").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("🔍  Scan bands").click();
    let done = (0..6).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("Scan done").is_some()));
    assert!(done, "the pager scan did not finish");
    assert!(h.query_all_by_label_contains("439.9875 MHz · ").next().is_some(), "DAPNET not listed");
    save(&mut h, "pager_band_scan");
}

/// Starts the band scan of a decoder's page on the demo and waits for a row with `row` in it.
fn band_scan_finds(title: &str, row: &str) -> Harness<'static, App> {
    band_scan_finds_on("demo", title, row)
}

/// The demo ATS-Mini once its remote answers (the scan tunes it from there).
fn atsmini_demo() -> Harness<'static, App> {
    let mut h = harness(Some("atsmini://demo"));
    assert!(wait_until(&mut h, |h| h.state().atsmini_state()["link"] == "live"), "the demo ATS-Mini did not answer: {:?}", h.state().atsmini_state());
    h
}

/// The demo ATS-Mini: USB picked on the radio, the receiver follows; a typed 14.074 MHz takes the
/// radio to the 20M band in USB (not to ALL, and in the receiver's mode), and the Radio tab says so.
#[test]
fn atsmini_typed_frequency_sets_band_and_mode() {
    use eframe::egui::{Event, Key, Modifiers};
    use egui_kittest::kittest::Queryable;
    let mut h = atsmini_demo();
    assert!(wait_until(&mut h, |h| h.state().receiver_mode_and_width().is_some()), "no receiver");
    side_tab(&mut h, "📡 Radio settings");
    assert!(wait_until(&mut h, |h| h.query_by_label("Frequencies").is_some()), "the Radio tab's ATS-Mini part");
    h.get_by_label("USB").click();
    assert!(wait_until(&mut h, |h| h.state().receiver_mode_and_width().is_some_and(|m| m.0 == "Usb")), "the receiver did not follow the radio: {:?}", h.state().atsmini_state());
    h.event(Event::Text("14.074".into()));
    h.step();
    h.step();
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    let done = |h: &Harness<'static, App>| {
        let a = h.state().atsmini_state();
        a["dial_hz"] == 14_074_000.0 && a["band"] == "20M" && a["mode"] == "USB" && a["tuning"] == false
    };
    assert!(wait_until(&mut h, done) || wait_until(&mut h, done), "{:?}", h.state().atsmini_state());
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("band 20M").is_some()), "the Radio tab does not say 20M");
    run_for(&mut h, 1500);
    assert_eq!(h.state().receiver_mode_and_width().map(|m| m.0), Some("Usb".into()), "the receiver's mode changed");
    assert_eq!(h.state().atsmini_state()["mode"], "USB");
    save(&mut h, "atsmini_typed_frequency");
}

/// Opens a decoder's page on `source` and starts its band scan.
fn start_band_scan(source: &str, title: &str) -> Harness<'static, App> {
    use egui_kittest::kittest::Queryable;
    let mut h = if source == "atsmini://demo" { atsmini_demo() } else { harness(Some(source)) };
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "{source} did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, title);
    h.get_by_label("🔍  Scan bands").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("🔍  Scan bands").click();
    h
}

/// [`band_scan_finds`] on `source`.
fn band_scan_finds_on(source: &str, title: &str, row: &str) -> Harness<'static, App> {
    use egui_kittest::kittest::Queryable;
    let mut h = start_band_scan(source, title);
    let found = (0..6).any(|_| wait_until(&mut h, |h| h.query_all_by_label_contains(row).next().is_some()));
    assert!(found, "{title}: no {row} row");
    h
}

/// The ATS-Mini (a narrow radio: its 3 kHz of audio) scans FT8 band by band, each band's dial on
/// its own dial in USB, and lists what it decoded with the band; the card says it is slow.
#[test]
fn atsmini_demo_ft8_band_scan() {
    use egui_kittest::kittest::Queryable;
    let mut h = band_scan_finds_on("atsmini://demo", "FT8 / FT4 (weak-signal contacts)", "40 m · 7.074 MHz · ");
    assert!(h.query_by_label_contains("about 1–2 s per band").is_some(), "no note that it is slow");
    save(&mut h, "atsmini_ft8_band_scan");
    h.get_by_label("■  Stop scan").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Scan done").is_some()), "Stop did not end the scan");
}

/// RTTY on the ATS-Mini: the 14.080 MHz station is found through the radio's passband.
#[test]
fn atsmini_demo_rtty_band_scan() {
    use egui_kittest::kittest::Queryable;
    let mut h = band_scan_finds_on("atsmini://demo", "RTTY (radioteletype)", "14.080 MHz · ");
    h.get_by_label("■  Stop scan").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Scan done").is_some()), "Stop did not end the scan");
}

/// A scan on a radio that reaches none of its bands (pagers at 440 and 466 MHz on the ATS-Mini)
/// ends with why, not with "0 found", and lists each band it skipped; the scans that need a wide
/// view are off on it.
#[test]
fn a_scan_the_radio_cannot_tune_says_why() {
    use egui_kittest::kittest::Queryable;
    let mut h = start_band_scan("atsmini://demo", "Pagers (POCSAG / FLEX)");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Nothing could be scanned").is_some()), "no reason given");
    assert!(h.query_by_label_contains("Scan done").is_none(), "it said done");
    assert!(h.query_all_by_label_contains("is not possible on").next().is_some(), "the reason does not say the range");
    assert!(h.query_by_label_contains("Skipped ").is_some(), "the skipped bands are not listed");
    save(&mut h, "atsmini_pager_scan");
}

/// The Band monitor on the ATS-Mini: even a range narrower than its rate is swept, its dial
/// stepped 3 kHz at a time and its meter read, with a note that says how slow that is.
#[test]
fn atsmini_band_monitor_steps_the_dial() {
    use egui_kittest::kittest::Queryable;
    let mut h = atsmini_demo();
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "no Decode tab");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start Band monitor");
    h.get_by_label("Start Band monitor").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start Band monitor").click();
    run_for(&mut h, 200);
    h.state_mut().monitor_range(7.0e6, 7.012e6);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("a sweep steps it 5 times, 3 kHz apart").is_some()), "no note on the steps");
    h.get_by_label("▶  Start watching").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Sweeping (one pass every").is_some()) || wait_until(&mut h, |h| h.query_by_label_contains("Sweeping (one pass every").is_some()), "no pass swept");
    h.get_by_label("Stop watching").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("▶  Start watching").is_some()), "the sweep did not stop");
}

/// The LoRa card's scan on the demo: the Meshtastic band, first of its sub-bands, has traffic.
#[test]
fn lora_band_scan_on_the_demo() {
    let mut h = band_scan_finds("LoRa · Meshtastic · MeshCore", "869.525 MHz · LongFast · ");
    save(&mut h, "lora_band_scan");
}

/// Bluetooth LE at 4 MS/s on the demo: all three advertising channels have adverts; Zigbee's scan
/// hears channel 11, the first of the sixteen.
#[test]
fn ble_and_zigbee_scans_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = band_scan_finds("Bluetooth LE adverts", "Channel 37 · 2402 MHz · ");
    let done = (0..6).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("Scan done").is_some()));
    assert!(done, "the Bluetooth scan did not finish");
    for row in ["Channel 37 · 2402 MHz · ", "Channel 38 · 2426 MHz · ", "Channel 39 · 2480 MHz · "] {
        assert!(h.query_all_by_label_contains(row).next().is_some(), "no {row}");
    }
    save(&mut h, "ble_band_scan");
    drop(h);
    let mut h = band_scan_finds("Zigbee (IEEE 802.15.4)", "Channel 11 · 2405 MHz · ");
    h.get_by_label("■  Stop scan").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Scan done").is_some()), "Stop did not end the scan");
}

/// HF band hopping on the demo: RTTY hops round its dials, the first (14.080 MHz) has a station,
/// and it goes on until stopped.
#[test]
fn hf_band_hopping_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = band_scan_finds("RTTY (radioteletype)", "14.080 MHz · ");
    assert!(h.query_all_by_label_contains("until you stop it").next().is_some(), "no hopping note");
    save(&mut h, "rtty_band_hopping");
    h.get_by_label("■  Stop scan").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Scan done").is_some()), "Stop did not end the hopping");
}

/// The weather-satellite card lists next passes (after a location) and its switch puts every
/// Meteor pass in the Schedule, and takes it out again.
#[test]
fn weather_satellite_passes_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, "Weather satellite pictures");
    assert!(wait_until(&mut h, |h| h.query_by_label("Next passes").is_some()), "no passes card");
    h.get_by_label("Decode every pass by itself").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("Decode every pass by itself").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("the Schedule starts the decoder").is_some()), "the switch did not turn on");
    save(&mut h, "wx_passes");
    h.get_by_label("Decode every pass by itself").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("the Schedule starts the decoder").is_none()), "the switch did not turn off");
}

/// The Monitor on a range wider than the radio sees (96–104 MHz on the demo's 4 MS/s) sweeps it: it
/// borrows the radio, lists the always-on FM stations, fills the overnight watch and the channel
/// bars, and gives the radio back on Stop. Then a narrow range (99–101 MHz) is watched live, with
/// the spectrum running, and still logs the stations.
#[test]
fn monitor_sweeps_wide_ranges_and_watches_narrow_ones_live() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 3000.0));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start Band monitor");
    h.get_by_label("Start Band monitor").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start Band monitor").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Stop watching").is_none(), "started on its own");
    h.state_mut().monitor_range(96e6, 104e6);
    run_for(&mut h, 200);
    assert!(h.query_by_label_contains("it will be swept").is_some(), "no note that it sweeps");
    assert!(h.query_by_label_contains("Not watching yet.").is_some(), "the Live tab does not say how to start");
    // Watch the whole range: its trend, the heatmap and an alert follow from the always-on stations.
    monitor_tab(&mut h, "👁 Watch list");
    h.get_by_label("➕  Watch this range").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("no data yet").is_some(), "no watch item");
    h.get_by_label("▶  Start watching").click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("96.000–104.000 MHz · ").is_some()),
        "not sweeping"
    );
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("% busy · peak").is_some()
            && h.query_by_label_contains("Occupancy heatmap").is_some()),
        "no trend or heatmap"
    );
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "monitor_watch_list");
    }
    monitor_tab(&mut h, "📜 Log");
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains(" MHz ").count() > 0
            && h.query_all_by_label_contains("now").count() > 0),
        "no signal listed"
    );
    assert!(h.query_by_label("Signal timeline").is_some(), "no timeline of the log");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("is active (").is_some()), "no alert");
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains(" 0 channel(s) heard").is_none()),
        "the sweep fed no channel"
    );
    // The radio is out on loan: the spectrum and waterfall show the swept band instead.
    assert_eq!(h.state_mut().swept_view(), Some((100e6, 8e6)), "the spectrum does not show the swept band");
    monitor_tab(&mut h, "📈 Live");
    assert!(h.query_by_label("Channel strengths").is_some(), "no channel bars on the Live tab");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "monitor_swept");
    }
    // The swept band is look-only: a click in the strip under the tab bar tunes nothing.
    let offset = h.state().centre_and_offset().1;
    let r = h.query_by_label("🛡 Survey").map(|n| n.rect()).expect("Survey in the rail");
    let p = egui::Pos2::new(1200.0, r.min.y);
    h.event(egui::Event::PointerMoved(p));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        h.step();
    }
    h.get_by_label("Stop watching").click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label("▶  Start watching").is_some()),
        "the sweep did not stop"
    );
    run_for(&mut h, 300);
    assert_eq!(h.state().centre_and_offset().1, offset, "a click on the swept band tuned the radio");
    assert_eq!(h.state_mut().swept_view(), None, "the swept band stayed on screen after Stop");
    // Narrow: live, and the stations are logged from the live spectrum.
    h.state_mut().monitor_range(99e6, 101e6);
    run_for(&mut h, 200);
    h.get_by_label("▶  Start watching").click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("Watching: 99.000–101.000 MHz").is_some()),
        "not watching live"
    );
    // The station goes on all the time, so it is heard once: the rows heard most often (short
    // fragments of its sidebands) come first, and the window is tall enough to show them all.
    monitor_tab(&mut h, "📜 Log");
    let station = |h: &Harness<'static, App>| {
        h.query_all_by(|n| {
            let mhz = n.label().and_then(|l| l.split_whitespace().next().and_then(|f| f.parse::<f64>().ok()));
            mhz.is_some_and(|f| (f - 100.2).abs() < 0.0125)
        })
        .count()
            > 0
    };
    assert!(wait_until(&mut h, station), "the live log did not list the station at 100.2 MHz");
    // By frequency (the default): one row per channel; then the same channels as rings.
    assert!(h.query_by_label_contains("channel(s) (+").is_some(), "no log by frequency");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "monitor_live");
    }
    h.get_by_label("Rings").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Rings").click();
    run_for(&mut h, 300);
    assert!(h.query_by_label("Signal rings").is_some(), "no rings in the Monitor");
    h.get_by_label("Signal rings").scroll_to_me();
    run_for(&mut h, 200);
    assert!(h.query_all_by_label_contains("dB above the noise · heard").count() > 0, "no channel dots");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "monitor_rings");
    }
}

/// The conversation hunter on the demo's airband (118–128 MHz, swept): the receiver jumps to one
/// of the bursty channels, listens, and the sweep goes on once it is quiet; the always-on
/// 127.825 MHz carrier is never jumped to.
#[test]
fn conversation_hunter_on_the_demo_airband() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_band_monitor(&mut h);
    h.state_mut().monitor_range(118e6, 128e6);
    run_for(&mut h, 200);
    h.get_by_label("Conversation hunter").click();
    run_for(&mut h, 100);
    h.get_by_label("▶  Start watching").click();
    let listening = |h: &Harness<'static, App>| h.query_by_label_contains("Listening on 11").is_some() || h.query_by_label_contains("Listening on 121.").is_some();
    assert!((0..3).any(|_| wait_until(&mut h, listening)), "never jumped to a burst");
    assert!(h.query_by_label("Stop watching").is_some(), "listening does not show as running");
    assert!(h.query_by_label_contains("Conversations: 1 frequency").is_some(), "no activity list");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "conversation_hunter");
    }
    assert!(wait_until(&mut h, |h| h.query_by_label("Hunting: sweeping for a new burst").is_some()), "the sweep did not go on");
    assert!(h.query_all_by_label_contains("127.825").count() == 0, "jumped to the constant carrier");
    h.get_by_label("Stop watching").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("▶  Start watching").is_some()), "did not stop");
}

/// The hunter with a second radio: the demo tab in front keeps sweeping the airband while a second
/// demo tab tunes to the burst and listens.
#[test]
fn conversation_hunter_listens_with_a_second_radio() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    h.state_mut().open_second_demo();
    run_for(&mut h, 300);
    open_band_monitor(&mut h);
    h.state_mut().monitor_range(118e6, 128e6);
    run_for(&mut h, 200);
    h.get_by_label("Conversation hunter").click();
    run_for(&mut h, 100);
    assert!(h.query_by_label("listens").is_some(), "no second-radio choice");
    h.state_mut().hunt_with_tab(1);
    h.get_by_label("▶  Start watching").click();
    let listening = |h: &Harness<'static, App>| h.query_by_label_contains("Listening on 11").is_some() || h.query_by_label_contains("Listening on 121.").is_some();
    assert!((0..3).any(|_| wait_until(&mut h, listening)), "never jumped to a burst");
    let hz = h.state().hunt_listening_hz().expect("listening frequency");
    assert!(wait_until(&mut h, |h| h.state().tab_frequency(1).is_some_and(|f| (f - hz).abs() < 10e3)), "the second radio did not tune to {hz} Hz");
    // This radio never stopped sweeping.
    assert!(h.state().monitor_sweep_running(), "the sweep stopped");
    h.get_by_label("Stop watching").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("▶  Start watching").is_some()), "did not stop");
}

/// A Monitor left running in a tab in the background keeps going: its watch alerts while another
/// tab is in front.
#[test]
fn monitor_keeps_running_in_a_background_tab() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_band_monitor(&mut h);
    run_for(&mut h, 200);
    h.state_mut().monitor_range(96e6, 104e6);
    run_for(&mut h, 200);
    monitor_tab(&mut h, "👁 Watch list");
    h.get_by_label("➕  Watch this range").click();
    run_for(&mut h, 200);
    // The alert comes 2 s after the stations are first heard: by then another tab is in front.
    h.get_by_label("▶  Start watching").click();
    h.step();
    h.get_by_label("Menu").click();
    h.step();
    h.step();
    h.get_by_label_contains("New source tab").click();
    h.step();
    h.step();
    assert!(h.query_by_label("Stop watching").is_none(), "the new tab is not in front");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("is active (").is_some()), "no alert from the tab in the background");
}

/// Drone-links mode (with dwell) on the demo's 868 MHz band labels the LoRa control link and times
/// its packets; then the analog TV
/// card's FPV scan finds the demo's FPV video on Raceband 1, and clicking it starts the decoder.
#[test]
fn drone_links_and_fpv_scan_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start Band monitor");
    h.get_by_label("Start Band monitor").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start Band monitor").click();
    run_for(&mut h, 200);
    h.get_by_label("Drone links").click();
    run_for(&mut h, 200);
    h.get_by_label("868").click();
    run_for(&mut h, 200);
    h.get_by_label("Dwell").click();
    run_for(&mut h, 200);
    // The Drones card on the Decode tab says it too, so there can be more than one.
    assert!(h.query_all_by_label_contains("Receive only: RustSDR listens").count() > 0, "no receive-only note");
    h.get_by_label("▶  Start watching").click();
    // The labels are on the log's rows.
    monitor_tab(&mut h, "📜 Log");
    let labelled = (0..4).any(|_| {
        wait_until(&mut h, |h| {
            h.query_all_by_label_contains("LoRa control link (ELRS/Crossfire-like)")
                .count()
                > 0
                && h.query_all_by_label_contains(" packets/s · ").count() > 0
        })
    });
    assert!(labelled, "no LoRa label");
    h.get_by_label("Stop watching").click();
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label("▶  Start watching")
            .is_some()),
        "the sweep did not stop"
    );
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "drone_links");
    }
    open_page(&mut h, "Analog TV and FPV video");
    // A slow runner can still be drawing the page; open it once more before giving up, and say
    // what was on screen if the button never shows.
    let scan = |h: &Harness<'static, App>| h.query_by_label("🔍  Scan FPV channels").is_some();
    if !wait_until(&mut h, scan) {
        open_page(&mut h, "Analog TV and FPV video");
    }
    assert!(wait_until(&mut h, scan), "no FPV scan button; on screen: {:?}", on_screen(&h));
    h.get_by_label("🔍  Scan FPV channels").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("🔍  Scan FPV channels").click();
    // The card can scroll out of view while the list grows; keep bringing it back.
    // Up to 2 min: under a parallel run the sweep is slow; it always finds R1 once done.
    let done = (0..240 * patience()).any(|_| {
        if let Some(n) = h.query_all_by_label_contains("FPV channels").next().or_else(|| h.query_all_by_label_contains("FPV scan").next()) {
            n.scroll_to_me();
        }
        run_for(&mut h, 500);
        h.query_by_label_contains("Scan done").is_some()
    });
    assert!(done, "the FPV scan did not finish");
    // The result rows sit under the "Scan done" line; bring them into view before looking.
    let found = wait_until(&mut h, |h| {
        if let Some(n) = h.query_by_label_contains("Scan done") {
            n.scroll_to_me();
        }
        if let Some(n) = h.query_by_label_contains("analog   R1 ") {
            n.scroll_to_me();
        }
        h.query_by_label_contains("analog   R1 ").is_some()
    });
    assert!(found, "the FPV scan did not find R1");
    // Let it scroll into view: a row outside the visible area takes no clicks.
    h.get_by_label_contains("analog   R1 ").scroll_to_me();
    run_for(&mut h, 500);
    h.get_by_label_contains("analog   R1 ").click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label("Stop Analog TV and FPV video").is_some()),
        "the video decoder did not start"
    );
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "fpv_scan");
    }
}

/// The ISM card on the demo radio: the presence counter next to it counts the devices heard.
#[test]
fn presence_counter_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start 433 / 868 MHz devices");
    h.get_by_label("Start 433 / 868 MHz devices").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start 433 / 868 MHz devices").click();
    decoder_tab(&mut h, "Settings");
    // The demo devices send every 20–45 s.
    let heard = (0..3).any(|_| {
        wait_until(&mut h, |h| {
            h.query_by_label_contains("new today").is_some()
                && h.query_by_label_contains("This hour: 0 new").is_none()
        })
    });
    assert!(heard, "presence counter counted nothing");
    h.get_by_label_contains("new today").scroll_to_me();
    run_for(&mut h, 200);
    save(&mut h, "presence_counter");
}

/// The Z-Wave and meter cards on the demo radio: Z-Wave nodes on both European channels (the
/// default "all channels": 868.40 and 869.85 MHz at once) and a water meter appear in the table.
#[test]
fn zwave_and_meters_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    // A tall, wide window so every Tools card (here "🔑 Keys") clears the fold and is clickable.
    let mut h = harness_sized(Some("demo"), (2000.0, 1400.0));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    for (card, device) in [
        ("Start Z-Wave smart home", "home E7A12C04 · node 5"),
        ("Start Utility meters (Wireless M-Bus)", "DEM 31415926"),
    ] {
        to_list(&mut h, card);
        h.get_by_label(card).scroll_to_me();
        run_for(&mut h, 200);
        h.get_by_label(card).click();
        confirm_switch(&mut h);
        // The demo sends every 10–12 s.
        let heard = (0..3).any(|_| wait_until(&mut h, |h| h.query_by_label(device).is_some()));
        assert!(heard, "{device} not in the device table");
        if card.contains("Z-Wave") {
            let r3 = (0..3).any(|_| wait_until(&mut h, |h| h.query_by_label("home E7A12C04 · node 12").is_some()));
            assert!(r3, "the 869.85 MHz node was not heard");
            // A decoded sensor value from a command class, not just the frame.
            let temp = (0..3).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("air temperature 21.5 °C").is_some()));
            assert!(temp, "the temperature report was not decoded");
        }
    }
    // The encrypted heat meter's row has a Key button that opens a key field under it; the plain
    // water meter's row has none.
    let key_button = |h: &Harness<'static, App>, id: &str| h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Key for ") && l.contains(id))).count();
    let keyed = (0..3).any(|_| wait_until(&mut h, |h| key_button(h, "27182818") == 1));
    assert!(keyed, "no Key button on the encrypted meter's row");
    assert_eq!(key_button(&h, "31415926"), 0, "a Key button on a plain meter's row");
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Key for ") && l.contains("27182818"))).next().unwrap().click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("The meter's AES key comes from").is_some()), "the row's key editor did not open");
    assert!(h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Key wM-Bus") && l.ends_with("DEM 27182818 AES-128 key"))).count() == 1, "no key field under the row");
    save(&mut h, "meter_row_key");
    // A decoded meter opens into its frame's bits and bytes.
    h.query_all_by_label_contains("⏵ ").next().expect("no row to open").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("The frame's bits (after sync), 64 per row").is_some()), "the meter row did not open");
    assert!(h.query_by_label("Add an AI key in ☰ › Settings › AI analysis to have this pattern explained and its bits decoded.").is_some(), "no AI hint in the opened row");
    save(&mut h, "meter_open");
    // The copy button (in the Table) confirms the click.
    decoder_tab(&mut h, "Table");
    h.query_all_by_label("Copy JSON").next().unwrap().click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Copied").is_some()), "no Copied confirmation");
    save(&mut h, "meters");

    // The encrypted demo heat meter is listed under Decryption keys; a short key is refused.
    // (Tests run without audio, which never writes the secrets file.)
    open_tool(&mut h, "🔑 Keys");
    let listed = (0..3).any(|_| wait_until(&mut h, |h| h.query_all_by_label("DEM 27182818").count() > 0));
    assert!(listed, "the encrypted meter is not under Decryption keys");
    h.get_by_label("Key DEM 27182818 AES-128 key").click();
    run_for(&mut h, 5);
    // The demo heat meter's key is "RustSDR demo key" in ASCII.
    h.get_by_label("Key DEM 27182818 AES-128 key").type_text("5275 7374");
    assert!(wait_until(&mut h, |h| h.query_by_label("needs 32 hex digits (16 bytes)").is_some()), "short key accepted");
    h.get_by_label("Key DEM 27182818 AES-128 key").type_text(" 5344 5220 6465 6D6F 206B 6579");
    run_for(&mut h, 5);
    h.get_by_label("Save key DEM 27182818 AES-128 key").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("•••• saved").is_some()), "key not saved");
    // The decoder gets the key at once: the meter's next frame decrypts.
    let ok = (0..4).any(|_| wait_until(&mut h, |h| h.query_by_label("✔ decrypted").is_some()));
    assert!(ok, "the heat meter did not decrypt with its key");
    save(&mut h, "keys");
}

/// Your location: typed on the Map tab, shown with its locator; satellites are the Map's other view.
#[test]
fn location_on_the_map_and_satellites_apart() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🗺 Map").is_some()), "no Map in the rail");
    h.get_by_label("🗺 Map").click();
    // One button asks for the location; the typed form is behind it.
    assert!(wait_until(&mut h, |h| h.query_by_label("Set your location").is_some()), "no location prompt");
    assert!(h.query_by_label("Type your location").is_none(), "the typed form shows before it is asked for");
    h.get_by_label("Set your location").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Type your location").is_some()), "no location field");
    save(&mut h, "location_form");
    assert!(h.query_by_label("Satellite").is_none(), "satellites on the stations map");
    h.get_by_label("Type your location").click();
    run_for(&mut h, 5);
    h.get_by_label("Type your location").type_text("55°40'34\"N 12°34'06\"E");
    run_for(&mut h, 5);
    h.get_by_label("Set").click();
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("JO65gq").count() > 0),
        "location not set"
    );
    save(&mut h, "location");
    // Your own entry for the station (same NORAD number replaces the built-in one), with its own
    // orbit lines (no download).
    let dir = std::env::temp_dir().join(format!("rustsdr-sats-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("satellites.json"), r#"[{"norad": 25544, "name": "My test sat", "about": "Added in satellites.json.",
        "downlinks": [{"label": "Beacon", "hz": 435500000, "mode": "cw"}],
        "tle": ["1 25544U 98067A   08264.51782528 -.00002182  00000-0 -11606-4 0  2927",
                "2 25544  51.6416 247.4627 0006703 130.5360 325.0288 15.72125391563537"]}]"#).unwrap();
    h.state_mut().set_satellites_dir(dir.clone());
    h.get_by_label("🌍  Satellites").hover();
    run_for(&mut h, 20);
    h.get_by_label("🌍  Satellites").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Satellite").is_some()), "no satellite panel");
    save(&mut h, "satellites");
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("Beacon · 435.500").count() > 0),
        "own satellite's downlink missing"
    );
    assert!(h.query_by_label("Added in satellites.json.").is_some());
    // Its own 2008 orbit is used, not the downloaded one.
    assert!(h.query_all_by_label_contains("Orbit data: 66").next().is_some(), "own orbit lines not used");
    save(&mut h, "satellites_own");
    _ = std::fs::remove_dir_all(dir);
}

/// Calibration end to end on the demo radio: a +10 ppm correction on its perfect crystal makes
/// every signal appear 10 ppm high. Measured on the demo's Morse beacon (a keyed carrier) at 100.42 MHz.
#[test]
fn calibration_finds_the_demo_offset() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()),
        "demo did not open"
    );
    h.state_mut()
        .set_device_settings(serde_json::json!({ "ppm": 10 }));
    side_tab(&mut h, "📡 Radio settings");
    assert!(
        wait_until(&mut h, |h| h.query_by_label("Calibrate…").is_some()),
        "no Calibrate button"
    );
    h.get_by_label("Calibrate…").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("A known station or carrier").is_some()), "window did not open");
    h.get_by_label("A known station or carrier").click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label("▶  Measure").is_some()),
        "window did not open"
    );
    h.state_mut().set_calibration_reference(100.42, false);
    run_for(&mut h, 5);
    // The pointer first, so the tooltip of the button that opened Calibrate is gone.
    h.get_by_label("▶  Measure").hover();
    run_for(&mut h, 20);
    h.get_by_label("▶  Measure").click();
    let done = (0..4).any(|_| wait_until(&mut h, |h| h.state().calibration_result().is_some()));
        assert!(done, "no result");
    let (seen, spread) = h.state().calibration_result().unwrap().unwrap();
    assert!(
        (seen - 10.0).abs() < 1.0 && spread < 0.5,
        "seen {seen:+.2} ppm ±{spread:.2}"
    );
    assert!(wait_until(&mut h, |h| h.query_by_label("Save +0 ppm for this dongle").is_some()), "no Save button");
    h.get_by_label("Save +0 ppm for this dongle").click();
    run_for(&mut h, 20);
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label_contains("Kept for this dongle: +0 ppm")
            .is_some()),
        "not kept"
    );
    save(&mut h, "calibrate");
}

/// The DVB-T card's scan on the demo radio: it sweeps the TV bands, finds the demo's DVB-T
/// multiplex on channel 30 with its settings (and the DVB-T2 one on 38), and a click tunes there.
#[test]
fn dvbt_scan_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, "Digital TV (DVB-T)");
    h.get_by_label("🔍  Scan channels").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("🔍  Scan channels").click();
    let found = (0..8).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("Scan done").is_some()));
    assert!(found, "scan did not finish");
    let t = "ch 30 · 546.0 MHz · DVB-T · 2k 1/8 · 16-QAM 2/3 · cell 0x2A01";
    assert!(h.query_by_label_contains(t).is_some(), "channel 30 not listed");
    assert!(h.query_by_label_contains("ch 38 · 610.0 MHz · DVB-T2").is_some(), "channel 38 not listed");
    h.get_by_label_contains(t).click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label("Stop Digital TV (DVB-T)").is_some()),
        "the receiver did not start"
    );
    save(&mut h, "dvbt_scan");
}

/// The start page leads to the radio diagnostics window (not run here: it would probe real USB radios).
#[test]
fn diagnose_window_opens_from_the_start_page() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 200);
    h.get_by_label("🔍  Radio not listed or not working? Diagnose…").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("▶  Run diagnostics").is_some());
}

/// Real hardware: an RTL-SDR plugged in. Renders it receiving.
/// RUSTSDR_SHOTS=<dir> cargo test --release -p sdr-app --test ui_render live_ -- --ignored
#[test]
#[ignore]
fn live_rtlsdr() {
    let mut h = harness(Some("rtlsdr"));
    run_for(&mut h, 4000);
    save(&mut h, "live_rtlsdr");
    assert!(h.state().running_and_view().0, "the radio did not start");
}

/// Real hardware: runs the diagnostics on whatever USB radios are plugged in.
#[test]
#[ignore]
fn live_diagnose() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 200);
    h.get_by_label("🔍  Radio not listed or not working? Diagnose…").click();
    run_for(&mut h, 100);
    h.get_by_label("▶  Run diagnostics").click();
    for _ in 0..500 {
        run_for(&mut h, 20);
        if h.query_by_label("📋  Copy report").is_some() {
            break;
        }
    }
    save(&mut h, "diagnose");
    assert!(h.query_by_label("📋  Copy report").is_some(), "no report");
}

/// Settings › Assistants (MCP) offers the one-click setups. They are not clicked here: they change
/// other programs' settings.
#[test]
fn assistants_settings_show_install_buttons() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 200);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Settings…").click();
    run_for(&mut h, 200);
    h.get_by_label("✨  Assistants (MCP)").click();
    run_for(&mut h, 300);
    for label in [
        "Let assistants use this radio",
        "Allow assistants to transmit",
        "Add to Claude Desktop",
        "Add to Claude Code",
        "Add to Cursor",
        "Add to VS Code",
        "Copy config JSON",
        "ChatGPT",
    ] {
        assert!(h.query_all_by_label_contains(label).next().is_some(), "{label} is missing");
    }
    save(&mut h, "settings_assistants");
}

/// An assistant drives the app over MCP (HTTP): tunes the demo, reads its RDS, lists the tabs, and
/// is refused when it tries to transmit (off by default).
#[test]
fn assistant_controls_the_app_over_mcp() {
    use serde_json::{Value, json};
    let mut h = harness(Some("demo"));
    run_for(&mut h, 500);
    let token = "test-token-0123456789abcdef";
    let port = h.state_mut().start_mcp_for_test(token).unwrap();
    let client = std::thread::spawn(move || {
        let http = reqwest::blocking::Client::new();
        let url = format!("http://127.0.0.1:{port}/mcp");
        let call = |tool: &str, args: Value| -> Value {
            let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": args } });
            let text = http.post(&url).bearer_auth(token).body(body.to_string()).send().unwrap().text().unwrap();
            serde_json::from_str::<Value>(&text).unwrap()["result"].clone()
        };
        assert_eq!(http.post(&url).body("{}").send().unwrap().status(), 401);
        // The demo's first receiver appears once the app has opened it (slow when tests run in parallel).
        for _ in 0..100 {
            let s = call("get_status", json!({}));
            if !s["structuredContent"]["channels"].as_array().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // 1 MS/s: a slow runner keeps up with it in a debug build; at 2 MS/s the demo falls behind,
        // skips ahead like a radio dropping samples, and RDS never syncs.
        let set = call("set_device_settings", json!({ "sample_rate_hz": 1e6 }));
        assert_eq!(set["isError"], false, "{set}");
        let tuned = call("tune", json!({ "frequency_hz": 100.2e6, "mode": "wfm" }));
        assert_eq!(tuned["isError"], false, "{tuned}");
        // Paged with the cursor, as a client should: without it every call returns the oldest 100,
        // which on a slow machine are all partial RDS updates from before the name was complete.
        let (mut ps, mut since) = (String::new(), 0);
        for _ in 0..120 {
            let r = call("read_events", json!({ "kinds": ["rds"], "since": since }));
            since = r["structuredContent"]["next"].as_u64().unwrap_or(since);
            if let Some(p) = r["structuredContent"]["events"].as_array().unwrap().iter().rev().find_map(|e| e["data"]["ps"].as_str()) {
                ps = p.trim().to_string();
            }
            if ps == "RUSTSDR" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        assert_eq!(ps, "RUSTSDR");
        let tabs = call("list_tabs", json!({}));
        assert_eq!(tabs["structuredContent"]["tabs"][0]["front"], true, "{tabs}");
        let tx = call("transmit", json!({ "mode": "js8", "message": "CQ" }));
        assert_eq!(tx["isError"], true);
        assert!(tx["content"][0]["text"].as_str().unwrap().contains("not allowed assistants to transmit"), "{tx}");
    });
    while !client.is_finished() {
        run_for(&mut h, 100);
    }
    client.join().unwrap();
}

/// With "Allow assistants to transmit" on, an assistant's transmit only stages the message in the
/// Transmit box: nothing goes out until the user presses Send.
#[test]
fn assistant_transmit_only_stages() {
    use egui_kittest::kittest::Queryable;
    use serde_json::{Value, json};
    let mut h = harness(Some("demo"));
    run_for(&mut h, 500);
    let token = "test-token-0123456789abcdef";
    let port = h.state_mut().start_mcp_for_test(token).unwrap();
    h.state_mut().set_station("OZ7TST", "JO65");
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Settings…").click();
    run_for(&mut h, 200);
    h.get_by_label("📡  Transmit (radio)").click();
    run_for(&mut h, 200);
    h.get_by_label("Radio amateur").click();
    run_for(&mut h, 100);
    h.get_by_label("✨  Assistants (MCP)").click();
    run_for(&mut h, 300);
    h.get_by_label("Allow assistants to transmit").click();
    run_for(&mut h, 100);
    let client = std::thread::spawn(move || {
        let http = reqwest::blocking::Client::new();
        let url = format!("http://127.0.0.1:{port}/mcp");
        let call = |tool: &str, args: Value| -> Value {
            let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": args } });
            let text = http.post(&url).bearer_auth(token).body(body.to_string()).send().unwrap().text().unwrap();
            serde_json::from_str::<Value>(&text).unwrap()["result"].clone()
        };
        let started = call("start_decoder", json!({ "decoder": "js8", "band": 0 }));
        assert_eq!(started["isError"], false, "{started}");
        // The decoder's receiver appears a moment later.
        let mut tx = Value::Null;
        for _ in 0..50 {
            tx = call("transmit", json!({ "mode": "js8", "message": "CQ" }));
            if tx["isError"] == false {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        tx
    });
    while !client.is_finished() {
        run_for(&mut h, 100);
    }
    let tx = client.join().unwrap();
    assert_eq!(tx["isError"], false, "{tx}");
    assert_eq!(tx["structuredContent"]["staged"], "CQ", "{tx}");
    assert!(h.query_by_label_contains("press Send to transmit").is_some(), "no toast");
}

/// Opening a source again starts afresh: the old receivers and the decoder stop (none keeps
/// playing without a row), and nothing errors on the way.
#[test]
fn reopening_a_source_stops_its_receivers() {
    use egui_kittest::kittest::Queryable;
    use serde_json::{Value, json};
    let mut h = harness(Some("demo"));
    run_for(&mut h, 500);
    let token = "test-token-0123456789abcdef";
    let port = h.state_mut().start_mcp_for_test(token).unwrap();
    let client = std::thread::spawn(move || {
        let http = reqwest::blocking::Client::new();
        let url = format!("http://127.0.0.1:{port}/mcp");
        let call = |tool: &str, args: Value| -> Value {
            let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": args } });
            let text = http.post(&url).bearer_auth(token).body(body.to_string()).send().unwrap().text().unwrap();
            serde_json::from_str::<Value>(&text).unwrap()["result"]["structuredContent"].clone()
        };
        let ids = |s: &Value| s["channels"].as_array().unwrap().iter().map(|c| c["channel"].as_u64().unwrap()).collect::<Vec<_>>();
        call("start_decoder", json!({ "decoder": "js8", "band": 0 }));
        // Polled, not slept: under load the engine answers late.
        let until = |done: &dyn Fn(&Value) -> bool| {
            let mut s = Value::Null;
            for _ in 0..50 * patience() {
                s = call("get_status", json!({}));
                if done(&s) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            s
        };
        let before = ids(&until(&|s| s["decoders_running"].as_array().is_some_and(|d| !d.is_empty()) && ids(s).len() >= 2));
        call("open_device", json!({ "driver": "demo" }));
        let after = until(&|s| s["decoders_running"] == json!([]) && !ids(s).iter().any(|c| before.contains(c)));
        (before, after)
    });
    while !client.is_finished() {
        run_for(&mut h, 100);
    }
    let (before, after) = client.join().unwrap();
    assert!(before.len() >= 2, "no radio and decoder before: {before:?}");
    let left: Vec<_> = after["channels"].as_array().unwrap().iter().filter(|c| before.contains(&c["channel"].as_u64().unwrap())).collect();
    assert!(left.is_empty(), "old receivers still running: {left:?}");
    assert_eq!(after["decoders_running"], json!([]), "{after}");
    assert_eq!(h.state().decoder_running(), None);
    assert!(h.query_by_label("Dismiss error").is_none(), "an error on the way");
}

/// The Drones card on the demo radio: the demo drone's serial number appears in the drone list.
#[test]
fn drones_card_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    let card = "Start Drones (Remote ID)";
    to_list(&mut h, card);
    h.get_by_label(card).scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label(card).click();
    // The Basic ID comes every 4 s, after the switch to 4 MS/s.
    let heard = (0..3).any(|_| wait_until(&mut h, |h| h.query_by_label("1596DEMODRONE01").is_some()));
    assert!(heard, "the demo drone is not in the list");
    // The table sizes its columns on the next frames.
    run_for(&mut h, 200);
    save(&mut h, "drones");
    // On the map, listed with its height once a position came in.
    h.get_by_label("Show on the map").click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label("1596DEMODRONE01 · 60 m").is_some()),
        "the drone is not on the map"
    );
    assert!(map_tab_on(&h, "🚁  Drones"), "the map is not on the drones");
    save(&mut h, "drones_map");
}

/// Names the demo repeater's talkgroup from the call list; the list then shows the alias.
#[test]
fn digital_directory_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    let start = "Start Digital voice and speech (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)";
    h.get_by_label(start).scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label(start).click();
    // The repeater's group call comes every 30 s.
    let heard = (0..8).any(|_| wait_until(&mut h, |h| h.query_by_label("TG 238").is_some()));
    assert!(heard, "no call to TG 238");
    // New calls push the rows down, so a click can land on the caller's ID in another row: click
    // until the talkgroup's own name field opens, closing any other one (Escape).
    let opened = (0..10).any(|_| {
        if let Some(n) = h.query_by_label("TG 238") {
            n.click();
        }
        run_for(&mut h, 300);
        if h.query_by_label_contains("talkgroup 238").is_some() {
            return true;
        }
        if h.query_by_label("Save").is_some() {
            h.key_press(egui::Key::Escape);
            run_for(&mut h, 100);
        }
        false
    });
        assert!(opened, "no name field");
    // The name field has focus already.
    h.event(eframe::egui::Event::Text("Denmark".into()));
    h.step();
    h.step();
    h.get_by_label("Save").click();
    assert!(
        wait_until(&mut h, |h| h
            .query_by_label_contains("TG 238 (Denmark)")
            .is_some()),
        "alias not shown"
    );
    save(&mut h, "digital_directory");
}

/// Opening a synthetic coherent recording (a target 37 samples = 11.09 km out at +40 Hz) shows the
/// passive radar view, which plays it and lists the detection.
#[test]
fn passive_radar_plays_a_synthetic_recording() {
    use egui_kittest::kittest::Queryable;
    use sdr_radar::recording::{self, Sidecar};
    let (fs, n) = (1e6, 1_000_000);
    let (x, s) = sdr_radar::synth::scene(n, fs, 37, 40.0, 21);
    let dir = std::env::temp_dir().join(format!("rustsdr-radar-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("scene.cf32");
    let meta = Sidecar { format: recording::FORMAT.into(), sample_rate: fs, frequencies: vec![100e6; 2], channels: 2, mode: "coherent".into(), start_unix_s: 0.0, calibration: serde_json::Value::Null };
    std::fs::write(recording::sidecar_path(&file), serde_json::to_string(&meta).unwrap()).unwrap();
    let mut w = std::io::BufWriter::new(std::fs::File::create(&file).unwrap());
    recording::write_block(&mut w, &[&x, &s], n).unwrap();
    drop(w);
    let mut h = harness(Some(file.to_str().unwrap()));
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("Echo at 11.09 km of extra path").is_some()),
        "no detection at 11.09 km"
    );
    assert!(h.query_by_label_contains("nothing is transmitted").is_some());
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "passive_radar");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// "What is this signal?" on a demo signal matches it against a fixture Signal ID database by
/// itself (no network), and a match opens in Signal ID with its details.
#[test]
fn signal_id_what_is_this() {
    use egui_kittest::kittest::Queryable;
    let home = std::env::temp_dir().join(format!("rustsdr-sigid-ui-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&home);
    let db = home.join("sigid");
    for (id, json) in [
        ("1", r#"{"pageid":"1","title":"Everywhere beacon","frequency":[{"value":0},{"value":6000000000}],"modulation":[{"value":"FM"}]}"#),
        ("2", r#"{"pageid":"2","title":"Far away","frequency":[{"value":1}]}"#),
    ] {
        std::fs::create_dir_all(db.join(id)).unwrap();
        std::fs::write(db.join(id).join("signal.json"), json).unwrap();
    }
    std::fs::write(db.join("version"), "v1").unwrap();
    let mut h = harness_sized(None, (1440.0, 1400.0)); // the results list sits below the filters
    h.state_mut().set_sigid_home(home.clone());
    run_for(&mut h, 300);
    h.get_by(|n| {
        n.role() == egui::accesskit::Role::Button && n.label().as_deref() == Some("Learn with the demo")
    })
    .click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "side panel did not appear"
    );
    // Hover first, and once more if a busy machine lost the click.
    let decode = |h: &mut Harness<'static, App>| {
        h.get_by_label("🔍 Decode").hover();
        run_for(h, 20);
        h.get_by_label("🔍 Decode").click();
        wait_until(h, |h| h.query_by_label("Start What is this signal?").is_some())
    };
    assert!(decode(&mut h) || decode(&mut h), "the Decode page did not show What is this signal?");
    to_list(&mut h, "Start What is this signal?");
    h.get_by_label("Start What is this signal?").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start What is this signal?").click();
    let found = wait_until(&mut h, |h| h.query_by_label("Everywhere beacon").is_some());
    assert!(found, "no automatic database match");
    assert!(h.query_by_label("Far away").is_none());
    // Classify it yourself: the signal goes to My signals with its recording and measurements.
    h.get_by_label("💾  Save to My signals").click();
    run_for(&mut h, 300);
    let mine: Vec<_> = std::fs::read_dir(home.join("sigid-mine")).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(mine.len(), 1, "not saved");
    let media = mine[0].join("media");
    assert!(std::fs::metadata(media.join("capture.cf32")).unwrap().len() > 1000, "no recording");
    let info: serde_json::Value = serde_json::from_slice(&std::fs::read(media.join("capture.json")).unwrap()).unwrap();
    assert!(info["rate_hz"].as_f64().unwrap() > 0.0 && info["measurements"]["snr_db"].is_number());
    assert!(media.join("1.png").is_file(), "no waterfall picture");
    assert!(h.query_by_label("Your signal").is_some(), "not opened to name it");
    h.get_by_label("Cancel").click();
    run_for(&mut h, 200);
    // Back to the measurement: Identify's other view; clicking a match brings the database forward.
    h.get_by_label("This signal").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("💾  Save to My signals").is_some(), "not back on the measurement");
    h.get_all_by_label("Everywhere beacon").next().unwrap().click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("0 Hz – 6 GHz").is_some(), "no details");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "signal_id");
        h.state_mut().set_advanced(false);
        run_for(&mut h, 200);
        save(&mut h, "signal_id_simple");
    }
    _ = std::fs::remove_dir_all(&home);
}


/// The digital-voice survey on the demo radio: 438–439 MHz (the default range) finds the DMR
/// repeater with its colour code, "➕ Scan list" puts it on the scan list, and scanning hears it.
#[test]
fn digital_voice_survey_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, "Digital voice and speech (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)");
    h.get_by_label("🔍  Survey").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("🔍  Survey").click();
    // The repeater talks for about 11 s of every 30 s.
    let found = (0..4).any(|_| {
        wait_until(&mut h, |h| {
            // The trunking demo adds more DMR rows in this band, so these labels can repeat.
            h.query_by_label("438.61250").is_some()
                && h.query_all_by_label("DMR").count() > 0
                && h.query_all_by_label("CC 1").count() > 0
        })
    });
    assert!(found, "the survey did not find the DMR repeater");
    // The table is redrawn after every pass, which can swallow a click; try again until it lands.
    let listed = (0..5).any(|_| {
        // Several DMR rows now carry this button; the lowest-frequency row (the repeater) is first.
        if let Some(b) = h.query_all_by_label("➕  Scan list").next() {
            b.click();
        }
        run_for(&mut h, 300);
        h.query_by_label("438.61250 MHz").is_some()
    });
    assert!(listed, "not on the scan list");
    h.get_by_label("■  Stop survey").click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍  Survey").is_some()),
        "the survey did not stop"
    );
    save(&mut h, "dv_survey");
    // Scanning the one-line list starts the decoder there, which hears the repeater's calls.
    h.get_by_label("▶  Scan").click();
    let heard = (0..4).any(|_| wait_until(&mut h, |h| h.query_by_label("DMR · CC 1").is_some()));
    assert!(heard, "the scan heard no DMR call");
    decoder_tab(&mut h, "Settings");
    assert!(h.query_by_label("■  Stop scan").is_some());
}

/// "Save as channel" stores the demo receiver in the channel list (in memory in tests) and lists it.
#[test]
fn save_receiver_as_channel() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h
        .query_by_label("📻  Presets")
        .is_some()));
    h.get_by_label("📻  Presets").click();
    assert!(wait_until(&mut h, |h| h
        .query_by_label("⭐  Save as preset")
        .is_some_and(|b| !b.accesskit_node().is_disabled())));
    h.get_by_label("⭐  Save as preset").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("💾  Save").is_some()));
    // The form comes first: its name field holds the receiver's frequency and mode.
    let name = h.get_all_by_role(Role::TextInput).next().unwrap().value().unwrap();
    assert!(name.contains("MHz") || name.contains("kHz"), "{name:?}");
    let elsewhere = h.query_all_by_role_and_label(Role::Label, &name).count();
    h.get_by_label("💾  Save").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("💾  Save").is_none()), "the form closes");
    run_for(&mut h, 200);
    // The list is filtered to the new channel, which is in it.
    assert_eq!(h.get_by_role(Role::TextInput).value().as_deref(), Some(name.as_str()));
    assert_eq!(h.query_all_by_role_and_label(Role::Label, &name).count(), elsewhere + 1, "{name} is not in the list");
}


/// The DECT card on the demo radio (whole band at 4 MS/s: carriers 4 and 5): both demo bases are
/// counted, and the one in a call shows its encryption.
#[test]
fn dect_card_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    let card = "Start DECT cordless phones (base stations)";
    to_list(&mut h, card);
    h.get_by_label(card).scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label(card).click();
    decoder_tab(&mut h, "Settings");
    let heard = (0..2).any(|_| wait_until(&mut h, |h| h.query_by_label("2 base stations heard").is_some()));
    assert!(heard, "the demo's two DECT bases were not counted");
    decoder_tab(&mut h, "Table");
    assert!(wait_until(&mut h, |h| h.query_by_label("on").is_some()), "no encrypted call shown");
    save(&mut h, "dect");
}


/// Trunked radio on the demo: the Tier III site's talkgroup call is followed from the control
/// channel to its voice channel, and the LRRP report on the control carrier lands in the log.
#[test]
fn trunked_call_followed_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    const CARD: &str = "Start Digital voice and speech (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)";
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0)); // the followed call sits below the card
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, CARD);
    h.get_by_label(CARD).scroll_to_me();
    run_for(&mut h, 200);
    open_page(&mut h, "Digital voice and speech (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)");
    h.get_by_value("DMR repeater (70 cm) · 438.6125 MHz").click();
    run_for(&mut h, 200);
    // The list scrolls: bring the entry into view first.
    h.get_by_label("Trunked DMR Tier III control channel · 438.6375 MHz").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Trunked DMR Tier III control channel · 438.6375 MHz").click();
    run_for(&mut h, 200);
    assert!(h.state_mut().follow_trunk(Some(true)).is_err(), "no digital decoder yet");
    h.get_by_label(CARD).click();
    run_for(&mut h, 200);
    // As an assistant does (the MCP tool follow_trunk): the same switch as the card's.
    let r = h.state_mut().follow_trunk(Some(true)).unwrap();
    assert_eq!(r["following"], true, "{r}");
    // The site repeats every 18 s: the call starts 3 s in, the position report 12 s in.
    decoder_tab(&mut h, "Settings");
    let followed = (0..3).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("Following TG 9").is_some()));
    assert!(followed, "the TG 9 call was not followed");
    let r = h.state_mut().follow_trunk(None).unwrap();
    assert_eq!(r["call"]["to"], 9, "{r}");
    assert!(h.query_by_label_contains("System DMR T3 small 37/3").is_some(), "no system shown");
    decoder_tab(&mut h, "Table");
    let located = (0..3).any(|_| wait_until(&mut h, |h| h.query_all_by_label_contains("55.6761, 12.5683").count() > 0));
    assert!(located, "no LRRP position");
}

/// ADS-B on the demo: starting Aircraft opens the map, and selecting an aircraft opens the
/// cockpit instrument view, whose PFD shows that aircraft's altitude, ground speed and track.
#[test]
fn aircraft_instruments_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start Aircraft (ADS-B)");
    h.get_by_label("Start Aircraft (ADS-B)").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start Aircraft (ADS-B)").click();
    // CPR needs an even+odd frame pair before a position appears: give the demo a few tries.
    let located =
        (0..4).any(|_| wait_until(&mut h, |h| h.query_all_by_label_contains("📍").count() > 0));
    assert!(located, "no located aircraft on the demo");
    // The selected receiver moved onto 1090 MHz with the radio, so the readout says where decoding is.
    let (centre, offset) = h.state().centre_and_offset();
    assert!((centre + offset - 1090e6).abs() < 1.0, "receiver at {} Hz", centre + offset);
    // Selecting the aircraft shows its details; Cockpit on its row opens the instruments.
    h.query_all_by_label_contains("📍").next().unwrap().click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("ICAO address").is_some(), "no details for the selected aircraft");
    assert!(h.query_by_label("Ground speed").is_some(), "no ground speed in the details");
    save(&mut h, "aircraft_detail");
    h.query_all_by_label_contains("Cockpit ").next().unwrap().click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("‹  Back to map").is_some(), "no way back to the map");
    assert!(
        wait_until(&mut h, |h| h.query_by_label("Climb").is_some()),
        "the PFD did not open for the selected aircraft"
    );
    assert!(h.query_by_label("Track").is_some(), "no heading/track gauge");
    assert!(h.query_by_label("Around it (80 NM)").is_some(), "no plan view");
    save(&mut h, "cockpit");
    assert!(
        h.query_all_by_label_contains("ft").next().is_some(),
        "no altitude reading on the PFD"
    );
}

/// The P25 site on the demo grants a Phase 2 (TDMA) call: following the control channel tunes a
/// second receiver to the Phase 2 traffic channel, which decodes it on slot 2, labelled Phase 2.
#[test]
fn p25_phase2_call_followed_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    const CARD: &str = "Start Digital voice and speech (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)";
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0)); // the followed call sits below the card
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, CARD);
    h.get_by_label(CARD).scroll_to_me();
    run_for(&mut h, 200);
    // Open the band list and pick the P25 control channel.
    open_page(&mut h, "Digital voice and speech (DMR, dPMR, NXDN, P25, YSF, D-Star, M17)");
    h.get_by_value("DMR repeater (70 cm) · 438.6125 MHz").click();
    run_for(&mut h, 200);
    h.get_by_label("Trunked P25 control channel · 851.03125 MHz").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Trunked P25 control channel · 851.03125 MHz").click();
    run_for(&mut h, 200);
    h.get_by_label(CARD).click();
    run_for(&mut h, 200);
    decoder_tab(&mut h, "Settings");
    h.get_by_label("Follow trunked calls").click();
    // The site repeats every 18 s; the Phase 2 grant (TG 2002, slot 2) is from 11 s to 16 s.
    let followed = (0..4).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("Following TG 2002").is_some()));
    assert!(followed, "the Phase 2 call was not followed");
    decoder_tab(&mut h, "Table");
    assert!(h.query_all_by_label_contains("Phase 2").count() > 0, "no Phase 2 label in the call list");
}

/// GNSS on the demo: starting the satellite-navigation decoder on L1 acquires the demo's GPS and
/// Galileo satellites and the sky plot shows them with their signal strength.
#[test]
fn gnss_sky_plot_shows_satellites() {
    use egui_kittest::kittest::Queryable;
    const CARD: &str = "Start Satellite navigation (GPS + Galileo)";
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, CARD);
    h.get_by_label(CARD).scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label(CARD).click();
    // Acquisition sweeps every PRN within a fraction of a second; the snapshot event follows ~1 s
    // later. Four or more of the demo's six satellites should come up.
    decoder_tab(&mut h, "Settings");
    let acquired = (0..3).any(|_| {
        wait_until(&mut h, |h| {
            (4..=14).any(|n| h.query_by_label(&format!("{n} satellites")).is_some())
        })
    });
    assert!(acquired, "the demo's GNSS satellites were not acquired");
    decoder_tab(&mut h, "Table");
    // The Decoded view opened on Start: its satellite table and clock panel render the acquired SVs.
    assert!(
        wait_until(&mut h, |h| h.query_by_label("Elevation").is_some()),
        "the sky plot did not show the satellites"
    );
    assert!(h.query_by_label_contains("tracked ·").is_some(), "no satellite count in the clock panel");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "gnss");
    }
}

/// The Inmarsat STD-C EGC card tunes the demo radio to 1537.70 MHz, demodulates the broadcast and
/// the C/N0 + lock indicator reports it has locked onto the carrier.
///
/// This asserts carrier lock, not a decoded message, on purpose: one STD-C TDM frame is 8.64 s, and
/// the real-time demo engine drops a sample block whenever a render stalls past its backlog, which
/// punches a gap into that 8.64 s frame and makes a full UW/Viterbi decode flaky through the UI.
/// The end-to-end message decode off the demo radio is covered reliably by the paced headless test
/// `tests/stdc_engine.rs`; the list rendering and demod wiring are covered here.
#[test]
fn stdc_card_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    // The first click may only add a receiver (the demo asks to press Start again).
    for _ in 0..4 {
        if h.query_by_label("Stop Inmarsat STD-C EGC (maritime safety)").is_some() {
            break;
        }
        to_list(&mut h, "Start Inmarsat STD-C EGC (maritime safety)");
        h.get_by_label("Start Inmarsat STD-C EGC (maritime safety)").scroll_to_me();
        run_for(&mut h, 100);
        h.get_by_label("Start Inmarsat STD-C EGC (maritime safety)").click();
        run_for(&mut h, 300);
    }
    assert!(
        h.query_by_label("Stop Inmarsat STD-C EGC (maritime safety)").is_some(),
        "STD-C decoder did not start"
    );
    // The demod locks onto the demo carrier within a few seconds; the indicator shows it. A decoded
    // broadcast also appears here when a full 8.64 s frame survives the harness (text set below).
    let locked = (0..4).any(|_| {
        wait_until(&mut h, |h| {
            h.query_by_label_contains("Carrier lock").is_some()
                || h.query_by_label_contains("Frame sync").is_some()
                || h.query_all_by_label_contains("NORTH SEA GALE WARNING").count() > 0
        })
    });
    assert!(locked, "STD-C demod did not lock onto the demo carrier");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "stdc");
    }
}

/// Marking a box in the waterfall after the fact: the demo's FM station is pulled out of the kept
/// minute of radio, measured in What is this signal?, then opened as a recording in a new tab.
#[test]
fn mark_a_signal_in_the_waterfall() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    let mark = |h: &mut Harness<'static, App>| {
        h.state_mut().mark((0.0, 0.1), (150e3, 250e3), egui::pos2(600.0, 500.0));
        run_for(h, 100);
    };
    // Off by default: marking says where to turn it on.
    run_for(&mut h, 500);
    mark(&mut h);
    assert!(h.query_by_label_contains("Keep the last minute of radio").is_some(), "no hint to turn the cache on");
    // On: a second of waterfall, then a box over its top tenth around the station 200 kHz up.
    h.state_mut().set_keep_last_minute(true);
    run_for(&mut h, 1500);
    mark(&mut h);
    assert!(h.query_by_label_contains("100 kHz wide").is_some(), "no menu for the box");
    h.get_by_label("🔬  What is this?").click();
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("Signal above noise").is_some()),
        "not measured"
    );
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "mark_measured");
    }
    mark(&mut h);
    h.get_by_label("📼  Open as recording").click();
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("Marked ").count() > 0),
        "the recording tab did not open"
    );
    // It plays: the new tab receives and shows a spectrum.
    assert!(
        wait_until(&mut h, |h| h.state().running_and_view().0 && !h.state().shown_spectrum().is_empty()),
        "the marked recording does not play"
    );
    // At the radio's own level, not blown up to full scale: no false overload warning.
    run_for(&mut h, 500);
    assert!(h.query_by_label_contains("radio overloaded").is_none(), "the marked recording looks overloaded");
    // Closing its tab frees the recording.
    assert!(h.state().memory_files().iter().any(|n| n.starts_with("Marked ")));
    side_tab(&mut h, "🔌 Sources (2)");
    h.get_all_by_label("Close source").last().unwrap().click();
    assert!(
        wait_until(&mut h, |h| !h.state().memory_files().iter().any(|n| n.starts_with("Marked "))),
        "the marked recording is still in memory"
    );
}

/// The Decode tab's search narrows the decoder cards (by name, text or band), says when nothing
/// matches, and ✖ brings them all back; Settings closes with its own button.
#[test]
fn search_decoders_and_close_settings() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(
        wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()),
        "demo did not open"
    );
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    h.get_by_label("Search decoders").click();
    run_for(&mut h, 100);
    h.get_by_label("Search decoders").type_text("1090");
    run_for(&mut h, 200);
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "decoder_search");
    }
    assert!(h.query_by_label("Start Aircraft (ADS-B)").is_some(), "ADS-B not found by 1090");
    assert!(h.query_by_label("Start Morse (CW)").is_none(), "Morse not filtered out");
    h.get_by_label("Search decoders").type_text("zzz");
    run_for(&mut h, 200);
    assert!(h.query_by_label_contains("No decoder matches").is_some());
    h.get_by_label("Clear search").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Start Morse (CW)").is_some(), "not all back after clearing");

    open_tool(&mut h, "⚙ Settings");
    assert!(h.query_by_label("🎯  Tuning").is_some(), "settings did not open");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "settings");
    }
    h.get_by_label("✖  Close settings").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("🎯  Tuning").is_none(), "settings did not close");
}

/// FT8, FT4 and WSPR decodes reach programs that listen to WSJT-X: a heartbeat, a Status with the
/// dial and mode whenever they change, then the Decode or WSPRDecode.
#[test]
fn wsjtx_output_for_ft8_and_wspr() {
    let mut h = harness(Some("demo"));
    // Without a receiver the first start adds one, as on the Decode tab.
    h.state_mut().run_decoder(Some("ft8"));
    run_for(&mut h, 500);
    if h.state().decoder_running() != Some("ft8") {
        h.state_mut().run_decoder(Some("ft8"));
    }
    assert!(wait_until(&mut h, |h| h.state().decoder_running() == Some("ft8")), "FT8 did not start");
    let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    sock.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let to = sock.local_addr().unwrap().to_string();
    let next = || {
        let mut b = [0u8; 2048];
        let n = sock.recv(&mut b).expect("no WSJT-X message");
        (u32::from_be_bytes(b[8..12].try_into().unwrap()), b[..n].to_vec())
    };
    let has = |m: &[u8], s: &str| m.windows(s.len()).any(|w| w == s.as_bytes());
    let ft8 = serde_json::json!({ "mode": "FT8", "text": "CQ K1ABC FN42", "snr_db": -7.0, "dt_s": 0.1, "freq_hz": 1500.0, "utc": 1_700_000_040.0 });
    h.state_mut().decoded_with_wsjtx(&to, "ft8", ft8);
    assert_eq!(next().0, 0, "heartbeat first");
    let (kind, status) = next();
    assert_eq!(kind, 1, "then a Status");
    assert!(u64::from_be_bytes(status[23..31].try_into().unwrap()) > 0, "the Status names the dial");
    assert!(has(&status, "FT8"));
    let (kind, decode) = next();
    assert_eq!(kind, 2, "then the Decode");
    assert!(has(&decode, "CQ K1ABC FN42"));
    // A new mode sends a new Status before the spot.
    let wspr = serde_json::json!({ "call": "K1ABC", "grid": "FN42", "dbm": 37, "snr": -21.0, "freq_hz": 1496.0, "drift": 0.0, "dt_s": 0.5, "time": 1_700_000_040.0 });
    h.state_mut().decoded_with_wsjtx(&to, "wspr", wspr);
    let (kind, status) = next();
    assert!(kind == 1 && has(&status, "WSPR"), "a Status for WSPR");
    let (kind, spot) = next();
    assert!(kind == 10 && has(&spot, "K1ABC"), "then the WSPRDecode");
}

/// The GPS decoder's Table lists the demo's satellites, and Stop there ends it.
#[test]
fn gps_tab() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    // Without a receiver the first start adds one, as on the Decode tab.
    h.state_mut().run_decoder(Some("gnss"));
    run_for(&mut h, 1000);
    h.state_mut().run_decoder(Some("gnss"));
    let shown = (0..3).any(|_| wait_until(&mut h, |h| h.query_by_label("Elevation").is_some()));
    assert!(shown, "no satellite table");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        run_for(&mut h, 3000);
        save(&mut h, "gps");
    }
    // The page's own Stop (the top bar has one too).
    h.get_by_label("Stop Satellite navigation (GPS + Galileo)").click();
    assert!(wait_until(&mut h, |h| h.state().decoder_running().is_none()), "did not stop");
}

/// An undecoded 433/868 MHz transmission opens into its pulse plots and an AI button.
#[test]
fn unknown_pattern_detail() {
    use egui_kittest::kittest::Queryable;
    const CARD: &str = "Start 433 / 868 MHz devices";
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, CARD);
    h.get_by_label(CARD).scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label(CARD).click();
    // Undecoded bursts are in the Signal tab.
    decoder_tab(&mut h, "Signal");
    let heard = (0..6).any(|_| wait_until(&mut h, |h| h.query_all_by_label_contains("unknown pattern").count() > 0));
    assert!(heard, "no undecoded burst listed");
    h.query_all_by_label_contains("unknown pattern").next().unwrap().click();
    run_for(&mut h, 300);
        assert!(h.query_by_label_contains("The whole burst").is_some(), "no pulse plot");
    assert!(h.query_by_label_contains("Marks: ").is_some(), "no timing groups");
    let ai = h.query_by_label("✨  Ask the AI to decode this").is_some() || h.query_by_label_contains("Add an AI key").is_some();
    assert!(ai, "no AI button or hint");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "unknown_pattern");
    }
    // A decoded device opens the same way (its row's protocol in the Table has ⏵, and opens in Signal).
    let n = h.query_all_by_label_contains("The whole burst").count();
    decoder_tab(&mut h, "Table");
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("⏵ ").count() > 0), "no decoded device to open");
    h.query_all_by_label_contains("⏵ ").next().unwrap().click();
    run_for(&mut h, 300);
    assert!(h.query_all_by_label_contains("The whole burst").count() >= n, "no pulse plot for the decoded device");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "decoded_device_pulses");
    }
}

/// Radar with one radio: the demo's FM station, the tab's own radio as the source.
#[test]
fn radar_one_radio_echo_test() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (2000.0, 1400.0));
    run_for(&mut h, 1000);
    open_tool(&mut h, "📡 Radar");
    run_for(&mut h, 300);
    // Every setting explains itself: its first sentence, the rest on hover.
    tool_tab(&mut h, "Radar settings");
    assert!(h.query_by_label_contains("Each picture is made from this much signal").is_some(), "no explanation under the listening time");
    tool_tab(&mut h, "Radar");
    h.get_by_label("▶  Start radar with this radio (speeds only)").click();
    let ran = (0..3).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("MS/s: range bin").is_some()));
    assert!(ran, "the one-radio pipeline did not start");
    assert!(h.query_by_label_contains("No samples").is_none() && h.query_by_label_contains("retuned").is_none());
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Speed across, time downwards").is_some()), "no picture explanation");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        run_for(&mut h, 4000);
        save(&mut h, "radar_one_radio");
    }
}

/// Radar on a GSM mast: Start steps the radio across 935–960 MHz, finds one of the demo's
/// carriers and listens to it.
#[test]
fn radar_finds_a_gsm_mast() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (2000.0, 1400.0));
    run_for(&mut h, 1000);
    open_tool(&mut h, "📡 Radar");
    run_for(&mut h, 300);
    h.get_by_label("Transmitter kind").click();
    run_for(&mut h, 100);
    h.get_by_label("GSM phone mast (935–960 MHz)").click();
    run_for(&mut h, 100);
    h.get_by_label("▶  Start radar with this radio (speeds only)").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Looking for the strongest station").is_some()), "no band search");
    // The demo has carriers on 943.0 and 947.0 MHz (and copies elsewhere in the band).
    let found = (0..8).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("Uses the station your receiver is on, 9").is_some() && h.query_by_label_contains("MHz at 0.205 MS/s").is_some()));
    assert!(found, "no GSM carrier was found and used");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "radar_gsm");
    }
}

/// The demo FIS-B station's rain shower and TFR reach the Map, with a checkbox to hide them.
#[test]
fn uat_fisb_radar_and_tfr_on_the_map() {
    use egui_kittest::kittest::Queryable;
    const CARD: &str = "Start UAT aircraft (978 MHz, USA)";
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    let started = (0..3).any(|_| {
        to_list(&mut h, CARD);
        h.get_by_label(CARD).scroll_to_me();
        run_for(&mut h, 200);
        if let Some(b) = h.query_by_label(CARD) {
            b.click();
        }
        wait_until(&mut h, |h| h.query_by_label("Stop UAT aircraft (978 MHz, USA)").is_some())
    });
    assert!(started, "UAT did not start");
    h.get_by_label("🗺 Map").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Layers  ⏷").is_some()), "no Layers on the map");
    h.get_by_label("Layers  ⏷").hover();
    run_for(&mut h, 20);
    h.get_by_label("Layers  ⏷").click();
    let shown = (0..4).any(|_| wait_until(&mut h, |h| h.query_by_label("FIS-B weather radar and airspace").is_some()));
        assert!(shown, "no FIS-B graphics on the map");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "uat_fisb");
    }
}

/// A decoded row with a position has "View on map", which opens the Map tab there.
#[test]
fn view_on_map_from_a_decoder_row() {
    use egui_kittest::kittest::Queryable;
    const CARD: &str = "Start APRS (radio amateur positions)";
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, CARD);
    h.get_by_label(CARD).scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label(CARD).click();
    let heard = (0..6).any(|_| wait_until(&mut h, |h| h.query_all_by_label("🗺  View on map").count() > 0));
    assert!(heard, "no row with a View on map button");
    h.query_all_by_label("🗺  View on map").next().unwrap().click();
    run_for(&mut h, 500);
    assert!(map_tab_on(&h, "📻  Stations"), "the Map did not open on the stations");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "view_on_map");
    }
    // Switching to another decoder clears the shared list: no APRS lines among the ships.
    to_list(&mut h, "Start Ships (AIS)");
    h.get_by_label("Start Ships (AIS)").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start Ships (AIS)").click();
    confirm_switch(&mut h);
    run_for(&mut h, 500);
    // On the Decoded tab (the map keeps its stations, which is right).
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    assert_eq!(h.query_all_by_label_contains("OZ").count(), 0, "APRS lines stayed after switching to AIS");
    // Back to APRS: its lines come back at once, before the demo sends again. (Under load a click
    // right after scrolling can miss, so it is retried until the card says Stop.)
    let started = (0..3).any(|_| {
        to_list(&mut h, CARD);
        h.get_by_label(CARD).scroll_to_me();
        run_for(&mut h, 200);
        if let Some(b) = h.query_by_label(CARD) {
            b.click();
        }
        confirm_switch(&mut h);
        wait_until(&mut h, |h| h.query_by_label("Stop APRS (radio amateur positions)").is_some())
    });
    assert!(started, "APRS did not start again");
    // Within a second: the demo sends APRS far less often, so these are the lines put aside.
    let back = (0..50).any(|_| {
        run_for(&mut h, 20);
        h.query_all_by_label_contains("OZ").count() > 0
    });
    assert!(back, "the APRS lines did not come back");
}

/// The coastline download for the AIS land-stranding check is reachable from the Stations map's
/// Layers menu — that map carries the GNSS-interference overlay — not only the aircraft map.
#[test]
fn coastline_download_on_the_stations_map() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🗺 Map").click();
    run_for(&mut h, 200);
    // Switch to the Stations map, where AIS spoofing (land-stranding included) is shown.
    h.get_by(|n| n.label().is_some_and(|l| l.starts_with("📻  Stations"))).click();
    run_for(&mut h, 200);
    assert!(map_tab_on(&h, "📻  Stations"), "the map did not switch to the stations");
    assert!(wait_until(&mut h, |h| h.query_by_label("Layers  ⏷").is_some()), "no Layers on the Stations map");
    h.get_by_label("Layers  ⏷").hover();
    run_for(&mut h, 20);
    h.get_by_label("Layers  ⏷").click();
    let shown = (0..4).any(|_| wait_until(&mut h, |h| h.query_by_label("Download coastline").is_some()));
    assert!(shown, "no coastline download on the Stations map Layers");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "stations_layers");
    }
}

/// NAVTEX lists only its own messages by station, even straight after another decoder ran.
#[test]
fn navtex_on_the_demo_after_another_decoder() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    for card in ["Start APRS (radio amateur positions)", "Start NAVTEX (ship warnings)"] {
        to_list(&mut h, card);
        h.get_by_label(card).scroll_to_me();
        run_for(&mut h, 200);
        h.get_by_label(card).click();
        confirm_switch(&mut h);
        let _ = wait_until(&mut h, |h| h.query_all_by_label_contains("RustSDR demo").count() > 0);
    }
    let heard = (0..10).any(|_| wait_until(&mut h, |h| h.query_all_by_label_contains("OERESUND").count() > 0));
    assert!(heard, "the demo NAVTEX warning never showed");
    assert_eq!(h.query_all_by_label_contains("No. ??").count(), 0, "rows without a NAVTEX number");
    assert_eq!(h.query_all_by_label_contains("RustSDR demo").count(), 0, "APRS lines in the NAVTEX view");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "navtex");
    }
}

/// Click a digit of the readout and type: Enter moves to the next digit. The mode label is a menu.
#[test]
fn type_digits_and_pick_a_mode() {
    use eframe::egui::{Event, Key, Modifiers};
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()));
    side_tab(&mut h, "🎧 Receivers (VFO)");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("100.2000 MHz").is_some()), "demo receiver");
    let key = |h: &mut Harness<'static, App>, key| {
        h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.step();
    };
    h.get_by_label("Frequency digit, 100.00 kHz").click();
    h.step();
    h.event(Event::Text("3".into()));
    h.step();
    key(&mut h, Key::Enter);
    h.event(Event::Text("5".into()));
    h.step();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("100.3500 MHz").is_some()), "typed digits did not tune to 100.35 MHz");
    // ⬆/⬇ step the selected (10 kHz) digit.
    key(&mut h, Key::ArrowUp);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("100.3600 MHz").is_some()), "⬆ did not step the digit");
    key(&mut h, Key::ArrowDown);
    key(&mut h, Key::ArrowDown);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("100.3400 MHz").is_some()), "⬇ did not step the digit");
    key(&mut h, Key::Escape);
    // The mode menu.
    let menu = ["WFM ⏷", "NFM ⏷", "USB ⏷", "LSB ⏷", "CW ⏷", "DSB ⏷"].into_iter().find(|l| h.query_by_label(l).is_some()).expect("mode menu");
    h.get_by_label(menu).click();
    run_for(&mut h, 200);
    h.get_by_label("AM").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("AM ⏷").is_some()), "mode did not change to AM");
}

/// A typed frequency the radio cannot reach is refused with its range, and nothing is retuned.
#[test]
fn a_frequency_out_of_range_is_refused() {
    use eframe::egui::{Event, Key, Modifiers};
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()));
    side_tab(&mut h, "🎧 Receivers (VFO)");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("100.2000 MHz").is_some()), "demo receiver");
    // "Hz" next to the readout opens the typed entry.
    h.get_by_label("Hz").click();
    run_for(&mut h, 100);
    h.event(Event::Text("7g".into()));
    h.step();
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    assert!(
        wait_until(&mut h, |h| h.query_by_label_contains("is not possible on this radio: it receives 0.1–6000 MHz").is_some()),
        "no out-of-range message"
    );
    run_for(&mut h, 300);
    assert!(h.query_by_label_contains("100.2000 MHz").is_some(), "the receiver moved");
}

/// Labels containing every one of `parts`.
fn labels_with(h: &Harness<'static, App>, parts: &[&str]) -> usize {
    use egui_kittest::kittest::Queryable;
    h.query_all_by(|n| n.label().or(n.value()).is_some_and(|l| parts.iter().all(|p| l.contains(p)))).count()
}

/// Sweep tab, A and B: sweeping the demo flags its room bug (a steady carrier on 142.35 MHz), the
/// sweep is saved as this place's normal (in a temp folder), and comparing with it does not list
/// the bug as new.
#[test]
fn sweep_room_and_compare_with_normal() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("rustsdr-places-ui-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    h.state_mut().set_places_dir(dir.clone());
    // A one-entry Signal ID database that matches anything, so flagged rows get a guess.
    let db = dir.join("sigid").join("1");
    std::fs::create_dir_all(&db).unwrap();
    std::fs::write(db.join("signal.json"), r#"{"pageid":"1","title":"Everywhere beacon","frequency":[{"value":0},{"value":6000000000}]}"#).unwrap();
    std::fs::write(dir.join("sigid").join("version"), "v1").unwrap();
    h.state_mut().set_sigid_home(dir.clone());
    assert!(wait_until(&mut h, |h| h.query_by_label("🛡 Survey").is_some()), "no Survey in the rail");
    h.get_by_label("🛡 Survey").click();
    run_for(&mut h, 200);
    h.get_by_label("🔎  Sweep this room").click();
    let flagged = (0..4).any(|_| wait_until(&mut h, |h| labels_with(h, &["142.3", "continuous carrier in an odd band"]) > 0));
    assert!(flagged, "the room bug was not flagged");
    assert!(h.query_by_label_contains("Look closer (").is_some(), "no Look closer count");
    assert!(labels_with(&h, &["⚠ ", " · strongest ", "to look closer"]) > 0, "no group with signals to look closer");
    assert!(h.query_all_by_label("🎯  Tune radio").count() > 0, "no Tune radio");
    // The bug's 2nd harmonic (284.7 MHz) is folded under it: open each parent's toggle until it shows.
    let harmonic = |h: &Harness<'static, App>| labels_with(h, &["2nd harmonic of 142.3"]) > 0;
    let opened = (0..300).any(|_| {
        if let Some(toggle) = h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("▶ ") && l.contains("harmonic"))).next() {
            toggle.click();
        }
        run_for(&mut h, 100);
        harmonic(&h)
    });
    assert!(opened, "the room bug's harmonic is not folded under it");
    // Tests have no AI key: the report says how to ask the AI about each signal.
    assert!(h.query_by_label_contains("ask the AI about each signal").is_some(), "no AI hint in the sweep report");
    assert!(h.query_by_label_contains("only record").is_some(), "no limits in the report");
    h.get_by_label("■  Stop the sweep").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("🔎  Sweep this room").is_some()), "the sweep did not stop");
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("Signal ID: Everywhere beacon?").count() > 0), "no Signal ID guess on the flagged rows");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "sweep_room");
        // Simple mode: the filters and the sweep's settings fold under More.
        h.state_mut().set_advanced(false);
        run_for(&mut h, 200);
        save(&mut h, "sweep_room_simple");
        h.state_mut().set_advanced(true);
        run_for(&mut h, 200);
    }
    // Rings: one dot per signal; clicking the bug's dot tunes there with the strength meter.
    h.get_by_label("Rings").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Signal rings").is_some(), "no rings");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "sweep_rings");
    }
    // By its accessibility action: neighbouring dots may overlap it on screen.
    h.get_by(|n| n.label().is_some_and(|l| l.starts_with("142.3") && l.contains("kHz wide"))).click_accesskit();
    assert!(wait_until(&mut h, |h| h.query_by_label("TUNED TO").is_some() && h.query_by_label_contains("Beep, higher when stronger").is_some()), "a dot did not tune with the meter");
    h.get_by_label("List").click();
    run_for(&mut h, 200);

    h.get_by_label("📌 Places").click();
    run_for(&mut h, 200);
    h.get_by_label("📌  Save as normal for this place").click();
    run_for(&mut h, 300);
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("Home.json")).expect("not saved")).unwrap();
    assert!(saved["signals"].as_array().is_some_and(|s| !s.is_empty()) && saved["bins"].as_array().is_some_and(|b| !b.is_empty()));
    assert!(!String::from_utf8_lossy(&std::fs::read(dir.join("Home.json")).unwrap()).contains("BT #"), "a device identity was stored");

    h.get_by_label("Compare with normal").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Compared with normal for Home, saved on").is_some()), "no comparison");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Louder than normal, by frequency").is_some()), "no comparison strip");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "sweep_compare");
    }
    assert!(
        (0..4).any(|_| wait_until(&mut h, |h| labels_with(h, &[" · strongest ", " dB above noise"]) > 0)),
        "the comparison sweep found nothing"
    );
    run_for(&mut h, 2000);
    assert_eq!(labels_with(&h, &["142.3", "new since normal"]), 0, "the bug in the normal picture was listed as new");
    h.get_by_label("■  Stop the sweep").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Compare with normal").is_some()), "the sweep did not stop");
    _ = std::fs::remove_dir_all(&dir);
}

/// Band monitor on its default preset, the European TETRA uplink: the demo's TETRA handset on
/// 382.3 MHz gets 40 dB stronger each minute; the watch shows a trend arrow and alerts within a
/// minute at most.
#[test]
fn band_monitor_tetra_getting_closer() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_band_monitor(&mut h);
    run_for(&mut h, 200);
    // Opening the tab does not start anything: Start does.
    assert!(h.query_by_label("Stop watching").is_none(), "the watch started on its own");
    h.get_by_label("▶  Start watching").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Stop watching").is_some(), "Start did not start the watch");
    assert!(h.query_by_label_contains("no content and no identities").is_some(), "no note");
    let arrow = |h: &Harness<'static, App>| ["⬆  stronger", "➡  steady", "⬇  weaker"].iter().any(|a| h.query_by_label(a).is_some());
    assert!(wait_until(&mut h, arrow), "no trend arrow");
    assert!(h.query_by_label_contains("Signals that count").is_some(), "no kind picker");
    // 5 MHz is wider than the demo's 4 MS/s, so it is swept (a Mini SDR at 8 MS/s watches it live).
    assert!(h.query_by_label_contains("380.000–385.000 MHz · ").is_some(), "TETRA preset not the default");
    let alerted = (0..6).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("A TETRA transmitter is getting closer on 382.").is_some()));
    assert!(alerted, "no TETRA alert");
    assert!(h.query_by_label("Channel strengths").is_some(), "no channel bar chart");
    assert!(h.query_by_label_contains(" 0 channel(s) heard").is_none(), "no channel heard");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "band_monitor");
        h.state_mut().set_advanced(false);
        run_for(&mut h, 200);
        save(&mut h, "band_monitor_simple");
    }
}

/// The video card on "Amateur TV 70 cm · 434.25 MHz": the receiver goes to 434.25 MHz and the demo's
/// AM test card there locks.
#[test]
fn amateur_tv_70cm_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    const CARD: &str = "Start Analog TV and FPV video";
    const BAND: &str = "Amateur TV 70 cm · 434.25 MHz";
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, CARD);
    h.get_by_label(CARD).scroll_to_me();
    run_for(&mut h, 200);
    open_page(&mut h, "Analog TV and FPV video");
    h.get_by_value("FPV Raceband 1 · 5658 MHz").click();
    run_for(&mut h, 200);
    h.get_by_label(BAND).scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label(BAND).click();
    run_for(&mut h, 200);
    h.get_by_label(CARD).click();
    let locked = (0..3).any(|_| wait_until(&mut h, |h| h.query_by_label_contains("Locked · 625/50").is_some()));
    assert!(locked, "no picture on 434.25 MHz");
    assert!(h.query_all_by_label_contains("434.2500 MHz").count() > 0, "the receiver is not on 434.25 MHz");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "atv_70cm");
    }
}

/// Under the waterfall, the colour controls show across the Spectrum page, each explained on hover;
/// 🎨 Colours in the status bar hides and shows them.
#[test]
fn waterfall_colour_gain() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("red = ").is_some()), "no colour strip under the waterfall");
    assert!(h.query_all_by_label_contains("colour gain").count() > 0 && h.query_all_by_label_contains("noise darkness").count() > 0);
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "colours");
    }
    h.get_by_label("🎨  Colours").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("red = ").is_none()), "the strip did not hide");
}

/// The Decode tab is a short catalogue: search on top, suggestions for the frequency, groups of rows;
/// a row's name opens the decoder's page with its card and background text.
#[test]
fn decode_catalogue_and_a_decoder_page() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1100.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 300);
    // The demo opens on FM broadcast (100 MHz): nothing there to suggest besides what is in range.
    assert!(h.query_by_label_contains("AVIATION").is_some(), "no Aviation group");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "decode_catalogue");
    }
    open_page(&mut h, "Aircraft (ADS-B)");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Most airliners broadcast their position").is_some()), "no background text");
    assert!(h.query_by_label("Start Aircraft (ADS-B)").is_some(), "the page has no Start");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "decoder_page");
    }
}

/// Every decoder screen in both modes, for review: the list, a decoder's page before it starts,
/// and its tabs once it runs; starting a second decoder asks first.
#[test]
#[ignore]
fn render_decoder_screens() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()));
    let both = |h: &mut Harness<'static, App>, name: &str| {
        h.state_mut().set_advanced(false);
        run_for(h, 200);
        save(h, &format!("{name}_simple"));
        h.state_mut().set_advanced(true);
        run_for(h, 200);
        save(h, name);
    };
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 300);
    both(&mut h, "dec_list");
    open_page(&mut h, "433 / 868 MHz devices");
    both(&mut h, "dec_page");
    h.get_by_label("Start 433 / 868 MHz devices").click();
    let _ = (0..6).any(|_| wait_until(&mut h, |h| h.query_all_by_label_contains("devices heard").count() > 0 && h.query_all_by_label_contains("⏵ ").count() > 0));
    both(&mut h, "dec_ism_table");
    decoder_tab(&mut h, "Signal");
    both(&mut h, "dec_ism_signal");
    decoder_tab(&mut h, "Settings");
    both(&mut h, "dec_ism_settings");
    for (card, name) in [("Start Satellite navigation (GPS + Galileo)", "dec_gnss"), ("Start JS8 chat", "dec_js8"), ("Start APRS (radio amateur positions)", "dec_aprs")] {
        to_list(&mut h, card);
        h.get_by_label(card).scroll_to_me();
        run_for(&mut h, 200);
        h.get_by_label(card).hover();
        run_for(&mut h, 20);
        h.get_by_label(card).click();
        run_for(&mut h, 200);
        if name == "dec_gnss" {
            save(&mut h, "dec_switch_question");
        }
        confirm_switch(&mut h);
        run_for(&mut h, 4000);
        both(&mut h, name);
    }
    decoder_tab(&mut h, "Map");
    run_for(&mut h, 1000);
    both(&mut h, "dec_aprs_map");
    to_list(&mut h, "Start JS8 chat");
    save(&mut h, "dec_list_running");
}

/// Peak hold and averaging sit under the waterfall; a right-click on the spectrum opens its menu
/// (tune here, a memory, what is this signal, copy, stations here), whose marker entry puts a
/// marker whose frequency and level are listed there, and ✖ removes it.
#[test]
fn spectrum_peak_hold_averaging_and_markers() {
    use egui::{Event, PointerButton, Pos2};
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("Peak hold").is_some()), "no peak hold under the waterfall");
    assert!(h.query_by_label_contains("Right-click the spectrum").is_some());
    h.get_by_label("Peak hold").click();
    run_for(&mut h, 300);
    assert!(h.query_by_label("Clear peaks").is_some(), "peak hold did not turn on");
    let p = Pos2::new(900.0, 250.0);
    h.event(Event::PointerMoved(p));
    h.step();
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: p, button: PointerButton::Secondary, pressed, modifiers: Default::default() });
        h.step();
    }
    assert!(wait_until(&mut h, |h| h.query_by_label("📍  Set a marker here").is_some()), "no right-click menu");
    for entry in ["🎯  Tune here", "⭐  Add a memory…", "🔬  What is this signal?", "📋  Copy the frequency", "Stations here"] {
        assert!(h.query_by_label(entry).is_some(), "no {entry} in the menu");
    }
    h.get_by_label("📍  Set a marker here").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("M1 ").is_some()), "no marker with a level");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "spectrum_markers");
    }
    h.get_by_label("✖").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("M1 ").is_none()), "marker not removed");
}

/// Spectrum and waterfall options: the zoom buttons, then in Settings › Display min hold, a
/// new FFT window (frames keep coming), the line's own range, units, labels and measurements,
/// the waterfall on top with times, rows of the highest level, a stored trace and clearing.
#[test]
fn spectrum_and_waterfall_options_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("+").is_some()), "no zoom buttons on the spectrum");
    h.get_by_label("+").click();
    run_for(&mut h, 200);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Settings…").click();
    run_for(&mut h, 200);
    h.get_by_label("🖥  Display").click();
    run_for(&mut h, 200);
    // A combo box is named like the label in front of it: the widget is the last of the two.
    let click = |h: &mut Harness<'static, App>, label: &str| {
        assert!(wait_until(h, |h| h.query_all_by_label(label).next().is_some()), "no {label} in Settings › Display");
        h.query_all_by_label(label).last().unwrap().scroll_to_me();
        run_for(h, 100);
        h.query_all_by_label(label).last().unwrap().click();
        run_for(h, 100);
    };
    click(&mut h, "FFT window");
    click(&mut h, "Hann");
    let before = h.state().shown_spectrum().to_vec();
    assert!(wait_until(&mut h, |h| h.state().shown_spectrum() != before.as_slice()), "no frames after a new window");
    for label in ["Min hold", "The line has its own level range", "dBm", "Linear scale", "Peak labels", "Measurements", "Status line", "Above the spectrum", "Times", "Highest", "Store trace"] {
        click(&mut h, label);
    }
    click(&mut h, "Line style");
    click(&mut h, "Histogram");
    run_for(&mut h, 1000);
    assert!(h.query_by_label("Clear 1 stored").is_some(), "the trace was not stored");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "spectrum_options");
    }
    click(&mut h, "Clear waterfall");
    click(&mut h, "Waterfall");
    run_for(&mut h, 500);
    assert!(!h.state().shown_spectrum().is_empty());
}

/// Scan the channels shown: on the demo, PMR446 channels 1 and 3 send bursts, so a scan of the
/// PMR446 group stops on one; Stop ends it.
#[test]
fn scan_a_channel_list_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("📻  Presets").is_some()), "demo did not open");
    h.get_by_label("📻  Presets").click();
    run_for(&mut h, 300);
    h.get_by_label("PMR446").click();
    run_for(&mut h, 300);
    h.get_by_label_contains("📡  Scan these").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Scanning ").is_some()), "the scan did not start");
    assert!(h.query_all_by_label("on each").next().is_some() && h.query_all_by_label("stay after").next().is_some(), "no timing sliders");
    // Bursts every 12-14 s, 4 s long; one pass over 16 channels takes about 10 s.
    let stopped = (0..120).any(|_| {
        run_for(&mut h, 500);
        h.query_by_label_contains("Stopped on PMR").is_some()
    });
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "channel_scan");
    }
    assert!(stopped, "the scan never stopped on a PMR446 burst");
    h.get_by_label("⏹  Stop scan").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("📡  Scan these").is_some()), "Stop did not end the scan");
}

/// ⏺ Record in the status bar: the sound you hear and the raw radio (IQ), each to a WAV in the
/// recordings folder (a temp folder here) while the radio keeps running.
/// The Sound tab offers each receiver its own sound output, the main one by default; choosing
/// the main one again changes nothing.
#[test]
fn receiver_sound_output_picker() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    side_tab(&mut h, "🔊 Sound");
    assert!(wait_until(&mut h, |h| h.query_by_label("Selected receiver plays through").is_some()), "no output picker");
    h.get_by_value("Main output").click();
    run_for(&mut h, 200);
    h.get_by_label("Main output").click();
    run_for(&mut h, 200);
    assert!(h.state().rig_outputs().is_empty());
}

#[test]
fn record_sound_and_iq_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("rustsdr-rec-ui-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    let mut h = harness(Some("demo"));
    h.state_mut().set_recordings_dir(dir.clone());
    assert!(wait_until(&mut h, |h| h.query_by_label("⏺  Record").is_some()), "no Record button");
    let files = |kind: &str| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(&dir).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains(kind)).collect()).unwrap_or_default()
    };
    for (item, kind, rate) in [("🔊  Sound (what you hear)", "rustsdr_sound_", 48_000), ("📻  Raw radio (IQ)", "sps.wav", 2_048_000)] {
        h.get_by_label("⏺  Record").click();
        run_for(&mut h, 200);
        h.get_by_label(item).click();
        assert!(wait_until(&mut h, |h| h.query_by_label_contains("⏹  Recording").is_some()), "{item}: did not start");
        run_for(&mut h, 1500);
        h.get_by_label_contains("⏹  Recording").click();
        assert!(wait_until(&mut h, |h| h.query_by_label("⏺  Record").is_some()), "{item}: did not stop");
        let f = files(kind);
        assert_eq!(f.len(), 1, "{item}: {f:?}");
        let wav = hound::WavReader::open(&f[0]).expect("a readable WAV");
        assert_eq!((wav.spec().channels, wav.spec().sample_rate), (2, rate), "{item}");
        assert!(wav.len() > 1000, "{item}: only {} samples", wav.len());
    }
    assert!(files("sps.wav")[0].to_string_lossy().contains("Hz_"), "IQ name lacks the frequency");
    // The selected receiver's own IQ, as SigMF that plays back at the receiver's rate and frequency.
    h.get_by_label("⏺  Record").click();
    run_for(&mut h, 200);
    h.get_by_label("📡  This receiver's IQ (SigMF)").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("⏹  Recording receiver IQ").is_some()), "receiver IQ did not start");
    run_for(&mut h, 1500);
    h.get_by_label_contains("⏹  Recording").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("⏺  Record").is_some()), "receiver IQ did not stop");
    let meta = files(".sigmf-meta");
    assert_eq!(meta.len(), 1, "{meta:?}");
    let info = sdr_core::DeviceInfo { driver: "file".into(), id: meta[0].to_string_lossy().into(), label: String::new() };
    let dev = sdr_plugin_api::DevicePlugin::open(&sdr_dev_file::FileDevices::default(), &info).expect("the SigMF opens");
    assert!(dev.sample_rate() < 2_048_000.0 && dev.frequency() > 0.0, "{} S/s at {} Hz", dev.sample_rate(), dev.frequency());
    assert!(std::fs::metadata(files(".sigmf-data")[0].clone()).unwrap().len() > 10_000);
    _ = std::fs::remove_dir_all(&dir);
}

/// Radio page: the input corrections are on Radio settings for every radio, and IQ over UDP (Share)
/// reaches a listener on this computer while the radio keeps running.
#[test]
fn iq_over_udp_and_input_corrections() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
    side_tab(&mut h, "📡 Radio settings");
    run_for(&mut h, 100);
    for label in ["Swap I/Q", "Remove DC", "IQ balance", "Offset tuning"] {
        assert!(h.query_by_label(label).is_some(), "no {label}");
    }
    h.get_by_label("Remove DC").click();
    assert!(wait_until(&mut h, |h| h.state().device_settings()["dc_block"] == true), "DC removal did not reach the radio");
    // Sending the radio's IQ elsewhere is the Radio page's Share tab.
    side_tab(&mut h, "📤 Share");
    assert!(h.query_by_label("Send").is_some(), "no Send on the Share tab");
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let info = sdr_core::DeviceInfo { driver: "iqudp".into(), id: format!("iqudp://127.0.0.1:{port}?fmt=cs16&rate=2048000"), label: String::new() };
    let mut rx = sdr_plugin_api::DevicePlugin::open(&sdr_dev_rawiq::RawIq("iqudp"), &info).unwrap();
    h.state_mut().start_udp_out(&format!("127.0.0.1:{port}"), sdr_core::iq::IqFormat::Cs16);
    run_for(&mut h, 200);
    assert!(h.query_by_label_contains("Sending IQ (cs16) over UDP to").is_some(), "not sending");
    let mut buf = vec![sdr_core::Complex32::default(); 20_000];
    let n = (0..50).map(|_| { h.step(); rx.read(&mut buf).unwrap() }).find(|&n| n > 0).expect("no IQ arrived");
    let power = buf[..n].iter().map(|s| s.norm_sqr()).sum::<f32>() / n as f32;
    assert!(power > 1e-5, "silent stream: {power}");
    h.get_by_label("Stop").click();
    run_for(&mut h, 100);
    assert!(h.query_by_label("Send").is_some());
    // The selected receiver's own IQ as a loopback, which a raw IQ source opens.
    h.get_by_label("Loopback").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("Loopback").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("goes to loopback://rx").is_some()), "no loopback");
    run_for(&mut h, 300);
    let info = sdr_core::DeviceInfo { driver: "loopback".into(), id: "loopback://rx".into(), label: String::new() };
    let mut lb = sdr_plugin_api::DevicePlugin::open(&sdr_dev_rawiq::RawIq("loopback"), &info).expect("the loopback opens");
    assert!(lb.sample_rate() < 2_048_000.0, "a receiver's rate: {}", lb.sample_rate());
    let n = (0..50).map(|_| { h.step(); lb.read(&mut buf).unwrap() }).find(|&n| n > 0).expect("no receiver IQ arrived");
    assert!(n > 0);
    // The same receiver recorded while its IQ keeps going out.
    let dir = std::env::temp_dir().join(format!("rustsdr-rec-and-out-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    h.state_mut().set_recordings_dir(dir.clone());
    h.get_by_label("⏺  Record").click();
    run_for(&mut h, 200);
    h.get_by_label("📡  This receiver's IQ (SigMF)").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("⏹  Recording receiver IQ").is_some()), "receiver IQ recording did not start");
    run_for(&mut h, 500);
    let n = (0..50).map(|_| { h.step(); lb.read(&mut buf).unwrap() }).find(|&n| n > 0).expect("the loopback stopped while recording");
    assert!(n > 0);
    h.get_by_label_contains("⏹  Recording").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("⏺  Record").is_some()), "recording did not stop");
    let data: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(".sigmf-data")).collect();
    assert!(data.len() == 1 && std::fs::metadata(&data[0]).unwrap().len() > 1000, "{data:?}");
    _ = std::fs::remove_dir_all(&dir);
    h.get_by_label("Stop").click();
    run_for(&mut h, 100);
    assert!(h.query_by_label("Loopback").is_some());
}

/// ⏺ Record in the other formats: raw radio as SigMF (data and metadata) and as `.sdriq` (which the
/// file player opens again), and the sound one file per receiver.
#[test]
fn record_sigmf_sdriq_and_per_receiver_sound() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("rustsdr-rec-fmt-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    let mut h = harness(Some("demo"));
    h.state_mut().set_recordings_dir(dir.clone());
    assert!(wait_until(&mut h, |h| h.query_by_label("⏺  Record").is_some()), "no Record button");
    let files = |ext: &str| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(&dir).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with(ext)).collect()).unwrap_or_default()
    };
    for (fmt, item, ext) in [("sigmf", "📻  Raw radio (IQ)", ".sigmf-data"), ("sdriq", "📻  Raw radio (IQ)", ".sdriq"), ("wav", "🔊  Sound (what you hear)", "Hz.wav")] {
        h.state_mut().set_recording_format(fmt, true);
        h.get_by_label("⏺  Record").click();
        run_for(&mut h, 200);
        h.get_by_label(item).click();
        assert!(wait_until(&mut h, |h| h.query_by_label_contains("⏹  Recording").is_some()), "{fmt}: did not start");
        run_for(&mut h, 1000);
        h.get_by_label_contains("⏹  Recording").click();
        assert!(wait_until(&mut h, |h| h.query_by_label("⏺  Record").is_some()), "{fmt}: did not stop");
        let f = files(ext);
        assert_eq!(f.len(), 1, "{fmt}: {f:?}");
        assert!(std::fs::metadata(&f[0]).unwrap().len() > 10_000, "{fmt}: too short");
    }
    let meta: serde_json::Value = serde_json::from_slice(&std::fs::read(files(".sigmf-meta")[0].clone()).unwrap()).unwrap();
    assert_eq!(meta["global"]["core:datatype"], "ci16_le");
    assert!(meta["captures"][0]["core:frequency"].as_f64().unwrap() > 1e6);
    let dev = sdr_dev_file::FileDevices::default();
    use sdr_plugin_api::DevicePlugin;
    let sdriq = files(".sdriq")[0].display().to_string();
    let d = dev.open(&sdr_core::DeviceInfo { driver: "file".into(), id: sdriq, label: String::new() }).expect("the player opens the .sdriq");
    assert!(d.sample_rate() > 1e6 && d.settings()["length_s"].as_f64().unwrap() > 0.1);
    _ = std::fs::remove_dir_all(&dir);
}

/// Transcript tab: "Include saved days" reads earlier days' transcript.jsonl, and the search
/// filters by words, MHz or mode.
#[test]
fn search_saved_transcripts() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("rustsdr-stt-ui-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("2026-12-01")).unwrap();
    std::fs::write(
        dir.join("2026-12-01").join("transcript.jsonl"),
        concat!(
            r#"{"time":"2026-12-01T10:00:00+01:00","frequency_hz":118105000.0,"mode":"AM","language":"en","text":"Tower, ready for departure","file":null}"#, "\n",
            r#"{"time":"2026-12-01T10:05:00+01:00","frequency_hz":446006250.0,"mode":"NFM","language":"da","text":"Kom ind","file":null}"#, "\n",
        ),
    )
    .unwrap();
    let mut h = harness(Some("demo"));
    h.state_mut().set_transcripts_dir(dir.clone());
    open_tool(&mut h, "💬 Transcript");
    run_for(&mut h, 300);
    h.get_by_label("Include saved days").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Tower, ready for departure").is_some() && h.query_by_label("Kom ind").is_some()), "saved lines not listed");
    save(&mut h, "transcript");
    h.get_by_label("Search transcripts").click();
    run_for(&mut h, 100);
    h.get_by_label("Search transcripts").type_text("446.0");
    assert!(wait_until(&mut h, |h| h.query_by_label("Tower, ready for departure").is_none() && h.query_by_label("Kom ind").is_some()), "MHz search did not filter");
    _ = std::fs::remove_dir_all(&dir);
}

/// Sweep tab › This computer: a suggested frequency retunes the radio; the screen test covers the
/// window with stripes while its load is on, keeps running (marked ♦) while another inner tab is
/// shown, and Stop ends it early with a result.
#[test]
fn own_emissions_screen_test() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🛡 Survey").is_some()), "no Survey in the rail");
    h.get_by_label("🛡 Survey").click();
    run_for(&mut h, 300);
    // The Room page first; the others one click away.
    assert!(h.query_by_label("🔎  Sweep this room").is_some() && h.query_by_label("🔲  Test the screen").is_none(), "not on the Room page");
    h.get_by_label("💻 This computer").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label_contains("defensive testing only").is_some(), "no own-equipment notice");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        h.state_mut().set_advanced(false);
        run_for(&mut h, 200);
        save(&mut h, "emissions_load_test_simple");
        h.state_mut().set_advanced(true);
        run_for(&mut h, 200);
    }
    h.get_by(|n| n.value().is_some_and(|v| v == "Tune the radio to…")).click();
    run_for(&mut h, 200);
    h.get_by_label_contains("241.5 MHz · Screen 2560").click();
    assert!(
        wait_until(&mut h, |h| { let (c, o) = h.state().centre_and_offset(); (c + o - 241.5e6).abs() < 1.0 }),
        "the suggested frequency did not retune"
    );
    run_for(&mut h, 300);
    h.get_by_label("🔲  Test the screen").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("🔲  Test the screen").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("load ON").is_some()), "the test did not start");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "emissions_screen");
    }
    h.get_by_label("🔎 Room").click();
    run_for(&mut h, 500);
    assert!(h.query_by_label("💻 This computer ♦").is_some(), "no running mark on This computer");
    h.get_by_label("💻 This computer ♦").click();
    run_for(&mut h, 1500);
    assert!(h.query_by_label_contains("Testing…").is_some(), "the test stopped when another page was shown");
    h.get_by_label("■  Stop the test").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Stopped early.").is_some()), "Stop did not end it");
    assert!(h.query_by_label_contains("followed the load").is_some(), "no result");
    assert!(h.query_by_label_contains("Waterfall, ").is_some(), "no waterfall");
}

/// This computer › Screen and Keyboard: both show the notice; the demo's test screen is found on
/// 300 MHz; the keyboard lab asks for each key while recording templates.
#[test]
fn own_emissions_screen_and_keyboard_labs() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🛡 Survey").is_some()), "no Survey in the rail");
    h.get_by_label("🛡 Survey").click();
    run_for(&mut h, 300);
    h.get_by_label("💻 This computer").click();
    run_for(&mut h, 200);
    h.get_by_label("Screen").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label_contains("defensive testing only").is_some(), "no notice on Screen");
    h.get_by(|n| n.value().is_some_and(|v| v == "1920 × 1080 (2200 × 1125 total)")).click();
    run_for(&mut h, 200);
    h.get_by_label("The demo radio's test screen (300 MHz)").click();
    assert!(
        wait_until(&mut h, |h| { let (c, o) = h.state().centre_and_offset(); (c + o - 300e6).abs() < 1.0 }),
        "did not tune to the test screen"
    );
    run_for(&mut h, 300);
    h.get_by_label("▶  Start").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Found: frames repeat at 50.0").is_some()), "the test screen was not found");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("16 frames averaged").is_some()), "no picture");
    save(&mut h, "emissions_screen_lab");
    h.get_by_label("■  Stop the picture").click();
    run_for(&mut h, 200);
    h.get_by_label("Keyboard").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label_contains("defensive testing only").is_some(), "no notice on Keyboard");
    h.get_by_label("▶  Listen").click();
    run_for(&mut h, 200);
    h.get_by_label("Record templates").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Press  A  now").is_some()), "no prompt");
    h.get_by_label("Stop recording").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("No templates yet").is_some()), "templates out of nowhere");
    h.get_by_label("■  Stop listening").click();
}

/// This computer › Try them all: it retunes to the first suggested frequency the demo reaches,
/// waits for the radio to settle, runs the test there, and Stop ends the round.
#[test]
fn own_emissions_try_them_all() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🛡 Survey").is_some()), "no Survey in the rail");
    h.get_by_label("🛡 Survey").click();
    run_for(&mut h, 300);
    h.get_by_label("💻 This computer").click();
    run_for(&mut h, 200);
    h.get_by_label("🖥  Processor").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Trying them all: 1 of").is_some()), "the round did not start");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("load ON").is_some() || h.query_by_label_contains("load off").is_some()), "no test after the retune settled");
    save(&mut h, "emissions_try_all");
    h.get_by_label("■  Stop trying").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Trying them all").is_none()), "Stop did not end the round");
}

/// Settings › Display: a band plan, saved channels, distortion and a mask test on the spectrum;
/// Settings › Sound: notification sounds, all off.
#[test]
fn spectrum_band_plan_distortion_and_mask() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Settings…").click();
    run_for(&mut h, 200);
    h.get_by_label("🖥  Display").click();
    run_for(&mut h, 200);
    let combo = |n: &egui_kittest::kittest::AccessKitNode<'_>| n.role() == egui::accesskit::Role::ComboBox && n.label().as_deref() == Some("Band plan");
    h.get_by(combo).click();
    run_for(&mut h, 200);
    h.get_by_label("IARU Region 1").click();
    run_for(&mut h, 200);
    h.get_by(combo).click();
    run_for(&mut h, 200);
    let n = h.get_by_label("IARU Region 1").accesskit_node();
    assert!(n.is_selected() == Some(true) || n.toggled() == Some(egui::accesskit::Toggled::True), "the plan was not chosen: {n:?}");
    h.get_by(combo).click();
    run_for(&mut h, 200);
    h.get_by_label("Distortion").click();
    h.get_by_label("Mask test").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Mask test").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Clear mask").is_some()), "no mask made");
    run_for(&mut h, 500);
    save(&mut h, "spectrum_band_plan_mask");
    h.get_by_label("Clear mask").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Mask test").is_some(), "the mask did not clear");
    h.get_by_label("🎧  Sound").click();
    run_for(&mut h, 200);
    for l in ["Satellite pass alarms", "Device and watch alerts", "JS8 messages for you", "Error notices"] {
        assert!(h.query_by_label(l).is_some_and(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::False)), "{l} is not an unticked switch");
    }
}

/// The Antenna tab: a 2 m dipole by default, live lengths, a ground plane with radials, the spec,
/// and the Yagi, QFH and helix of the same picker.
#[test]
fn antenna_build_spec() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1100.0));
    open_tool(&mut h, "📐 Antenna");
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("50.0 cm").next().is_some()), "no dipole arm length");
    save(&mut h, "antenna_dipole");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        h.state_mut().set_advanced(false);
        run_for(&mut h, 200);
        save(&mut h, "antenna_dipole_simple");
        h.state_mut().set_advanced(true);
        run_for(&mut h, 200);
    }
    h.get_by_label("Quarter-wave ground plane").click();
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("4 × 52.5 cm at 45°").next().is_some()), "no radials");
    save(&mut h, "antenna_groundplane");
    h.get_by_label("Use the tuned frequency").click_accesskit();
    run_for(&mut h, 200);
    save(&mut h, "antenna_tuned");
    // The demo's 100.2 MHz: λ/4 ≈ 75 cm, so the radiator is in the 70s.
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("100.200 MHz").next().is_some()), "tuned frequency not used");
    h.get_by_label("V-dipole (weather satellites)").click();
    run_for(&mut h, 200);
    save(&mut h, "antenna_vdipole");
    h.get_by_label("J-pole").click();
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("above the shorted base").next().is_some()), "no J-pole tap");
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("50–500 MHz").next().is_some()), "no J-pole guide");
    h.get_by_label("Insulated wire").click();
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("insulation × 0.97").next().is_some()), "insulation not applied");
    run_for(&mut h, 200);
    save(&mut h, "antenna_jpole");
    assert!(h.query_by_label("📋  Copy build spec").is_some());
    assert!(h.query_all_by_label_contains("SWR 2 or less from").next().is_some(), "no SWR estimate");
    h.get_by_label("QFH").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("QFH").click_accesskit();
    assert!(wait_until(&mut h, |h| h.query_by_label("Large loop").is_some()), "no QFH");
    h.get_by_label("Yagi").click_accesskit();
    assert!(wait_until(&mut h, |h| h.query_by_label("Director 1").is_some()), "no Yagi");
    assert!(h.query_by_label("📋  Copy build spec").is_none(), "the dipole build spec shows under a Yagi");
    save(&mut h, "antenna_yagi");
    // The helix at the demo's 100.2 MHz: designed, drawn, with a size note and its own spec.
    h.get_by_label("Helix").click_accesskit();
    assert!(wait_until(&mut h, |h| h.query_by_label("Polarisation").is_some()), "no helix");
    assert!(h.query_all_by_label_contains("10 turns, ").next().is_some(), "no helix coil");
    assert!(h.query_all_by_label_contains("large and heavy").next().is_some(), "no helix size note");
    assert!(h.query_by_label("📋  Copy build spec").is_some(), "no helix build spec");
    save(&mut h, "antenna_helix");
    h.get_by_label("J-pole").click_accesskit();
    assert!(wait_until(&mut h, |h| h.query_by_label("📋  Copy build spec").is_some()), "back to the J-pole");
}

/// The Antenna analyser on the demo analyser: the test-signal notice, a sweep of the demo dipole
/// with its lowest SWR, the TDR finding its 10 m of coax, a short/open/load calibration made in
/// the app, and a continuous sweep that stops when the tab closes. The Antenna tab links to it.
#[test]
fn antenna_analyser_on_the_demo() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    open_tool(&mut h, "📐 Antenna");
    h.get_by_label("📉  Measure it with an analyser").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("📉  Measure it with an analyser").click_accesskit();
    assert!(wait_until(&mut h, |h| h.query_by_label("Try the demo analyser").is_some()), "the Antenna tab does not lead to the analyser");
    assert!(h.query_all_by_label_contains("The analyser sends a weak test signal into the antenna").next().is_some(), "no test-signal notice");
    h.get_by_label("Try the demo analyser").click();
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("NanoVNA-H 4 (simulated)").next().is_some()), "the demo analyser did not connect");
    tool_tab(&mut h, "Sweep");
    // 20 m with the band preset of the band plan.
    let combo = |n: &egui_kittest::kittest::AccessKitNode<'_>| n.role() == egui::accesskit::Role::ComboBox && n.label().as_deref() == Some("Amateur band");
    h.get_by(combo).click();
    run_for(&mut h, 200);
    h.get_by_label("20 m").click_accesskit();
    run_for(&mut h, 200);
    let from = |n: &egui_kittest::kittest::AccessKitNode<'_>| n.role() == egui::accesskit::Role::SpinButton && n.value().as_deref() == Some("13.965 MHz");
    assert!(wait_until(&mut h, |h| h.query_by(from).is_some()), "the 20 m preset did not set the span");
    if h.query_by_label("20 m").is_some() {
        h.get_by(combo).click();
        run_for(&mut h, 200);
    }
    h.get_by_label("▶  Sweep once").click();
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("Lowest SWR 1.17").next().is_some()), "no lowest SWR for the demo dipole");
    assert!(h.query_all_by_label_contains("SWR 2:1 from").next().is_some(), "no 2:1 bandwidth");
    save(&mut h, "vna_swr");
    h.get_by_label("Smith").click();
    run_for(&mut h, 100);
    save(&mut h, "vna_smith");
    h.get_by_label("Cable (TDR)").click();
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("Strongest reflection").next().is_some()), "no TDR reading");
    save(&mut h, "vna_tdr");
    // Calibration made here: put each standard on the demo's port and measure it.
    tool_tab(&mut h, "Calibrate");
    h.get_by_label("Made here (short, open, load)").click();
    run_for(&mut h, 100);
    for (load, button) in [("Short", "Measure the short"), ("Open", "Measure the open"), ("50 Ω load", "Measure the load")] {
        h.get_by_label(load).click();
        run_for(&mut h, 50);
        h.get_by_label(button).click();
        assert!(wait_until(&mut h, |h| h.query_by_label(&format!("✔ {button}")).is_some() || h.query_all_by_label_contains("Calibrated for this span").next().is_some()), "{button} did not finish");
    }
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("Calibrated for this span").next().is_some()), "no calibration");
    h.get_by_label("Dipole for 20 m on 10 m of coax").click();
    tool_tab(&mut h, "Sweep");
    h.get_by_label("Sweep continuously").click();
    run_for(&mut h, 300);
    assert!(h.query_all_by_label_contains("Lowest SWR 1.17").next().is_some(), "calibrated sweep differs on the ideal demo");
    // Back to Tools closes the analyser: the sweep stops and it lets go of the analyser.
    h.get_by_label("⬅  Tools").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Try the demo analyser").is_none());
    open_tool(&mut h, "📉 Antenna analyser");
    assert!(wait_until(&mut h, |h| h.query_by_label("Try the demo analyser").is_some()), "still connected after closing the tab");
    tool_tab(&mut h, "Sweep");
    assert!(h.query_by_label("Sweep continuously").is_some_and(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::False)), "continuous sweep still on");
}

/// The start page opens the Antenna analyser with no radio: a NanoVNA needs none.
#[test]
fn start_page_opens_the_antenna_analyser() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    assert!(wait_until(&mut h, |h| h.query_by_label("Measure an antenna").is_some()), "no analyser on the start page");
    h.get_by_label("Measure an antenna").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Try the demo analyser").is_some()), "the analyser did not open");
}

/// Analyse antenna on the demo analyser: one click sweeps everything it covers and says in plain
/// words that the demo dipole is tuned to 20 m.
#[test]
fn analyse_antenna_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    open_tool(&mut h, "📉 Antenna analyser");
    assert!(wait_until(&mut h, |h| h.query_by_label("Try the demo analyser").is_some()), "no analyser tab");
    h.get_by_label("Try the demo analyser").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍  Analyse antenna").is_some()), "no Analyse antenna button");
    h.get_by_label("🔍  Analyse antenna").click();
    let said = |h: &Harness<'static, App>, t: &str| h.query_all_by_label_contains(t).next().is_some();
    assert!((0..6).any(|_| wait_until(&mut h, |h| said(h, "the 20 m amateur band"))), "no plain-words report");
    assert!(said(&h, "Best at 14.2 MHz"), "the dipole's best frequency");
    assert!(h.query_by_label("🔍  Analyse the antenna again").is_some());
    save(&mut h, "vna_analyse");
    // Simple mode: Analyse antenna leads; the sweep and its plots are one click away, on their tab.
    h.state_mut().set_advanced(false);
    run_for(&mut h, 200);
    save(&mut h, "vna_analyse_simple");
    assert!(h.query_by_label("▶  Sweep once").is_none(), "the sweep shows on the Analyse tab");
    tool_tab(&mut h, "Sweep");
    assert!(wait_until(&mut h, |h| h.query_by_label("▶  Sweep once").is_some()), "the Sweep tab does not show the sweep");
}

/// The Antenna analyser with the radio itself: the demo radio's noise bridge scene, a scalar
/// calibration (OPEN, LOAD) and a sweep of the demo dipole, whose lowest SWR lands at its 14.2 MHz
/// resonance; the charts that need phase are greyed out.
#[test]
fn antenna_analyser_with_the_radio_on_the_demo() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    open_tool(&mut h, "📉 Antenna analyser");
    h.get_by_label("Use the radio (noise source and bridge)").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Noise bridge scene").is_some()), "no noise bridge scene on the demo radio");
    h.get_by_label("Noise bridge scene").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("50 Ω load").is_some()), "no loads for the bridge");
    tool_tab(&mut h, "Calibrate");
    for (load, button) in [("Open", "Measure OPEN or SHORT"), ("50 Ω load", "Measure LOAD (50 Ω)")] {
        h.get_by_label(load).click();
        run_for(&mut h, 200);
        h.get_by_label(button).click();
        assert!(wait_until(&mut h, |h| h.query_by_label(&format!("✔ {button}")).is_some()), "{button} did not finish");
    }
    assert!(h.query_all_by_label_contains("Margin: the LOAD reads").next().is_some(), "no margin shown");
    h.get_by_label("Dipole for 20 m on 10 m of coax").click();
    run_for(&mut h, 200);
    tool_tab(&mut h, "Sweep");
    h.get_by_label("▶  Sweep once").click();
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("Lowest SWR").next().is_some()), "no scalar result");
    let summary = h.query_all_by_label_contains("Lowest SWR").next().and_then(|n| n.accesskit_node().label().or_else(|| n.accesskit_node().value())).unwrap_or_default();
    let at: f64 = summary.split(" at ").nth(1).and_then(|t| t.split(" MHz").next()).and_then(|m| m.parse().ok()).unwrap_or(0.0);
    assert!((at - 14.2).abs() < 0.05, "lowest SWR at {at} MHz, not near the dipole's 14.2 MHz: {summary}");
    assert!(h.query_all_by_label_contains("need the phase").next().is_some(), "the phase charts are not explained");
    save(&mut h, "vna_radio");
}

/// The Tools home and every tool page on it, in Advanced and in Simple mode: each card opens its
/// page and the page opens with its title.
#[test]
fn tools_home_and_every_tool_page() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (2000.0, 1400.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
    h.get_by_label("🛠 Tools").click();
    run_for(&mut h, 200);
    save(&mut h, "tools_home");
    let tools = [
        ("💬 Transcript", "transcript"),
        ("🕑 Schedule", "schedule"),
        ("📟 Packet BBS", "packet_bbs"),
        ("🔑 Keys", "keys"),
        ("🎯 Calibrate", "calibrate"),
        ("📊 Level meter", "fox"),
        ("📉 Antenna analyser", "vna"),
        ("📐 Antenna", "antenna"),
        ("🗻 3D spectrogram", "spectro3d"),
        ("📈 SID chart", "sid"),
        ("📡 Radar", "radar"),
        ("🔀 Flowgraph", "flow"),
        ("📶 Transmit", "sdr_tx"),
    ];
    for advanced in [true, false] {
        h.state_mut().set_advanced(advanced);
        for (card, name) in tools {
            open_tool(&mut h, card);
            assert!(wait_until(&mut h, |h| h.query_by_label("⬅  Tools").is_some()), "{card} has no Back row");
            run_for(&mut h, 200);
            save(&mut h, &format!("tool_{name}{}", if advanced { "" } else { "_simple" }));
            h.get_by_label("⬅  Tools").hover();
            run_for(&mut h, 20);
            h.get_by_label("⬅  Tools").click();
            run_for(&mut h, 100);
        }
    }
    save(&mut h, "tools_home_simple");
}

/// The Level meter on the demo: the selected receiver's level, large, with Reset peak; the bug
/// detector's Start below it.
#[test]
fn level_meter_and_bug_detector() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
    open_tool(&mut h, "📊 Level meter");
    assert!(wait_until(&mut h, |h| h.query_by_label("Reset peak").is_some()), "no level meter");
    save(&mut h, "level_meter");
    h.state_mut().set_advanced(false);
    run_for(&mut h, 200);
    save(&mut h, "level_meter_simple");
    tool_tab(&mut h, "Bug detector");
    assert!(wait_until(&mut h, |h| h.query_by_label("▶  Start").is_some()), "no bug detector Start");
    save(&mut h, "bug_detector_simple");
}

/// The Sky tab: a typed location gives the sky map and the Sun's direction; the rotator is off
/// until switched on. The SID chart opens empty.
#[test]
fn sky_map_and_sid_chart() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1100.0));
    open_tool(&mut h, "🔭 Sky");
    assert!(wait_until(&mut h, |h| h.query_by_label("Sky location").is_some()), "no location field");
    h.get_by_label("Sky location").click();
    run_for(&mut h, 5);
    h.get_by_label("Sky location").type_text("55.676, 12.568");
    run_for(&mut h, 5);
    h.get_by_label("Set location").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Control a rotator").is_some()), "no sky after the location");
    assert!(h.query_by_label("Rotator address").is_none(), "rotator settings shown while off");
    h.get_by_label("Control a rotator").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Rotator address").is_some()), "rotator not switched on");
    save(&mut h, "sky");
    h.state_mut().set_advanced(false);
    assert!(wait_until(&mut h, |h| h.query_by_label("Rotator address").is_none()), "rotator settings open in Simple mode");
    save(&mut h, "sky_simple");
    h.state_mut().set_advanced(true);
    open_tool(&mut h, "📈 SID chart");
    assert!(wait_until(&mut h, |h| h.query_by_label("0 minutes logged").is_some()), "no SID chart");
    save(&mut h, "sid");
}

/// Schedule: a job whose window is open starts its decoder on the demo radio; when it ends the
/// decoder stops and the radio is tuned back.
#[test]
fn scheduled_decoding_starts_and_restores() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
    run_for(&mut h, 300);
    let before = h.state().centre_and_offset();
    h.state_mut().schedule_job_now("ft8");
    assert!(wait_until(&mut h, |h| h.state().decoder_running() == Some("ft8")), "job did not start");
    assert!(wait_until(&mut h, |h| h.state().centre_and_offset() != before), "the job did not tune");
    open_tool(&mut h, "🕑 Schedule");
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("Running now: FT8").next().is_some()), "no running line");
    run_for(&mut h, 200);
    save(&mut h, "schedule");
    h.state_mut().schedule_end_now();
    assert!(wait_until(&mut h, |h| h.state().decoder_running().is_none()), "job did not stop");
    assert!(wait_until(&mut h, |h| h.state().centre_and_offset() == before), "tuning not put back");
}

/// JS8 inbox: the demo's DL2XYZ sends `OZ7TST MSG HI`; with OZ7TST as the station's callsign it
/// lands in the 📥 Inbox (kept in a temp file) with the reply JS8Call would send, `DL2XYZ ACK`.
#[test]
fn js8_inbox_and_reply_preview() {
    use egui_kittest::kittest::Queryable;
    let file = std::env::temp_dir().join(format!("rustsdr-js8-inbox-{}.json", std::process::id()));
    _ = std::fs::remove_file(&file);
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    h.state_mut().set_js8_inbox_file(file.clone());
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start JS8 chat");
    h.get_by_label("Start JS8 chat").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start JS8 chat").click();
    // The inbox is in the Send tab, under the transmit box.
    decoder_tab(&mut h, "Send");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Set your callsign to see messages").is_some()), "no callsign hint");
    h.state_mut().set_station("OZ7TST", "JO65");
    // The message repeats every 45 s and takes two 15 s periods, plus decoding in a debug build.
    let seen = (0..8).any(|_| wait_until(&mut h, |h| h.query_all_by_label("DL2XYZ ACK").next().is_some()));
    save(&mut h, "js8_inbox");
    assert!(seen, "no reply preview for DL2XYZ's message");
    assert!(h.query_all_by_label_contains("Message · DL2XYZ").next().is_some(), "no inbox entry");
    assert!(h.query_all_by_label("📋 Copy").next().is_some(), "no copy button");
    // The Send tab and the transmit box's Send: no preview Send button without a licence.
    assert!(h.query_all_by_label("Send").count() <= 2, "a preview Send button without a licence");
    let saved = std::fs::read_to_string(&file).expect("inbox saved in the temp file");
    assert!(saved.contains("OZ7TST") && saved.contains("\"HI\""), "{saved}");
    // The entry's Reply menu starts a reply to the sender in the transmit box.
    h.query_all_by_label_contains("Message · DL2XYZ").next().unwrap().click();
    run_for(&mut h, 200);
    h.get_by_label("↩ Reply ⏷").click();
    run_for(&mut h, 200);
    h.get_by_label("Reply to DL2XYZ").click();
    run_for(&mut h, 200);
    assert_eq!(h.state().tx_text(), "DL2XYZ MSG ");
    // Band hopping moves the receiver into the window's dial, once.
    let dial = h.state().js8_dial().expect("JS8 receiver dial");
    h.state_mut().set_js8_hop(dial + 2_000.0);
    assert!(wait_until(&mut h, |h| h.state().js8_dial().is_some_and(|d| (d - dial - 2_000.0).abs() < 1.0)), "band hopping did not move the receiver");
    _ = std::fs::remove_file(&file);
}

/// A damaged JS8 inbox is kept as `.bad` with an error, not overwritten by the next save.
#[test]
fn a_damaged_js8_inbox_is_moved_aside() {
    use egui_kittest::kittest::Queryable;
    let file = std::env::temp_dir().join(format!("rustsdr-js8-bad-{}.json", std::process::id()));
    let bad = file.with_extension("json.bad");
    std::fs::write(&file, "{ not json").unwrap();
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    h.state_mut().set_js8_inbox_file(file.clone());
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start JS8 chat");
    h.get_by_label("Start JS8 chat").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start JS8 chat").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Dismiss error").is_some()), "no error shown");
    assert_eq!(std::fs::read_to_string(&bad).ok().as_deref(), Some("{ not json"), "not kept aside");
    assert!(!file.exists());
    _ = std::fs::remove_file(&bad);
}

/// Band monitor with this computer's Bluetooth: a device heard at -90 dBm and then at -60 dBm is
/// listed by its session label and alerts as getting closer (no radio needed).
#[test]
fn band_monitor_bluetooth_device_getting_closer() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_band_monitor(&mut h);
    run_for(&mut h, 200);
    h.get_by_label("This computer's Bluetooth").click();
    run_for(&mut h, 200);
    h.get_by_label("▶  Start watching").click();
    run_for(&mut h, 200);
    h.state_mut().inject_ble("BT #7", "Test tag", -90.0, 30.0);
    run_for(&mut h, 200);
    h.state_mut().inject_ble("BT #7", "Test tag", -60.0, 0.0);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("A Bluetooth device (other Bluetooth device · Test tag, BT #7) is getting closer").is_some()), "no alert");
    assert!(h.query_by_label("BT #7").is_some() && h.query_by_label("-60 dBm").is_some(), "device row missing");
    run_for(&mut h, 200);
    save(&mut h, "band_monitor_bt");
}

/// Band monitor with Wi-Fi scans (the Mac's own Wi-Fi): a network heard at -85 dBm and then at
/// -55 dBm is listed by its session label and alerts as getting closer.
#[test]
fn band_monitor_wifi_network_getting_closer() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_band_monitor(&mut h);
    run_for(&mut h, 200);
    h.get_by_label(if cfg!(target_os = "macos") { "Wi-Fi (nearby networks)" } else { "Wi-Fi (monitor-mode dongle)" }).click();
    run_for(&mut h, 200);
    h.get_by_label("▶  Start watching").click();
    run_for(&mut h, 200);
    let scan = |rssi: i32| serde_json::json!({ "networks": [
        { "id": "Wi-Fi #3", "ssid": "Cafe", "channel": 6, "band": "2.4 GHz", "rssi_dbm": rssi },
        { "id": null, "channel": 36, "band": "5 GHz", "rssi_dbm": -77 },
    ]});
    h.state_mut().inject_wifi_scan(scan(-85), 30.0);
    run_for(&mut h, 200);
    h.state_mut().inject_wifi_scan(scan(-55), 0.0);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("A Wi-Fi network (Cafe · channel 6, 2.4 GHz, Wi-Fi #3) is getting closer").is_some()), "no alert");
    assert!(h.query_by_label("Wi-Fi #3").is_some() && h.query_by_label("-55 dBm").is_some(), "network row missing");
    assert!(h.query_by_label("5 GHz channel 36").is_some(), "per-channel row missing");
    run_for(&mut h, 200);
    save(&mut h, "band_monitor_wifi");
}

/// First start: the disclaimer covers the app until accepted, the answer goes to the log, and it
/// is not asked again once accepted.
#[test]
fn disclaimer_asked_once() {
    use egui_kittest::kittest::Queryable;
    let log = std::env::temp_dir().join(format!("rustsdr-ui-disclaimer-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let mut h = harness(None);
    h.state_mut().ask_disclaimer(log.clone());
    run_for(&mut h, 100);
    assert!(h.query_by_label("Before you start").is_some(), "no disclaimer");
    assert!(h.query_by_label_contains("licence or permission").is_some(), "no permission text");
    h.get_by_label("I understand and accept").click();
    run_for(&mut h, 100);
    assert!(h.query_by_label("Before you start").is_none(), "still shown after accepting");
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("accepted disclaimer v1"), "not logged: {text}");
    h.state_mut().ask_disclaimer(log.clone());
    run_for(&mut h, 100);
    assert!(h.query_by_label("Before you start").is_none(), "asked again after accepting");
    let _ = std::fs::remove_file(&log);
}

/// Bench instruments: the panel opens from the menu as a tab, Send queries a (fake) SCPI
/// instrument on a local TCP port and shows its reply.
#[test]
fn scpi_panel_queries_an_instrument() {
    use egui_kittest::kittest::Queryable;
    use std::io::{BufRead, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut w = s.try_clone().unwrap();
            for line in std::io::BufReader::new(s).lines().map_while(Result::ok) {
                if line == "*IDN?" {
                    w.write_all(b"FAKE,ANALYSER,1,0.1\n").unwrap();
                }
            }
        }
    });
    let mut h = harness(None);
    run_for(&mut h, 200);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Bench instruments (SCPI)").click();
    run_for(&mut h, 300);
    assert!(h.query_by_label("Read the spectrum analyser's marker").is_some(), "helpers missing");
    h.state_mut().set_scpi_address(&addr);
    run_for(&mut h, 100);
    h.get_by_label("Send").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("< FAKE,ANALYSER,1,0.1").is_some()), "no reply shown");
    save(&mut h, "scpi");
}

/// A tool borrows the radio and the listening receiver (GNSS retunes to 1575 MHz and sets NFM with
/// a 2 MHz filter): when the last one stops, the radio is back where it was, so the next thing heard
/// is the station you were on, not wideband noise.
#[test]
fn stopping_a_tool_gives_the_radio_back() {
    let mut h = harness(Some("demo"));
    let (before, at) = (h.state().receiver_mode_and_width().unwrap(), h.state().centre_and_offset());
    // Waits on each change, not a fixed time: under load the engine applies them late.
    h.state_mut().run_decoder(Some("gnss"));
    let gnss = |h: &Harness<'static, App>| h.state().receiver_mode_and_width() == Some(("Nfm".to_string(), 2e6)) && h.state().centre_and_offset() != at;
    assert!(wait_until(&mut h, gnss), "{:?} {:?}", h.state().receiver_mode_and_width(), h.state().centre_and_offset());
    let by_gnss = h.state().radio_in_use();
    // Switching tools keeps the first "before", not the one GNSS left.
    h.state_mut().run_decoder(Some("aprs"));
    assert!(wait_until(&mut h, |h| { let u = h.state().radio_in_use(); !u.is_empty() && u != by_gnss }), "{:?}", h.state().radio_in_use());
    h.state_mut().run_decoder(None);
    let back = |h: &Harness<'static, App>| {
        let now = h.state().centre_and_offset();
        h.state().receiver_mode_and_width() == Some(before.clone()) && (now.0 - at.0).abs() < 1.0 && (now.1 - at.1).abs() < 1.0
    };
    assert!(wait_until(&mut h, back), "{:?} {:?} vs {before:?} {at:?}", h.state().receiver_mode_and_width(), h.state().centre_and_offset());
}

/// One thing uses the radio at a time: starting aircraft (ADS-B) stops GPS, and the status bar
/// says what has the radio.
#[test]
fn starting_a_tool_stops_the_one_using_the_radio() {
    let mut h = harness(Some("demo"));
    h.state_mut().run_decoder(Some("gnss"));
    run_for(&mut h, 200);
    assert_eq!(h.state().radio_in_use().len(), 1, "{:?}", h.state().radio_in_use());
    h.state_mut().run_decoder(Some("adsb"));
    run_for(&mut h, 200);
    assert_eq!(h.state().radio_in_use(), ["Aircraft (ADS-B)"]);
    use egui_kittest::kittest::Queryable;
    h.get_by_label("Radio: Aircraft (ADS-B)");
    h.get_by_label("Stop radio use").click();
    run_for(&mut h, 500);
    assert!(h.state().radio_in_use().is_empty(), "{:?}", h.state().radio_in_use());
    // Stopped while still starting (its channel not added yet): it stays stopped.
    h.state_mut().run_decoder(Some("adsb"));
    h.state_mut().run_decoder(None);
    run_for(&mut h, 500);
    assert!(h.state().radio_in_use().is_empty(), "{:?}", h.state().radio_in_use());
}

/// Watching the airband sets the listening receiver to AM (the mode of the airband channels), so a
/// signal clicked in the monitor is heard right; it is back as it was when the watch stops.
#[test]
fn watching_the_airband_listens_in_am() {
    let mut h = harness(Some("demo"));
    let before = h.state().receiver_mode_and_width().unwrap();
    open_band_monitor(&mut h);
    run_for(&mut h, 200);
    h.state_mut().watch_band(Some("Airband"));
    run_for(&mut h, 300);
    assert_eq!(h.state().receiver_mode_and_width().unwrap().0, "Am");
    h.state_mut().watch_band(None);
    run_for(&mut h, 3000);
    assert!(h.state().radio_in_use().is_empty(), "{:?}", h.state().radio_in_use());
    assert_eq!(h.state().receiver_mode_and_width().unwrap(), before);
}

/// A data decoder mutes its receiver, but M (or the speaker) unmutes it anyway and it stays heard
/// while the decoder runs; the next decoder starts muted again.
#[test]
fn a_decoder_mute_can_be_lifted() {
    let mut h = harness(Some("demo"));
    h.state_mut().run_decoder(Some("aprs"));
    run_for(&mut h, 300);
    assert_eq!(h.state().selected_volume(), 0.0);
    h.key_press(egui::Key::M);
    run_for(&mut h, 100);
    assert!(h.state().selected_volume() > 0.0, "still muted");
    run_for(&mut h, 200);
    assert!(h.state().selected_volume() > 0.0, "muted again by itself");
    h.state_mut().run_decoder(None);
    h.state_mut().run_decoder(Some("aprs"));
    run_for(&mut h, 300);
    assert_eq!(h.state().selected_volume(), 0.0);
}

/// Meshtastic on the demo radio: without a channel key the node's packets show as encrypted and
/// the page says how to read them; one click adds the public LongFast channel and the decoder,
/// restarted with it, reads the node's info, position and text.
#[test]
fn meshtastic_reads_with_the_public_channel_key() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    h.state_mut().run_decoder(Some("lora"));
    let heard = (0..4).any(|_| wait_until(&mut h, |h| h.query_all_by_label_contains("none of your saved keys fits it").next().is_some()));
    assert!(heard, "no encrypted Meshtastic packet heard");
    assert!(h.query_by_label_contains("No mesh channel keys yet").is_some(), "no hint about keys");
    assert!(h.query_by_label_contains("LoRa packets on this preset").is_some(), "no count of packets heard");
    h.query_all_by_label("🔑  Decryption keys").next().unwrap().click();
    assert!(wait_until(&mut h, |h| h.query_by_label("➕  Public Meshtastic channel (LongFast)").is_some()), "no public channel button");
    // The mesh section may sit below the fold of the keys view.
    h.get_by_label("➕  Public Meshtastic channel (LongFast)").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("➕  Public Meshtastic channel (LongFast)").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Meshtastic · LongFast").is_some()), "channel not saved");
    h.get_by_label("🔍 Decode").click();
    let read = (0..6).any(|_| wait_until(&mut h, |h| ["nodeinfo", "position", "Hello mesh"].iter().any(|w| h.query_all_by_label_contains(w).next().is_some())));
    assert!(read, "nothing decrypted with the public key");
}

/// Automatic calibration on the demo radio: with a +10 ppm correction every FM station appears
/// 10 ppm high, and one click measures that on the stations in view, with no frequency typed.
#[test]
fn calibration_on_fm_stations_needs_no_frequency() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
    h.state_mut().set_device_settings(serde_json::json!({ "ppm": 10 }));
    side_tab(&mut h, "📡 Radio settings");
    assert!(wait_until(&mut h, |h| h.query_by_label("Calibrate…").is_some()), "no Calibrate button");
    h.get_by_label("Calibrate…").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("⚡  Measure on FM stations").is_some()), "no automatic button");
    h.get_by_label("⚡  Measure on FM stations").hover();
    run_for(&mut h, 20);
    h.get_by_label("⚡  Measure on FM stations").click();
    let done = (0..8).any(|_| wait_until(&mut h, |h| h.state().calibration_result().is_some()));
    assert!(done, "no result");
    let (seen, spread) = h.state().calibration_result().unwrap().unwrap();
    assert!((seen - 10.0).abs() < 1.5 && spread < 1.0, "seen {seen:+.2} ppm ±{spread:.2}");
    assert!(wait_until(&mut h, |h| h.query_by_label("Save +0 ppm for this dongle").is_some()), "no Save button");
    // A phone mast, measured from here (the demo has a GSM cell on the first channel).
    h.get_by_label("◀  Back").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("A mobile phone mast (most precise)").is_some()), "no step 1");
    h.get_by_label("A mobile phone mast (most precise)").click();
    let mast = (0..2).any(|_| {
        if let Some(b) = h.query_by_label("Measure on a phone mast") {
            b.scroll_to_me();
        }
        run_for(&mut h, 5);
        if let Some(b) = h.query_by_label("Measure on a phone mast") {
            b.click();
        }
        wait_until(&mut h, |h| h.query_by_label("Apply").is_some())
    });
    assert!(mast, "no phone-mast result in Calibrate");
    h.state_mut().run_decoder(None);
    // GPS L1: the decoder starts from here and waits for a position (the demo sends no orbits).
    // Without a receiver the first press adds one, as on the Decode tab.
    assert!(wait_until(&mut h, |h| h.query_by_label("◀  Back").is_some()), "no Back");
    h.get_by_label("◀  Back").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("GPS satellites").is_some()), "no step 1");
    h.get_by_label("GPS satellites").click();
    let waiting = (0..2).any(|_| {
        if let Some(b) = h.query_by_label("Start the GPS decoder") {
            b.scroll_to_me();
        }
        run_for(&mut h, 5);
        if let Some(b) = h.query_by_label("Start the GPS decoder") {
            b.click();
        }
        wait_until(&mut h, |h| h.query_by_label_contains("Waiting for a position fix").is_some())
    });
    assert!(waiting, "GPS section not waiting for a fix");
}

/// Every decoder on the demo radio, started from the Decode tab as a user would: each must
/// decode something on its first band. Prints what each one heard, for a look by eye.
/// `cargo test --release -p sdr-app --test ui_render every_decoder -- --ignored --nocapture`
#[test]
#[ignore]
fn every_decoder_decodes_on_the_demo_radio() {
    let only = std::env::var("RUSTSDR_DECODERS").ok();
    let mut ids: Vec<&str> = App::decoder_ids();
    ids.push("adsb");
    // DJI DroneID needs 15.36 MS/s; the demo radio stops at 4.
    ids.retain(|id| *id != "droneid");
    ids.retain(|id| only.as_deref().is_none_or(|o| o.split(',').any(|x| x == *id)));
    let secs = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let status = |k: &str| k.ends_with("_status") || matches!(k, "lora_heard" | "ism_raw" | "level" | "rds" | "mpx");
    let report: Vec<(String, bool)> = std::thread::scope(|sc| {
        let jobs: Vec<_> = ids
            .iter()
            .map(|&id| {
                sc.spawn(move || {
                    let mut h = harness(Some("demo"));
                    run_for(&mut h, 1000);
                    let before = h.state().event_kinds();
                    // The demo has no Meteor LRPT signal; its APT picture is on the card's third band.
                    if id == "wxsat" {
                        h.state_mut().choose_band(id, "NOAA APT");
                    }
                    // Its only time signal is TDF.
                    if id == "timesig" {
                        h.state_mut().choose_band(id, "TDF");
                    }
                    // Without a receiver the first start adds one, as on the Decode tab.
                    h.state_mut().run_decoder(Some(id));
                    run_for(&mut h, 1000);
                    h.state_mut().run_decoder(Some(id));
                    let new = |h: &Harness<'static, App>| {
                        h.state().event_kinds().into_iter().filter(|(k, (n, _))| !status(k) && before.get(k).is_none_or(|b| b.0 < *n)).collect::<Vec<_>>()
                    };
                    let t = std::time::Instant::now();
                    // WSPR decodes once per 2-minute period, after the transmission ends.
                    while t.elapsed().as_secs() < 300 && new(&h).is_empty() {
                        run_for(&mut h, 500);
                    }
                    run_for(&mut h, secs("RUSTSDR_AFTER_S", 4) * 1000);
                    let heard = new(&h);
                    let mut out = format!("== {id} after {:.0} s: {}\n", t.elapsed().as_secs_f32(), if heard.is_empty() { "NOTHING DECODED" } else { "ok" });
                    for (k, (n, mut p)) in h.state().event_kinds() {
                        // Long lists (constellations, pulse trains) hide the rest of the line.
                        if let Some(o) = p.as_object_mut() {
                            o.retain(|_, v| v.as_array().is_none_or(|a| a.len() <= 12));
                        }
                        let mut s = p.to_string();
                        s.truncate(s.char_indices().nth(260).map_or(s.len(), |c| c.0));
                        out += &format!("   {k} ×{n}: {s}\n");
                    }
                    for l in h.state().decoded_lines().iter().take(6) {
                        out += &format!("   | {l}\n");
                    }
                    (out, !heard.is_empty())
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().unwrap()).collect()
    });
    for (r, _) in &report {
        println!("{r}");
    }
    let failed: Vec<&str> = report.iter().zip(&ids).filter(|(r, _)| !r.1).map(|(_, id)| *id).collect();
    assert!(failed.is_empty(), "decoded nothing: {failed:?}");
}

/// Flowgraph: the NFM example loads from Examples and runs on the demo's receiver as its decoder,
/// with live probe updates; Stop lets the radio go.
#[test]
fn flowgraph_runs_the_nfm_example_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "🔀 Flowgraph");
    h.get_by_label("Examples ⏷").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("NFM receiver to audio").is_some()), "no NFM example");
    h.get_by_label("NFM receiver to audio").click();
    run_for(&mut h, 200);
    h.get_by_label("▶ Run on receiver").click();
    assert!(wait_until(&mut h, |h| h.state().decoder_running() == Some("flow")), "the flowgraph did not start");
    assert!(wait_until(&mut h, |h| h.state().event_kinds().get("flow_probe").is_some_and(|k| k.0 >= 2)), "no probe updates");
    run_for(&mut h, 300);
    save(&mut h, "flowgraph_nfm");
    h.get_by_label("⏹ Stop").click();
    assert!(wait_until(&mut h, |h| h.state().decoder_running().is_none()), "the flowgraph did not stop");
}

/// A box marked in the waterfall runs through the Flowgraph tab's graph as fast as it goes, and
/// can run again from the tab.
#[test]
fn flowgraph_runs_on_a_marked_signal() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    h.state_mut().set_keep_last_minute(true);
    open_tool(&mut h, "🔀 Flowgraph");
    h.get_by_label("Examples ⏷").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("NFM receiver to audio").is_some()), "no NFM example");
    h.get_by_label("NFM receiver to audio").click();
    run_for(&mut h, 1500);
    h.state_mut().mark((0.0, 0.1), (150e3, 250e3), egui::pos2(600.0, 500.0));
    run_for(&mut h, 100);
    h.get_by_label("🔀  Run the flowgraph").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Ran the graph on the marked").is_some()), "the graph did not run on the box");
    assert!(h.state().decoder_running().is_none(), "it ran on a receiver instead");
    h.get_by_label("▶ Run on marked signal").click();
    run_for(&mut h, 200);
    save(&mut h, "flowgraph_marked");
}

/// Flowgraph: a decoder opened as a flowgraph (APRS, from Examples) shows its blocks, with the
/// decoders in the palette, and runs on the demo's receiver.
#[test]
fn flowgraph_opens_a_decoder_as_blocks() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "🔀 Flowgraph");
    h.get_by_label("Examples ⏷").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("APRS (AFSK 1200)").is_some()), "no decoders in Examples");
    h.get_by_label("APRS (AFSK 1200)").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("APRS (from frames)").is_some(), "no APRS block in the palette");
    h.get_by_label("▶ Run on receiver").click();
    assert!(wait_until(&mut h, |h| h.state().decoder_running() == Some("flow")), "the flowgraph did not start");
    assert!(wait_until(&mut h, |h| h.state().event_kinds().get("flow_probe").is_some_and(|k| k.0 >= 2)), "no probe updates");
    save(&mut h, "flowgraph_aprs_opened");
    h.get_by_label("⏹ Stop").click();
    assert!(wait_until(&mut h, |h| h.state().decoder_running().is_none()), "the flowgraph did not stop");
}

/// Flowgraph: a block added from the palette says in words what it takes and gives, and its
/// unconnected input says how to wire it.
#[test]
fn flowgraph_explains_blocks_and_errors() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "🔀 Flowgraph");
    h.get_by_label("Low-pass").click();
    run_for(&mut h, 100);
    assert!(h.query_by_label_contains("Takes: complex IQ samples").is_some(), "no ports in words");
    assert!(h.query_by_label_contains("Drag from another block's output dot").is_some(), "no hint on how to fix the graph");
}

/// A screen reader finds the custom-drawn views by name: the spectrum and waterfall, and the
/// signal meter.
#[test]
fn custom_views_are_named_for_screen_readers() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Spectrum and waterfall around").is_some()), "spectrum not named");
    let meter = |h: &Harness<'static, App>| {
        use egui_kittest::kittest::NodeT;
        h.query_all_by_label_contains("Signal").any(|n| n.accesskit_node().role() == eframe::egui::accesskit::Role::Meter && n.accesskit_node().numeric_value().is_some())
    };
    assert!(wait_until(&mut h, meter), "signal meter not named");
}

/// Starting a decoder opens its page with its card (Stop, band) on top; Back goes to the list,
/// where the running card waits at the top.
#[test]
fn running_decoder_has_its_page() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()));
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start JS8 chat");
    h.get_by_label("Start JS8 chat").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start JS8 chat").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("⬅  All decoders").is_some()), "the decoder's page did not open");
    assert!(h.query_by_label("Stop JS8 chat").is_some(), "no Stop on the decoder's page");
    save(&mut h, "running_page");
    h.get_by_label("⬅  All decoders").click();
    run_for(&mut h, 300);
    assert!(h.query_by_label("Stop JS8 chat").is_some() && h.query_by_label("Search decoders").is_some(), "the list lost the running card");
}

/// rigctl clients start and stop the recorder as in gqrx: gpredict's AOS/LOS a sound recording,
/// `U IQRECORD` the raw radio; `u RECORD` answers whether one runs.
#[test]
fn rigctl_starts_and_stops_recordings() {
    use std::io::{BufRead, Write};
    let dir = std::env::temp_dir().join(format!("rustsdr-rec-rigctl-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    let mut h = harness(Some("demo"));
    h.state_mut().set_recordings_dir(dir.clone());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    h.state_mut().serve_rigctl(port);
    run_for(&mut h, 100);
    let tcp = std::net::TcpStream::connect(("127.0.0.1", port)).expect("rigctl listening");
    let mut lines = std::io::BufReader::new(tcp.try_clone().unwrap()).lines();
    let mut ask = |cmd: &str| -> String {
        (&tcp).write_all(format!("{cmd}\n").as_bytes()).unwrap();
        lines.next().unwrap().unwrap()
    };
    for (on, off, query, kind) in [("AOS", "LOS", "u RECORD", "rustsdr_sound_"), ("U IQRECORD 1", "U IQRECORD 0", "u IQRECORD", "sps.wav")] {
        assert_eq!(ask(on), "RPRT 0");
        run_for(&mut h, 300);
        assert_eq!(ask(query), "1", "{on}: no recording");
        run_for(&mut h, 1000);
        assert_eq!(ask(off), "RPRT 0");
        run_for(&mut h, 300);
        assert_eq!(ask(query), "0", "{off}: still recording");
        let n = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.path().to_string_lossy().contains(kind)).count();
        assert_eq!(n, 1, "{kind}");
    }
    _ = std::fs::remove_dir_all(&dir);
}

/// The 433/868 card lists the ISM protocols; one switched off is counted out.
#[test]
fn ism_protocols_can_be_switched_off() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 5200.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    to_list(&mut h, "Start 433 / 868 MHz devices");
    h.get_by_label("Start 433 / 868 MHz devices").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("Start 433 / 868 MHz devices").click();
    let n = sdr_ch_ism::decoders::names().count();
    let all_on = format!("Protocols ({n} of {n} on)");
    decoder_tab(&mut h, "Settings");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains(&all_on).is_some()), "no protocol list");
    h.get_by_label_contains(&all_on).click();
    run_for(&mut h, 300);
    h.get_by_label("newkaku").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("newkaku").click();
    let one_off = format!("Protocols ({} of {n} on)", n - 1);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains(&one_off).is_some()), "not counted out");
}

/// Share this radio: an rtl_tcp client on the network gets the demo radio's samples, and after
/// Stop sharing the radio comes back to the window.
#[test]
fn sharing_the_radio_over_rtl_tcp() {
    use egui_kittest::kittest::Queryable;
    use sdr_plugin_api::DevicePlugin;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
    side_tab(&mut h, "📤 Share");
    run_for(&mut h, 100);
    assert!(h.query_by_label("📡  Share this radio").is_some(), "no share button");
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    h.state_mut().share_radio(port);
    let info = sdr_core::DeviceInfo { driver: "rtltcp".into(), id: format!("rtltcp://127.0.0.1:{port}"), label: String::new() };
    let mut dev = (0..100)
        .find_map(|_| {
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(50));
            sdr_dev_rtltcp::RtlTcpPlugin.open(&info).ok()
        })
        .expect("connect to the shared radio");
    let mut buf = vec![sdr_core::Complex32::default(); 50_000];
    dev.read(&mut buf).unwrap();
    let power = buf.iter().map(|s| s.norm_sqr()).sum::<f32>() / buf.len() as f32;
    assert!(power > 1e-4, "silent stream: {power}");
    drop(dev);
    run_for(&mut h, 100);
    h.get_by_label("Stop sharing").click();
    let before = h.state().shown_spectrum().to_vec();
    assert!(wait_until(&mut h, |h| h.state().shown_spectrum() != before.as_slice()), "the radio did not come back");
    assert!(h.query_by_label("📡  Share this radio").is_some());
}

/// Workbench, Analyse page: a small temp SigMF recording opens with its facts and its burst found;
/// in the Measure panel clicking the annotation zooms to it and makes its band the channel, whose
/// traces show; the sliced pulses go to the Protocol page.
#[test]
fn recording_viewer_opens_a_temp_recording() {
    use egui_kittest::kittest::Queryable;
    let dir = std::env::temp_dir().join(format!("rustsdr-iqview-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (rate, n) = (1e6, 100_000usize);
    // On-off keyed tone at +100 kHz: 500 µs symbols from 20 ms.
    let bits = [true, false, true, true, false, true, false, false, true, true, true, false];
    // A little noise, as every real recording has, so the burst stands above a floor.
    let mut seed = 1u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32 * 0.02 - 0.01
    };
    let iq: Vec<f32> = (0..n)
        .flat_map(|k| {
            let on = k >= 20_000 && bits.get((k - 20_000) / 500).copied().unwrap_or(false);
            let ph = std::f64::consts::TAU * 100e3 * k as f64 / rate;
            let (i, q) = if on { (0.5 * ph.cos() as f32, 0.5 * ph.sin() as f32) } else { (0.0, 0.0) };
            [i + noise(), q + noise()]
        })
        .collect();
    std::fs::write(dir.join("ook.sigmf-data"), iq.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let meta = serde_json::json!({
        "global": { "core:datatype": "cf32_le", "core:sample_rate": rate, "core:version": "1.0.0" },
        "captures": [{ "core:sample_start": 0, "core:frequency": 433.92e6 }],
        "annotations": [{ "core:sample_start": 15_000, "core:sample_count": 15_000, "core:label": "Test burst", "core:freq_lower_edge": 433.99e6, "core:freq_upper_edge": 434.05e6 }]
    });
    std::fs::write(dir.join("ook.sigmf-meta"), meta.to_string()).unwrap();
    let mut h = harness(None);
    h.state_mut().open_in_workbench(dir.join("ook.sigmf-meta").to_str().unwrap());
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("100000 samples").is_some()), "the recording did not open");
    // Found and analysed: the card is at its full height before scrolling below it.
    assert!(wait_until(&mut h, |h| h.state().analyse_state().1 >= 1), "the burst was not found and analysed");
    run_for(&mut h, 200);
    h.get_by_label("Measure by hand").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("Measure by hand").click();
    run_for(&mut h, 200);
    h.get_by_label("Test burst").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("Test burst").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("traces at").is_some()), "no channel traces after clicking the annotation");
    assert!(h.query_by_label_contains("Channel at 434.0200").is_some(), "the annotation's band is not the channel");
    save(&mut h, "recording_viewer");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        h.state_mut().set_advanced(false);
        run_for(&mut h, 200);
        save(&mut h, "recording_viewer_simple");
        h.state_mut().set_advanced(true);
        run_for(&mut h, 100);
    }
    h.get_by_label("To the Protocol page").scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label("To the Protocol page").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("WHAT THE 433/868 MHZ DECODERS READ").is_some()), "the slicer's pulses did not reach the Protocol page");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        run_for(&mut h, 200);
        save(&mut h, "workbench_protocol");
        h.state_mut().set_advanced(false);
        run_for(&mut h, 200);
        save(&mut h, "workbench_protocol_simple");
    }
    _ = std::fs::remove_dir_all(&dir);
}

/// Workbench: the Analyse page opens empty with its three steps, and the live spectrum strip is
/// left out above it but stays above another tab.
#[test]
fn analyse_page_guides_without_the_live_strip() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "🔧 Workbench");
    assert!(wait_until(&mut h, |h| h.query_by_label("Analyse a signal in three steps").is_some()), "no steps on the empty page");
    for step in ["Open or capture", "Pick a signal", "Read the card"] {
        assert!(h.query_by_label(step).is_some(), "no step {step}");
    }
    assert!(h.query_all_by_label("Try a demo signal").next().is_some(), "no demo button");
    run_for(&mut h, 100);
    assert!(!h.state().strip_shown(), "the live strip shows above the Workbench");
    save(&mut h, "analyse_empty");
    // The Protocol page says why it is empty and offers the decoder that fills it.
    h.get_by_label("Protocol").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Nothing to look at yet.").is_some(), "no empty state on the Protocol page");
    assert!(h.query_by_label("🔍  Start the 433/868 MHz decoder").is_some(), "no next step on the Protocol page");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        save(&mut h, "workbench_protocol_empty");
    }
    h.get_by_label("Analyse").click();
    run_for(&mut h, 100);
    open_tool(&mut h, "📈 SID chart");
    assert!(wait_until(&mut h, |h| h.state().strip_shown()), "the live strip is gone from other tabs");
}

/// Workbench, Analyse page: the demo signal is found and analysed on the worker (the page draws
/// while it waits), its emissions are listed and grouped and the card names a class; picking
/// another row changes the card; the report and the emission export to the recordings folder.
#[test]
fn analyse_page_demo_signal() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let dir = std::env::temp_dir().join(format!("rustsdr-analyse-ui-{}", std::process::id()));
    _ = std::fs::remove_dir_all(&dir);
    let mut h = harness(Some("demo"));
    h.state_mut().set_recordings_dir(dir.clone());
    open_tool(&mut h, "🔧 Workbench");
    assert!(wait_until(&mut h, |h| h.query_all_by_label("Try a demo signal").next().is_some()), "no demo button");
    // Held, the worker starts nothing: the page keeps drawing in its waiting state.
    h.state_mut().hold_analysis(true);
    h.query_all_by_label("Try a demo signal").next().unwrap().click();
    run_for(&mut h, 300);
    assert!(h.query_by_label("Finding emissions…").is_some(), "no waiting state while the worker is held");
    assert_eq!(h.state().analyse_state().0, 0, "found on the UI thread");
    h.state_mut().hold_analysis(false);
    assert!(wait_until(&mut h, |h| { let s = h.state().analyse_state(); s.0 >= 4 && s.1 == s.0 }), "the demo's emissions were not found and analysed: {:?}", h.state().analyse_state());
    let (_, _, groups, sel, class) = h.state().analyse_state();
    assert!(groups >= 1, "no groups");
    let class = class.expect("no class on the card");
    assert!(h.query_all_by_label(&class).next().is_some() && h.query_all_by_label_contains("% sure").next().is_some(), "the card does not show its class");
    save(&mut h, "analyse_demo");
    if std::env::var_os("RUSTSDR_SHOTS").is_some() {
        h.state_mut().set_advanced(false);
        run_for(&mut h, 200);
        save(&mut h, "analyse_demo_simple");
        h.state_mut().set_advanced(true);
        run_for(&mut h, 200);
    }
    // The groups are the list's other tab.
    assert!(h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Groups ("))).count() > 0, "no Groups tab");
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Groups ("))).next().unwrap().hover();
    run_for(&mut h, 20);
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Groups ("))).next().unwrap().click();
    run_for(&mut h, 100);
    assert!(h.query_by_label_contains("G1  ").is_some(), "no group list");
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Emissions ("))).next().unwrap().hover();
    run_for(&mut h, 20);
    h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("Emissions ("))).next().unwrap().click();
    run_for(&mut h, 100);

    // Another row: the time cell shown once (the selected one also shows on the card).
    let times: Vec<String> = h.query_all_by_label_contains(" s").filter_map(|n| n.accesskit_node().label()).filter(|l| l.len() == 8 && l.ends_with(" s") && l.starts_with("0.")).collect();
    let other = times.iter().find(|t| times.iter().filter(|u| u == t).count() == 1).expect("no other row").clone();
    h.query_all_by_label(&other).next().unwrap().hover();
    run_for(&mut h, 20);
    h.query_all_by_label(&other).next().unwrap().click();
        assert!(wait_until(&mut h, |h| h.query_by_label_contains(&format!("·  {other}  ·")).is_some()), "the card did not follow the row {other}");
    assert_ne!(h.state().analyse_state().3, sel);

    // Exports land in the recordings folder's Analysis folder.
    h.get_by_label("Export report").scroll_to_me();
    run_for(&mut h, 100);
    save(&mut h, "analyse_card");
    h.get_by_label("Export report").click();
    h.get_by_label("Export emission").click();
    let names = |ext: &str| std::fs::read_dir(dir.join("Analysis")).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(ext)).count();
    assert!(wait_until(&mut h, |_| names("_report.md") == 1 && names("_report.json") == 1 && names(".sigmf-meta") == 1 && names(".sigmf-data") == 1), "the exports were not written");
    let meta = std::fs::read_dir(dir.join("Analysis")).unwrap().flatten().find(|e| e.file_name().to_string_lossy().ends_with(".sigmf-meta")).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(meta.path()).unwrap()).unwrap();
    assert!(v["annotations"][0]["core:label"].as_str().is_some_and(|l| !l.is_empty()), "no report in the SigMF annotation: {v}");
    _ = std::fs::remove_dir_all(&dir);
}

/// Settings › Window: the light and night themes and a bigger scale take effect at once.
#[test]
fn theme_and_scale() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Settings…").click();
    run_for(&mut h, 200);
    h.get_by_label("🎨  Window").click();
    run_for(&mut h, 200);
    h.get_by_label("Light").click();
    run_for(&mut h, 300);
    let (name, panel) = h.state().theme_in_use();
    assert_eq!(name, "Light");
    assert_eq!(h.ctx.global_style().visuals.panel_fill, panel, "the widgets follow the theme");
    save(&mut h, "theme_light");
    h.state_mut().set_ui_scale(1.5);
    run_for(&mut h, 300);
    assert_eq!(h.ctx.zoom_factor(), 1.5);
    save(&mut h, "theme_light_scaled");
    h.state_mut().set_ui_scale(1.0);
    run_for(&mut h, 300);
    h.get_by_label("Night (red)").click();
    run_for(&mut h, 300);
    assert_eq!(h.state().theme_in_use().0, "Night (red)");
    save(&mut h, "theme_night");
}

/// The 3D spectrogram opens on a page of its own: the SID chart opened before it is not drawn
/// behind or beside it (one job at a time).
#[test]
fn spectrogram_3d_replaces_the_sid_chart() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "📈 SID chart");
    open_tool(&mut h, "🗻 3D spectrogram");
    assert!(
        wait_until(&mut h, |h| h.query_all_by_label_contains("rows, newest at the front").any(|n| !n.accesskit_node().label().unwrap_or_default().contains(": 0 rows"))),
        "no rows in the 3D spectrogram"
    );
    save(&mut h, "spectro3d");
    assert!(h.query_by_label("0 minutes logged").is_none(), "the SID chart shows behind the 3D view");
}

/// Stations heard at one spot draw as one marker with a count, and clicking it lists them to pick
/// from (before, their labels were drawn on top of each other).
#[test]
fn map_groups_stations_at_one_spot() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🗺 Map").is_some()), "no Map in the rail");
    for i in 0..5 {
        h.state_mut().note_heard(&format!("test:{i}"), &format!("Weather sensor {i}"), (50.0, 10.0), -20.0 - i as f32);
    }
    h.get_by_label("🗺 Map").click();
    run_for(&mut h, 200);
    let stations = |h: &Harness<'static, App>| h.query_all_by_label_contains("Stations").next().is_some();
    assert!(wait_until(&mut h, stations), "no Stations tab");
    h.query_all_by_label_contains("Stations").next().unwrap().click();
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("Weather sensor").count() == 5), "the five stations are not listed");
    // Picking a row centres the map on it, so the group sits in the middle of the map.
    h.query_all_by_label_contains("Weather sensor 0").next().unwrap().click();
    run_for(&mut h, 300);
    save(&mut h, "map_grouped");
    // The map is the one large unnamed node; a click on its middle hits the group.
    let map = h.query_all_by(|n| n.label().is_none() && n.raw_bounds().is_some_and(|b| b.width() > 500.0 && b.height() > 300.0)).next().expect("no map").accesskit_node().raw_bounds().unwrap();
    let mid = egui::pos2(((map.x0 + map.x1) / 2.0) as f32, ((map.y0 + map.y1) / 2.0) as f32);
    h.event(egui::Event::PointerMoved(mid));
    run_for(&mut h, 40);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: mid, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    assert!(wait_until(&mut h, |h| h.query_by_label("5 here").is_some()), "a click on the group did not list it");
    save(&mut h, "map_group_list");
    // Its list repeats the names; the last match is in the list that opened.
    h.query_all_by_label_contains("Weather sensor 3").last().unwrap().click();
    assert!(wait_until(&mut h, |h| h.query_by_label("5 here").is_none()), "picking did not close the list");
    let picked = |h: &Harness<'static, App>| h.query_all_by_label_contains("Weather sensor 3").any(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True));
    assert!(wait_until(&mut h, picked), "the station picked in the group is not picked in the list");
}

/// The Map offers its downloaded layers; nothing is fetched until asked and OpenSky starts off.
#[test]
fn map_layers_are_offered_not_fetched() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🗺 Map").is_some()), "no Map in the rail");
    h.get_by_label("🗺 Map").click();
    // An empty map offers what fills it, one kind at a time.
    assert!(wait_until(&mut h, |h| h.query_by_label("✈  Start aircraft").is_some()), "no journeys on the empty map");
    assert!(h.query_by_label("⚓  Start ships").is_none(), "ships on the aircraft map");
    assert!(h.query_by_label("OpenSky aircraft").is_none(), "the layers show before Layers is opened");
    h.state_mut().set_advanced(false);
    run_for(&mut h, 100);
    save(&mut h, "map_simple");
    h.get_by_label("⚓  Ships").hover();
    run_for(&mut h, 20);
    h.get_by_label("⚓  Ships").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("⚓  Start ships").is_some()), "no ships journey");
    // The ships map's own layer: the online ships source, offered and off.
    h.get_by_label("Layers  ⏷").hover();
    run_for(&mut h, 20);
    h.get_by_label("Layers  ⏷").click();
    let dt = "Digitraffic ships (Finnish and Baltic waters)";
    assert!(wait_until(&mut h, |h| h.query_by_label(dt).is_some()), "no online ships layer");
    assert_eq!(h.get_by_label(dt).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False), "Digitraffic is on");
    assert!(h.query_by_label("OpenSky aircraft").is_none(), "aircraft layers on the ships map");
    h.get_by_label("Layers  ⏷").click();
    run_for(&mut h, 20);
    save(&mut h, "map_ships_simple");
    h.state_mut().set_advanced(true);
    h.get_by_label("✈  Aircraft").hover();
    run_for(&mut h, 20);
    h.get_by_label("✈  Aircraft").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Layers  ⏷").is_some()), "no layers on the aircraft map");
    h.get_by_label("Layers  ⏷").hover();
    run_for(&mut h, 20);
    h.get_by_label("Layers  ⏷").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("OpenSky aircraft").is_some()), "no map layers");
    for l in ["OpenSky aircraft", "Weather (METAR)"] {
        assert_eq!(h.get_by_label(l).accesskit_node().toggled(), Some(egui::accesskit::Toggled::False), "{l} is on");
    }
    assert!(h.query_by_label("Downloading…").is_none(), "a download started by itself");
    save(&mut h, "map_layers");
}

/// The demo ATS-Mini: a simulated receiver on a mock serial port playing the demo radio's band.
/// Its status log is switched on, picking FT8 on 14 074 kHz tunes it key by key, the centre follows
/// its dial, and its 3 kHz of audio show above the dial only.
#[test]
fn atsmini_demo_tunes_follows_and_shows_one_sideband() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("atsmini://demo"));
    assert!(wait_until(&mut h, |h| h.state().centre_and_offset().0 == 13_920_000.0), "the radio's dial: {:?}", h.state().atsmini_state());
    side_tab(&mut h, "📡 Radio settings");
    save(&mut h, "atsmini_radio");
    assert!(wait_until(&mut h, |h| h.query_by_label("Frequencies").is_some()), "the Radio tab's ATS-Mini part");
    h.state_mut().atsmini_pick("FT8", 14074.0);
    let done = |h: &Harness<'static, App>| {
        let a = h.state().atsmini_state();
        a["dial_hz"] == 14_074_000.0 && a["mode"] == "USB" && a["tuning"] == false
    };
    // Rounds of keys (the mode, then F on firmware 2.51), each waiting for the radio to settle.
    assert!(wait_until(&mut h, done) || wait_until(&mut h, done), "{:?}", h.state().atsmini_state());
    run_for(&mut h, 1000);
    assert_eq!(h.state().centre_and_offset(), (14_074_000.0, 0.0));
    // The spectrum: the receiver's passband (+0.5 to +2.5 kHz) far above its mirror.
    let s = h.state().shown_spectrum().to_vec();
    let mean = |lo: f64, hi: f64| {
        // 48 kHz of sound raised 6 times: 288 kS/s.
        let bins: Vec<f32> = (0..s.len()).filter(|&i| (lo..hi).contains(&((i as f64 + 0.5) / s.len() as f64 * 288e3 - 144e3))).map(|i| s[i]).collect();
        bins.iter().sum::<f32>() / bins.len() as f32
    };
    let (above, below) = (mean(500.0, 2500.0), mean(-2500.0, -500.0));
    assert!(above > below + 15.0, "{above:.1} dB above the dial, {below:.1} dB below");
    save(&mut h, "atsmini");
}

/// The Transmit tab (nothing reaches a real radio: a dry run and the demo radio, which sends
/// nowhere): Send waits for Enable, the gate's verdict shows live (a protected frequency is
/// refused), a dry run writes its file, and a transmission shows ON AIR until Stop.
#[test]
fn transmit_tab_gate_dry_run_and_stop() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let enabled = |h: &Harness<'static, App>| !h.get_by_label("Send").accesskit_node().is_disabled();
    // Send sits below the form: brought into view first.
    let send = |h: &mut Harness<'static, App>| {
        h.get_by_label("Send").scroll_to_me();
        run_for(h, 100);
        h.get_by_label("Send").click();
    };
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "📶 Transmit");
    assert!(wait_until(&mut h, |h| h.query_by_label("Enable transmit").is_some()), "no Transmit tab");
    assert!(h.query_by_label_contains("not enabled").is_some(), "the gate's verdict before Enable");
    assert!(!enabled(&h), "Send before Enable");
    save(&mut h, "transmit_tab");
    // Simple mode: the three steps show; the expert settings (rate, timeout, dry run) fold under More.
    h.state_mut().set_advanced(false);
    run_for(&mut h, 200);
    save(&mut h, "transmit_tab_simple");
    assert!(h.query_by_label("Write the IQ (cs8) to a file instead of sending").is_none(), "the dry run is not folded in Simple mode");
    assert!(h.query_by_label("Enable transmit").is_some() && h.query_by_label("Send").is_some(), "Enable and Send hidden in Simple mode");
    h.state_mut().set_advanced(true);
    run_for(&mut h, 200);
    // Never the HackRF in a test.
    h.get_by_label("Demo radio (sends nowhere)").click();
    run_for(&mut h, 40);
    h.get_by_label("Enable transmit").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Allowed: conducted").is_some()), "no verdict after Enable");
    assert!(enabled(&h), "Send after Enable");

    // ADS-B's frequency: refused in every mode.
    h.get_by_label("Transmit frequency").set_value_accesskit(1090.0);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("never transmitted").is_some()), "1090 MHz not refused");
    assert!(!enabled(&h), "Send on a protected frequency");
    h.get_by_label("Transmit frequency").set_value_accesskit(100.0);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Allowed: conducted").is_some()), "100 MHz conducted not allowed");

    // A dry run of 1 s at 2 MS/s plus a 5 ms fade at each end: 2 bytes a sample.
    let out = std::env::temp_dir().join(format!("rustsdr_transmit_tab_{}.cs8", std::process::id()));
    let _ = std::fs::remove_file(&out);
    h.get_by_label("Write the IQ (cs8) to a file instead of sending").click();
    run_for(&mut h, 40);
    h.get_by_label("Dry run file").set_text_value_accesskit(&out.display().to_string());
    run_for(&mut h, 40);
    send(&mut h);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("(dry run)").is_some()), "no dry run in the log");
    assert_eq!(std::fs::metadata(&out).map(|m| m.len()).ok(), Some(2 * (2_000_000 + 2 * (2_000_000.0 * sdr_session::transmit::FADE_S).ceil() as u64)));
    assert!(h.query_by_label_contains("ON AIR").is_none(), "a dry run is not on air");
    std::fs::remove_file(&out).unwrap();

    // The demo radio for 30 s, stopped at once.
    h.get_by_label("Write the IQ (cs8) to a file instead of sending").click();
    h.get_by_label("Transmit length").set_value_accesskit(30.0);
    run_for(&mut h, 40);
    send(&mut h);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("ON AIR").is_some()), "no ON AIR bar");
    save(&mut h, "transmit_on_air");
    h.get_by_label("■  Stop transmitting").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("ON AIR").is_none()), "ON AIR after Stop");
    assert!(wait_until(&mut h, |h| labels_with(h, &["Last: ", "stopped"]) > 0), "no last transmission under Send");
    tool_tab(&mut h, "Log (2)");
    assert!(wait_until(&mut h, |h| h.query_by_label("stopped").is_some()), "no stopped transmission in the log");
    // The demo receiver had to let go of the radio, and has it back.
    assert!(wait_until(&mut h, |h| h.state().running_and_view().0), "the receiver did not come back");
}

/// Packet BBS opens with Start the station (its settings under More in Simple mode), and
/// Settings › Transmit keeps the packet gateway and JS8 station under More.
#[test]
fn packet_bbs_and_transmit_settings() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔊 Sound").is_some()), "demo did not open");
    h.state_mut().set_advanced(false);
    run_for(&mut h, 100);
    open_tool(&mut h, "📟 Packet BBS");
    assert!(wait_until(&mut h, |h| h.query_by_label("▶  Start the station").is_some()), "no Start the station");
    assert!(h.query_by_label("Callers at once").is_none(), "the station settings are not folded in Simple mode");
    save(&mut h, "packet_bbs_simple");
    tool_tab(&mut h, "Station settings");
    assert!(h.query_by_label("Callers at once").is_none(), "the station settings are not folded in Simple mode");
    h.state_mut().set_advanced(true);
    run_for(&mut h, 200);
    assert!(h.query_by_label("Callers at once").is_some(), "the station settings are missing in Advanced mode");
    save(&mut h, "packet_bbs");
    open_tool(&mut h, "⚙ Settings");
    h.get_by_label("📡  Transmit (radio)").click();
    run_for(&mut h, 200);
    assert!(h.query_by_label("Callsign").is_some(), "no Transmit settings page");
    save(&mut h, "settings_transmit");
}

/// Clicks one of the Position page's tabs.
fn position_tab(h: &mut Harness<'static, App>, label: &str) {
    use egui_kittest::kittest::Queryable;
    assert!(wait_until(h, |h| h.query_by_label(label).is_some()), "no {label} tab");
    h.get_by_label(label).hover();
    run_for(h, 20);
    h.get_by_label(label).click();
    run_for(h, 100);
}

/// Position: two listed VORs whose radials are heard give a bearings fix and a combined one in the
/// tab; a measurement from a VOR not in the list is shown as such.
#[test]
fn position_tab_shows_a_bearings_fix() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "🎯 Position");
    assert!(wait_until(&mut h, |h| h.query_by_label("Nothing measured yet.").is_some()), "no Position tab");
    // A receiver at 55.700 N 12.300 E: KAS is due north-east of it, RSD south-east (radials from the station, magnetic, 2° east variation).
    let csv = "kind,id,name,lat,lon,freq_hz,mag_var_deg\nvor,KAS,Kastrup,55.912,12.678,112500000,2\nvor,RSD,Roskilde,55.488,12.678,114500000,2\n";
    let radial = |from: (f64, f64)| {
        let (p1, p2, dl) = (from.0.to_radians(), 55.7f64.to_radians(), (12.3 - from.1).to_radians());
        (dl.sin() * p2.cos()).atan2(p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos()).to_degrees().rem_euclid(360.0) - 2.0
    };
    let ev = |id: &str, f: f64, at: (f64, f64)| ("vor", serde_json::json!({ "radial_deg": radial(at), "quality": 1.0, "ident": id, "freq_hz": f }));
    h.state_mut().inject_position(csv, &[
        ev("KAS", 112.5e6, (55.912, 12.678)),
        ev("RSD", 114.5e6, (55.488, 12.678)),
        ("vor", serde_json::json!({ "radial_deg": 10.0, "quality": 1.0, "ident": "ZZZ", "freq_hz": 117.0e6 })),
    ]);
    // The bearings fix and the combined one.
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("55.70000° N, 12.30000° E").count() == 2), "no fix at the receiver");
    assert!(h.query_by_label("Combined").is_some(), "no combined fix");
    assert!(h.query_by_label("Kastrup").is_some() && h.query_by_label("not in the list").is_some(), "measurement table");
    save(&mut h, "position");
    // Simple mode folds each way's details under its title, on the Measure tab.
    h.state_mut().set_advanced(false);
    position_tab(&mut h, "▶ Measure");
    assert!(wait_until(&mut h, |h| h.query_by_label("SATELLITE DOPPLER").is_none()), "Satellite Doppler open in Simple mode");
    assert!(h.query_by_label("Satellite Doppler").is_some(), "no folded Satellite Doppler");
    save(&mut h, "position_simple");
}

/// Position: a Wi-Fi scan solved from the user's own access point list gives a Wi-Fi fix that is
/// combined like the others; the section counts what BeaconDB would get and never sends unasked.
#[test]
fn position_tab_wifi_from_own_list() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "🎯 Position");
    position_tab(&mut h, "▶ Measure");
    assert!(wait_until(&mut h, |h| h.query_by_label("Look up with BeaconDB").is_some()), "no BeaconDB section");
    h.state_mut().inject_nearby(
        &[("00:11:22:33:44:55", "Home", -50), ("00:11:22:33:44:66", "Shop", -50), ("00:11:22:33:44:77", "Cafe_nomap", -40)],
        "bssid,lat,lon\n00:11:22:33:44:55,55.7,12.3\n00:11:22:33:44:66,55.7,12.3\n",
    );
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("2 Wi-Fi networks and 0 Bluetooth beacons may be sent").is_some()), "no counts");
    assert!(h.query_by_label_contains("1 _nomap or _optout").is_some(), "no exclusion reasons");
    position_tab(&mut h, "🎯 Where you are");
    assert!(wait_until(&mut h, |h| h.query_by_label("Wi-Fi and Bluetooth").is_some()), "no Wi-Fi fix row");
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("55.70000° N, 12.30000° E").count() >= 2), "no fix at the access points");
    assert!(h.query_by_label("Combined").is_some(), "not combined");
}

/// Position, Satellite Doppler: one Meteor pass heard (synthetic `sat_doppler` events from the
/// orbit) leaves two mirror places outside the combined fix; a pass of the second Meteor settles it
/// into a Satellite Doppler fix that is combined.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn position_tab_satellite_doppler_fix() {
    use egui_kittest::kittest::Queryable;
    const TLE: [(&str, &str); 2] = [
        ("57166", "METEOR-M2 3\n1 57166U 23091A   26358.78947544  .00000001  00000+0  19342-4 0  9995\n2 57166  98.5839  49.6075 0003580 352.4995   7.6130 14.24059011181647\n"),
        ("59051", "METEOR-M2 4\n1 59051U 24039A   26357.19117347 -.00000032  00000+0  53053-5 0  9990\n2 59051  98.7301 314.3654 0006936 352.2989   7.8081 14.22446726146135\n"),
    ];
    let dir = std::env::temp_dir().join(format!("rustsdr-ui-satfix-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("tle")).unwrap();
    for (n, t) in TLE {
        std::fs::write(dir.join("tle").join(format!("{n}.txt")), t).unwrap();
    }
    // What a receiver at 52.1 N 1.3 W hears of one pass above 20°, once a second from 5° up.
    let home = sdr_sat::Geo { lat: 52.1, lon: -1.3, alt_km: 0.0 };
    let pass = |tle: &str, f: f64| -> Vec<(&'static str, serde_json::Value)> {
        let s = &sdr_sat::parse_tle(tle)[0];
        let p = s.passes(home, s.epoch_unix(), 48.0).into_iter().find(|p| p.max_elevation > 20.0).unwrap();
        (0..(p.set - p.rise) as usize)
            .map(|k| p.rise + k as f64)
            .filter_map(|t| s.look(home, t).filter(|l| l.elevation > 5.0).map(|l| (t, l.doppler(f))))
            .map(|(t, hz)| ("sat_doppler", serde_json::json!({ "norad": s.norad_id, "name": s.name, "unix_s": t, "freq_hz": hz, "snr_db": 30.0 })))
            .collect()
    };
    let mut h = harness(Some("demo"));
    h.state_mut().set_satellites_dir(dir.clone());
    open_tool(&mut h, "🎯 Position");
    position_tab(&mut h, "▶ Measure");
    assert!(wait_until(&mut h, |h| h.query_by_label("SATELLITE DOPPLER").is_some()), "no Satellite Doppler section");
    h.state_mut().inject_position("", &pass(TLE[0].1, 137.9e6));
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("places fit, either side").is_some()), "no mirror places");
    assert!(h.query_all_by_label_contains("Place ").count() >= 2, "the mirror places are not listed");
    position_tab(&mut h, "🎯 Where you are");
    assert!(h.query_by_label_contains("mirror places fit: not combined").is_some(), "no Satellite Doppler row");
    assert!(h.query_by_label("Combined").is_some() && h.query_by_label("no fix yet").is_some(), "a mirror was combined");
    h.state_mut().inject_position("", &pass(TLE[1].1, 137.1e6));
    assert!(wait_until(&mut h, |h| h.query_by_label("no fix yet").is_none()), "not combined");
    assert!(h.query_by_label("Satellite Doppler").is_some(), "no Satellite Doppler row in the fixes");
    position_tab(&mut h, "▶ Measure");
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Fix: 52.1").is_some() || h.query_by_label_contains("Fix: 52.09").is_some()), "no settled fix");
    assert!(h.query_by_label("Clear passes").is_some());
    save(&mut h, "position_satellite_doppler");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Workbench, Aircraft Doppler: the page with its notice, and a fix it found listed in the
/// Position tab and combined.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn aircraft_doppler_page_sends_its_fix_to_position() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    open_tool(&mut h, "🔧 Workbench");
    assert!(wait_until(&mut h, |h| h.query_by_label("Aircraft Doppler").is_some()), "no Aircraft Doppler page");
    h.get_by_label("Aircraft Doppler").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Use on your own recordings: audio can reveal where it was made.").is_some()), "no notice");
    assert!(h.query_by_label("Open recording…").is_some() && h.query_by_label("Record from the microphone").is_some());
    save(&mut h, "aircraft_doppler");
    h.state_mut().inject_acoustic_fix(55.7, 12.3, 300.0);
    open_tool(&mut h, "🎯 Position");
    assert!(wait_until(&mut h, |h| h.query_by_label("Acoustic Doppler (aircraft)").is_some()), "no acoustic fix row");
    assert!(wait_until(&mut h, |h| h.query_all_by_label_contains("55.70000° N, 12.30000° E").count() == 2), "the fix and the combined one");
}

#[test]
fn sonde_overload_steps_the_gain_down_and_back() {
    let mut h = harness(Some("demo"));
    run_for(&mut h, 100);
    h.state_mut().run_decoder(Some("sonde"));
    run_for(&mut h, 100);
    h.state_mut().set_device_settings(serde_json::json!({ "gain_db": 40.0 }));
    run_for(&mut h, 50);
    let gain = |h: &mut Harness<'static, App>| h.state().device_settings()["gain_db"].as_f64();
    assert_eq!(gain(&mut h), Some(40.0), "the demo radio keeps a gain set for the test");
    let status = |snr: f64, syncs: u64, frames: u64| serde_json::json!({ "snr_db": snr, "syncs": syncs, "frames": frames, "secs": 5.0 });
    // 15 s of a strong sonde whose sync words come but whose frames do not: 6 dB down.
    for _ in 0..3 {
        h.state_mut().decoded("sonde_status", status(40.0, 3, 0));
    }
    run_for(&mut h, 20);
    assert_eq!(gain(&mut h), Some(34.0));
    // Quiet: 3 dB back up per 15 s, to where it was.
    for want in [37.0, 40.0] {
        for _ in 0..3 {
            h.state_mut().decoded("sonde_status", status(5.0, 0, 0));
        }
        run_for(&mut h, 20);
        assert_eq!(gain(&mut h), Some(want));
    }
    // Stopped while stepped down: the gain goes back.
    for _ in 0..3 {
        h.state_mut().decoded("sonde_status", status(40.0, 3, 0));
    }
    run_for(&mut h, 20);
    assert_eq!(gain(&mut h), Some(34.0));
    h.state_mut().run_decoder(None);
    run_for(&mut h, 20);
    assert_eq!(gain(&mut h), Some(40.0));
}

/// A balloon that rose to 31 km and fell 500 m: the Burst row says where and when, and the
/// Balloons map lists its 💥 marker.
#[test]
fn sonde_burst_row_and_map_marker() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 5200.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    // The balloon list shows while the decoder runs; this balloon comes first, so it is the one picked.
    h.state_mut().run_decoder(Some("sonde"));
    let at = |alt: f64, k: u32| serde_json::json!({ "model": "RS41", "serial": "S1", "frame": k, "alt_m": alt, "lat": 55.0 + f64::from(k) * 1e-3, "lon": 12.0, "extra": { "date_utc": "2024-01-01", "time_utc": format!("12:{k:02}:00") } });
    for (k, alt) in [(0, 30_000.0), (1, 30_500.0), (2, 31_000.0), (3, 30_600.0), (4, 30_400.0)] {
        h.state_mut().decoded("sonde", at(alt, k));
    }
    h.get_by_label("🔍 Decode").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("at 31000 m, 12:02 UTC").is_some()), "no Burst row: {:?}", on_screen(&h));
    h.get_by_label("Show on the map").click();
    run_for(&mut h, 200);
    let balloons = |h: &Harness<'static, App>| h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("🎈  Balloons"))).next().is_some();
    assert!(wait_until(&mut h, balloons), "no Balloons tab: {:?}", on_screen(&h));
    if !map_tab_on(&h, "🎈  Balloons") {
        h.query_all_by(|n| n.label().is_some_and(|l| l.starts_with("🎈  Balloons"))).next().unwrap().click();
    }
    assert!(wait_until(&mut h, |h| h.query_by_label("💥 RS41 S1 · burst at 31000 m, 12:02 UTC").is_some()), "no burst marker: {:?}", on_screen(&h));
}

#[test]
fn every_sonde_in_view_on_the_demo() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 5200.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    h.state_mut().choose_band("sonde", "Every sonde in view");
    // The first start may only add a receiver (the demo then wants Start again).
    for _ in 0..4 {
        if h.query_by_label("Stop Radiosondes (weather balloons)").is_some() {
            break;
        }
        to_list(&mut h, "Start Radiosondes (weather balloons)");
        h.get_by_label("Start Radiosondes (weather balloons)").scroll_to_me();
        run_for(&mut h, 200);
        h.get_by_label("Start Radiosondes (weather balloons)").click();
        run_for(&mut h, 300);
    }
    assert!(wait_until(&mut h, |h| h.state().centre_and_offset() == (403_005_000.0, 0.0)), "not tuned");
    assert_eq!(h.state().centre_and_offset(), (403_005_000.0, 0.0), "the radio on the band centre, the receiver in the middle");
    // The demo's balloons around 405 MHz (404.5, 405.1, 405.3, 405.9), off the centre: each found
    // and decoded on its own channel.
    h.state_mut().set_frequency(405_000_000.0);
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("V3920848").is_some()), "the balloon was not decoded");
    assert!(
        wait_until(&mut h, |h| ["404.500", "405.100", "405.300", "405.900"].iter().all(|f| h.query_by_label_contains(&format!("{f} MHz (")).is_some())),
        "not every balloon has its channel: {:?}",
        h.state().event_kinds().get("sonde_status")
    );
}

#[test]
fn sonde_scan_steps_through_the_band() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 5200.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    h.state_mut().choose_band("sonde", "Sonde scan");
    for _ in 0..4 {
        if h.query_by_label("Stop Radiosondes (weather balloons)").is_some() {
            break;
        }
        to_list(&mut h, "Start Radiosondes (weather balloons)");
        h.get_by_label("Start Radiosondes (weather balloons)").scroll_to_me();
        run_for(&mut h, 200);
        h.get_by_label("Start Radiosondes (weather balloons)").click();
        run_for(&mut h, 300);
    }
    // The first segment, 20 kHz above its centre, the receiver in the middle.
    assert!(wait_until(&mut h, |h| h.state().centre_and_offset() == (400_770_000.0, 0.0)), "not on the first segment: {:?}", h.state().centre_and_offset());
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("Sonde scan of 400–406 MHz: 400.770 MHz, segment 1 of 4").is_some()), "no scan line");
    // After its 12 s (nothing learned yet): the second segment, 20 kHz below its centre this time.
    assert!(wait_until(&mut h, |h| h.state().centre_and_offset().0 == 402_230_000.0), "did not move on: {:?}", h.state().centre_and_offset());
}

/// The Radio astronomy tab on the demo radio: opened from its Decode page, a reference spectrum
/// averaged and stopped early, a noise measurement with the source off, the long spectrogram.
#[test]
fn radio_astronomy_tab() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, "Radio astronomy and noise figure");
    h.get_by_label("Start Radio astronomy and noise figure").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Record reference").is_some()), "the tab did not open");
    h.get_by_label("Record reference").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("Record reference").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Radial velocity").is_some()), "no spectrum while averaging: {:?}", on_screen(&h));
    h.get_by_label("■  Stop averaging").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("■  Stop averaging").click();
    assert!(wait_until(&mut h, |h| h.query_by_label_contains("reference: ").is_some()), "reference not kept");
    // The layout moves as spectrogram rows arrive, so a click can miss: try again.
    let measured = |h: &Harness<'static, App>| h.query_by_label("Measure: source off  ✔").is_some();
    for _ in 0..3 {
        if let Some(b) = h.query_by_label("Measure: source off") {
            b.scroll_to_me();
            run_for(&mut h, 100);
            h.get_by_label("Measure: source off").click();
        }
        if wait_until(&mut h, measured) {
            break;
        }
    }
    assert!(measured(&h), "noise measurement did not finish: {:?}", on_screen(&h));
    assert!(h.query_by_label("Waiting for the first rows…").is_none(), "no spectrogram rows");
    save(&mut h, "radio_astronomy");
}

/// The big frequency display opens from the menu as a tab and shows the receiver's frequency.
#[test]
fn big_frequency_display() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(Some("demo"));
    assert!(wait_until(&mut h, |h| h.query_by_label("📻 Listen").is_some()));
    run_for(&mut h, 500);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Big frequency display").click();
    run_for(&mut h, 300);
    assert!(h.query_by_label("MHz").is_some(), "no unit beside the digits");
    assert!(h.query_by_label_contains("Speak the frequency").is_some(), "no speech option");
    save(&mut h, "big_frequency");
}

/// The packet error rate test opens from the menu as a tab; Start waits for a pattern.
#[test]
fn packet_error_rate_tab() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 200);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Packet error rate test").click();
    run_for(&mut h, 300);
    assert!(h.query_by_label("Pattern").is_some() && h.query_by_label("Packets sent").is_some(), "setup missing");
    assert!(h.query_by_label("▶  Start").is_some(), "no Start button");
    save(&mut h, "packet_error_rate");
}

/// Send test packets fills the Transmit tab with a repeat of the test message and opens it;
/// nothing goes on air.
#[test]
fn packet_error_rate_fills_the_transmit_tab() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 200);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label_contains("Packet error rate test").click();
    run_for(&mut h, 300);
    h.get_by_label("Test pattern").set_text_value_accesskit("PERTEST");
    run_for(&mut h, 100);
    h.get_by_label("📶  Send test packets…").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("📶  Send test packets…").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Transmit signal").is_some()), "the Transmit tab did not open");
    let signal = h.get_by_label("Transmit signal").value().unwrap_or_default();
    assert!(signal.starts_with("repeat:100,") && signal.contains(",aprs:") && signal.contains(">PERTEST"), "{signal}");
    assert!(h.query_by_label_contains("ON AIR").is_none(), "on air without Send");
    assert!(h.query_by_label_contains("not enabled").is_some(), "transmit is not off");
}

/// A ground station's MAVLink over UDP: once started in the drone controls, the craft appears
/// in the telemetry panel with its state, battery and height.
#[test]
fn mavlink_telemetry_from_a_ground_station() {
    use egui_kittest::kittest::Queryable;
    fn crc(data: &[u8], mut c: u16) -> u16 {
        for &b in data {
            let mut t = b ^ (c as u8);
            t ^= t << 4;
            c = (c >> 8) ^ (u16::from(t) << 8) ^ (u16::from(t) << 3) ^ (u16::from(t) >> 4);
        }
        c
    }
    // MAVLink v1: HEARTBEAT (id 0, CRC_EXTRA 50), SYS_STATUS (1, 124), GLOBAL_POSITION_INT (33, 104).
    let frame = |id: u8, extra: u8, p: &[u8]| {
        let mut f = vec![0xFE, p.len() as u8, 0, 7, 1, id];
        f.extend_from_slice(p);
        let c = crc(&[extra], crc(&f[1..], 0xFFFF));
        f.extend_from_slice(&c.to_le_bytes());
        f
    };
    let mut sys = vec![0u8; 31];
    sys[14..16].copy_from_slice(&12_600u16.to_le_bytes());
    sys[30] = 80;
    let mut pos = vec![0u8; 28];
    pos[4..8].copy_from_slice(&556_000_000i32.to_le_bytes());
    pos[8..12].copy_from_slice(&125_000_000i32.to_le_bytes());
    pos[16..20].copy_from_slice(&42_000i32.to_le_bytes());
    let mut d = frame(0, 50, &[0, 0, 0, 0, 2, 3, 0x81, 4, 3]);
    d.extend(frame(1, 124, &sys));
    d.extend(frame(33, 104, &pos));

    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut h = harness_sized(Some("demo"), (1440.0, 1400.0));
    assert!(wait_until(&mut h, |h| h.query_by_label("🔍 Decode").is_some()), "demo did not open");
    h.state_mut().set_mavlink_port(port);
    h.get_by_label("🔍 Decode").click();
    run_for(&mut h, 200);
    open_page(&mut h, "Drones (Remote ID)");
    let tick = "MAVLink telemetry from a ground station on UDP port";
    h.get_by_label(tick).scroll_to_me();
    run_for(&mut h, 200);
    h.get_by_label(tick).click();
    run_for(&mut h, 200);
    let tx = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    tx.send_to(&d, ("127.0.0.1", port)).unwrap();
    assert!(wait_until(&mut h, |h| h.query_by_label("12.60 V, 80 %").is_some()), "no battery in the telemetry panel");
    assert!(h.query_by_label("armed").is_some() && h.query_by_label("42.0 m").is_some(), "state or height missing");
    save(&mut h, "mavlink_telemetry");
}

/// Connections: one tab listing the network services; the MCP endpoint shows as listening
/// on its address once on, the rest as off.
#[test]
fn connections_view_lists_services() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    let port = h.state_mut().start_mcp_for_test("connections-view-test-token").unwrap();
    run_for(&mut h, 200);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label("🌐  Connections").click();
    run_for(&mut h, 300);
    for label in ["Remote control (rigctl server)", "Audio over UDP", "Assistants (MCP server)", "MAVLink telemetry (UDP)", "Bench instrument (SCPI)"] {
        assert!(h.query_by_label(label).is_some(), "{label} is missing");
    }
    assert!(h.query_by_label(&format!("127.0.0.1:{port}")).is_some(), "the MCP address is missing");
    assert!(h.query_by_label("listening").is_some(), "the MCP endpoint is not shown as listening");
    save(&mut h, "connections");
}

/// LimeRFE: the panel opens from the menu, its RX channel picker lists the channels grouped by
/// band, and only Off and Receive are offered: no TX mode and no cellular band the board runs only
/// in TX+RX.
#[test]
fn limerfe_panel_lists_rx_channels_without_tx() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness(None);
    run_for(&mut h, 200);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label("📶  LimeRFE front end…").click();
    run_for(&mut h, 300);
    assert!(h.query_by_label("Not connected").is_some(), "the panel did not open");
    assert!(h.query_by_label("Off").is_some() && h.query_by_label("Receive (RX)").is_some(), "the modes are missing");
    for tx in ["TX", "TX+RX", "Transmit", "Receive and transmit", "Band 1", "Band 7"] {
        assert!(h.query_by_label(tx).is_none(), "{tx} is offered");
    }
    assert!(h.query_by_label_contains("TX and TX+RX are not offered").is_some(), "the panel does not say why");
    let combo = |n: &egui_kittest::kittest::AccessKitNode<'_>| n.role() == egui::accesskit::Role::ComboBox && n.value().as_deref() == Some("1–1000 MHz");
    h.get_by(combo).scroll_to_me();
    run_for(&mut h, 100);
    h.get_by(combo).click();
    run_for(&mut h, 200);
    for label in ["Wideband", "Amateur", "Cellular", "1000–4000 MHz", "30 MHz (HF)", "144–146 MHz (2 m)", "430–440 MHz (70 cm)", "Band 38 (2570–2620 MHz)"] {
        assert!(h.query_by_label(label).is_some(), "{label} is not in the channel list");
    }
    for tx in ["Band 1", "Band 2/PCS-1900", "Band 3/DCS-1800", "Band 7"] {
        assert!(h.query_by_label(tx).is_none(), "{tx} is offered");
    }
    save(&mut h, "limerfe");
}

/// IoT devices: with MQTT off the tab says so; a switch added from the form is listed with its
/// On and Off buttons, disabled until the broker is connected.
#[test]
fn iot_panel_adds_a_switch_and_waits_for_the_broker() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness(None);
    run_for(&mut h, 200);
    h.get_by_label("Menu").click();
    run_for(&mut h, 200);
    h.get_by_label("🏠  IoT devices…").click();
    run_for(&mut h, 300);
    assert!(h.query_by_label_contains("MQTT is off").is_some(), "the tab does not say MQTT is off");
    h.get_by_label("Device name").click();
    run_for(&mut h, 5);
    h.get_by_label("Device name").type_text("Hall plug");
    h.get_by_label("Command topic").click();
    run_for(&mut h, 5);
    h.get_by_label("Command topic").type_text("cmnd/lamp/POWER");
    run_for(&mut h, 50);
    h.get_by_label("Add device").scroll_to_me();
    run_for(&mut h, 100);
    h.get_by_label("Add device").click();
    assert!(wait_until(&mut h, |h| h.query_by_label("Hall plug").is_some()), "the switch is not listed");
    run_for(&mut h, 100);
    for b in ["On", "Off"] {
        let n = h.get_by_label(b);
        assert!(n.accesskit_node().is_disabled(), "{b} is clickable without a broker");
    }
    save(&mut h, "iot");
}
