use super::*;
use serde_json::json;

const RX: LatLon = (55.70, 12.30);

fn tx(kind: Kind, id: &str, at: LatLon) -> Transmitter {
    Transmitter { kind, id: id.into(), name: id.into(), lat: at.0, lon: at.1, ..Default::default() }
}

fn off(a: LatLon, b: LatLon) -> f64 {
    geo::distance_m(a, b)
}

#[test]
fn events_are_collected_and_bad_ones_skipped() {
    let mut c = Collector::default();
    assert!(c.observe("vor", &json!({ "radial": 123.0, "quality": 0.99, "ident": "rsd" }), Some(114.5e6), 0.0));
    assert!(!c.observe("vor", &json!({ "quality": 0.99 }), None, 0.0), "no radial");
    assert!(!c.observe("vor", &json!({ "radial_deg": 10.0, "quality": 0.1 }), None, 0.0), "poor quality");
    assert!(c.observe("dab_tii", &json!({ "eid": 0xE0C1, "main": 3, "sub": 1, "level_db": -40.0, "delay_us": 12.5, "delay_ok": true }), None, 0.0));
    assert!(!c.observe("dab_tii", &json!({ "eid": "zz", "main": 3, "sub": 1 }), None, 0.0));
    assert!(c.observe("cell", &json!({ "tech": "gsm", "mcc": "238", "mnc": "01", "lac": 7, "cid": 42, "rx_time_us": 100.0, "power_dbfs": -30.0 }), None, 0.0));
    assert!(!c.observe("cell", &json!({ "power_db": -30.0 }), None, 0.0), "no id");
    assert!(!c.observe("ism", &json!({}), None, 0.0));
    let o: Vec<&Obs> = c.obs.values().collect();
    assert_eq!(o.len(), 5, "{o:#?}");
    let vor = o.iter().find(|o| o.kind == Kind::Vor).unwrap();
    assert_eq!((vor.keys.as_slice(), vor.freq_hz, &vor.meas), (&["RSD".to_string()][..], Some(114.5e6), &Meas::Bearing(123.0)));
    assert!(o.iter().any(|o| o.keys == ["E0C1-3-1"] && o.meas == Meas::Delay(12.5)));
    assert!(o.iter().any(|o| o.keys == ["238-1-7-42"] && o.meas == Meas::Timing(100.0, GSM_FRAME_US)));
}

#[test]
fn vor_bearings_use_the_stations_variation() {
    // Two VORs 30 km off, variation 4° east: the decoder reads radials 4° less than true.
    let (a, b) = (geo::destination(RX, 20.0, 30_000.0), geo::destination(RX, 110.0, 30_000.0));
    let db = vec![
        Transmitter { mag_var_deg: Some(4.0), freq_hz: Some(112.5e6), ..tx(Kind::Vor, "KAS", a) },
        Transmitter { mag_var_deg: Some(4.0), freq_hz: Some(114.5e6), ..tx(Kind::Vor, "RSD", b) },
    ];
    let mut c = Collector::default();
    for (s, f) in [(a, 112.5e6), (b, 114.5e6)] {
        let id = if f < 113e6 { "KAS" } else { "RSD" };
        c.observe("vor", &json!({ "radial_deg": geo::azimuth(s, RX) - 4.0, "quality": 1.0, "ident": id, "freq_hz": f }), None, 0.0);
    }
    let r = solve(&c, &db, &[], &Options::default(), None, 0.0);
    let f = r.methods[0].fix.as_ref().expect("a bearings fix");
    assert!(off((f.lat, f.lon), RX) < 50.0, "{f:?}");
    let comb = r.combined.unwrap();
    assert_eq!(comb.methods, [Method::Bearings]);
    assert!(r.rows.iter().all(|w| w.transmitter.is_some()));
    // Without the variation the fix moves by kilometres.
    let flat: Vec<Transmitter> = db.iter().map(|t| Transmitter { mag_var_deg: None, ..t.clone() }).collect();
    let g = solve(&c, &flat, &[], &Options::default(), None, 0.0).methods[0].fix.clone().unwrap();
    assert!(off((g.lat, g.lon), RX) > 1_000.0);
}

#[test]
fn dab_delays_give_tdoa_and_two_sites_a_hyperbola() {
    let sites: Vec<LatLon> = [0.0, 100.0, 200.0, 290.0].iter().enumerate().map(|(i, &az)| geo::destination(RX, az, 20_000.0 + 5_000.0 * i as f64)).collect();
    // Site 2 transmits 5 µs late on purpose (a known static delay).
    let db: Vec<Transmitter> = sites.iter().enumerate().map(|(i, &s)| Transmitter { delay_us: (i == 2).then_some(5.0), ..tx(Kind::Dab, &format!("E0C1-{}-1", i + 1), s) }).collect();
    let arrival = |i: usize| off(RX, sites[i]) / geo::C_M_PER_US + if i == 2 { 5.0 } else { 0.0 };
    let earliest = (0..4).map(arrival).fold(f64::MAX, f64::min);
    let mut c = Collector::default();
    for i in 0..4 {
        c.observe("dab_tii", &json!({ "eid": "E0C1", "main": i + 1, "sub": 1, "delay_us": arrival(i) - earliest, "delay_ok": true, "level_db": -50.0 }), None, 0.0);
    }
    let r = solve(&c, &db, &[], &Options::default(), None, 0.0);
    let f = r.methods[1].fix.as_ref().expect("a TDOA fix");
    assert!(off((f.lat, f.lon), RX) < 20.0, "{f:?}");
    assert_eq!(r.methods[1].used, 4);
    // Equal levels from unequal distances still give some area; it is labelled coarse.
    assert!(r.methods[3].fix.as_ref().is_none_or(|f| f.coarse));
    let two: Vec<Transmitter> = db[..2].to_vec();
    let r = solve(&c, &two, &[], &Options::default(), None, 0.0);
    assert!(r.methods[1].fix.is_none() && !r.methods[1].hyperbola.is_empty(), "{:?}", r.methods[1]);
}

/// DVB-T paths carry no site: listed by the user as `<MHz>-<n>` (n from the earliest), they give a
/// TDOA fix; a later event with fewer paths replaces the earlier set.
#[test]
fn dvbt_paths_give_tdoa_once_their_sites_are_listed() {
    let sites: Vec<LatLon> = [10.0, 130.0, 250.0].iter().enumerate().map(|(i, &az)| geo::destination(RX, az, 15_000.0 + 8_000.0 * i as f64)).collect();
    let arrival: Vec<f64> = sites.iter().map(|&s| off(RX, s) / geo::C_M_PER_US).collect();
    let db: Vec<Transmitter> = sites.iter().enumerate().map(|(i, &s)| tx(Kind::Dvbt, &format!("546-{}", i + 1), s)).collect();
    let paths: Vec<Value> = arrival.iter().map(|a| json!({ "delay_us": a - arrival[0], "level_db": -3.0 })).collect();
    let mut c = Collector::default();
    assert!(c.observe("dvbt_sfn", &json!({ "freq_hz": 546e6, "cell_id": 7, "paths": paths }), None, 0.0));
    let r = solve(&c, &db, &[], &Options::default(), None, 0.0);
    let f = r.methods[1].fix.as_ref().expect("a TDOA fix");
    assert!(off((f.lat, f.lon), RX) < 20.0, "{f:?}");
    assert!(r.rows.iter().any(|w| w.label == "DVB-T 546 MHz path 2" && w.transmitter.as_deref() == Some("546-2")), "{:?}", r.rows);
    // No frequency in the event: the dial's.
    c.observe("dvbt_sfn", &json!({ "freq_hz": null, "paths": [{ "delay_us": 0.0 }] }), Some(546e6), 0.0);
    assert_eq!(c.obs.values().filter(|o| o.group == "dvbt 546").count(), 1);
}

/// GSM cells with free-running clocks: calibrated at one place, then the receiver moves 3 km and
/// starts a new run with another clock zero.
#[test]
fn calibrated_cell_timing_finds_the_new_place() {
    let sites: Vec<LatLon> = [10.0, 130.0, 250.0, 320.0].iter().enumerate().map(|(i, &az)| geo::destination(RX, az, 6_000.0 + 2_000.0 * i as f64)).collect();
    let db: Vec<Transmitter> = sites.iter().enumerate().map(|(i, &s)| tx(Kind::Cell, &format!("238-1-7-{i}"), s)).collect();
    let starts = [1000.0, 2500.3, 333.3, 4000.9];
    // The cells are timed 4 s apart by a receiver whose clock runs 10 ppm slow (cells appear +10 ppm).
    let run = |at: LatLon, clock: f64, ppm: Option<f64>| {
        let mut c = Collector::default();
        for (i, s) in sites.iter().enumerate() {
            let at_s = 4.0 * i as f64;
            let rx = (starts[i] + off(at, *s) / geo::C_M_PER_US + clock - 10.0 * at_s).rem_euclid(GSM_FRAME_US);
            c.observe_from(3, "gsm", &json!({ "mcc": 238, "mnc": 1, "lac": 7, "cid": i, "rx_time_us": rx, "rx_at_s": at_s, "ppm": ppm }), None, 0.0);
        }
        c
    };
    let mut cal = Vec::new();
    assert_eq!(calibrate(&run(RX, 77.0, Some(10.0)), &db, RX, &mut cal, 1000.0), 4);
    let there = geo::offset(RX, 2_000.0, -2_200.0);
    let later = run(there, 4321.0, Some(10.0));
    let r = solve(&later, &db, &cal, &Options::default(), None, 2000.0);
    let f = r.methods[2].fix.as_ref().unwrap_or_else(|| panic!("{:?}", r.methods[2]));
    assert!(off((f.lat, f.lon), there) < 20.0, "{f:?}");
    // Without the carrier offset the drift between the timings spoils the fix.
    let r = solve(&run(there, 4321.0, None), &db, &cal, &Options::default(), None, 2000.0);
    assert!(r.methods[2].fix.as_ref().is_none_or(|f| off((f.lat, f.lon), there) > 1_000.0), "{:?}", r.methods[2]);
    // A day and a bit later the calibration has aged out.
    let r = solve(&later, &db, &cal, &Options::default(), None, 1000.0 + 90_000.0);
    assert!(r.methods[2].fix.is_none() && r.methods[2].note.contains("calibrate"), "{:?}", r.methods[2]);
    assert!(r.combined.is_none());
}

#[test]
fn unmatched_measurements_are_listed_but_not_used() {
    let mut c = Collector::default();
    c.observe("vor", &json!({ "radial": 10.0, "quality": 1.0, "ident": "ZZZ" }), Some(117.0e6), 0.0);
    let r = solve(&c, &[], &[], &Options::default(), None, 0.0);
    assert_eq!(r.rows.len(), 1);
    assert!(r.rows[0].transmitter.is_none());
    assert!(r.methods.iter().all(|m| m.fix.is_none()) && r.combined.is_none());
    assert!(serde_json::to_value(&r).unwrap()["methods"][0]["note"].as_str().unwrap().contains("2 stations"));
}

#[test]
fn a_wifi_fix_is_added_and_combined() {
    let mut r = solve(&Collector::default(), &[], &[], &Options::default(), None, 0.0);
    assert!(r.combined.is_none());
    let f = Fix::circle(RX.0, RX.1, 100.0);
    assert!((solve::K95 * f.ellipse.major_m - 100.0).abs() < 1e-9);
    r.add(Method::Wifi, f.clone(), 3);
    let c = r.combined.clone().unwrap();
    assert_eq!(c.methods, vec![Method::Wifi]);
    assert!(off((c.fix.lat, c.fix.lon), RX) < 0.01);
    // A second, equally good fix 200 m east: the combined one lies half-way, tighter than either.
    r.add(Method::Strength, Fix::circle(RX.0, geo::destination(RX, 90.0, 200.0).1, 100.0), 1);
    let c = r.combined.clone().unwrap();
    assert!((off((c.fix.lat, c.fix.lon), RX) - 100.0).abs() < 1.0, "{c:?}");
    assert!(c.fix.ellipse.major_m < f.ellipse.major_m);
    // Replacing keeps one result per method.
    r.add(Method::Wifi, f, 3);
    assert_eq!(r.methods.iter().filter(|m| m.method == Method::Wifi).count(), 1);
}
