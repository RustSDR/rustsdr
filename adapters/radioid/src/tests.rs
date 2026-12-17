use super::*;

const USERS: &str = "RADIO_ID,CALLSIGN,FIRST_NAME,LAST_NAME,CITY,STATE,COUNTRY
2620001,OZ1ABC,Lars,Jensen,Odense,,Denmark
1023007,VA3BOC,Hans,,Cornwall,Ontario,Canada
not-a-number,X1X,Bad,,,,
2620002,,No callsign,,,,
2620003,\"OZ2\"\"Q\",\"Ann, Marie\",,\"Aarhus, C\",,Denmark
2620004,OZ3LONG,ThisFirstNameIsMuchLongerThanFortyCharactersAltogether,,,,Denmark
";

#[test]
fn csv_index_skips_bad_rows_and_caps_fields() {
    let ix = Index::parse_csv(USERS);
    assert_eq!(ix.len(), 4);
    let p = ix.get(2620001).unwrap();
    assert_eq!(
        p,
        Person {
            callsign: "OZ1ABC",
            first_name: "Lars",
            city: "Odense",
            country: "Denmark"
        }
    );
    assert_eq!(p.label(), "OZ1ABC Lars");
    assert_eq!(ix.get(1023007).unwrap().country, "Canada");
    let q = ix.get(2620003).unwrap();
    assert_eq!(
        (q.callsign, q.first_name, q.city),
        ("OZ2\"Q", "Ann, Marie", "Aarhus, C")
    );
    assert_eq!(
        ix.get(2620004).unwrap().first_name.chars().count(),
        FIELD_MAX
    );
    assert!(ix.get(2620002).is_none() && ix.get(5).is_none());
}

#[test]
fn names_read_the_right_list_once() {
    let cfg = std::env::temp_dir().join(format!("sdr-radioid-names-{}", std::process::id()));
    std::fs::create_dir_all(dir(&cfg)).unwrap();
    std::fs::write(dir(&cfg).join("user.csv"), USERS).unwrap();
    std::fs::write(
        dir(&cfg).join("nxdn.csv"),
        "RADIO_ID,CALLSIGN,FIRST_NAME\n4711,DL1NX,Kai\n",
    )
    .unwrap();
    let n = Names::new(&cfg);
    assert!(n.peek("DMR", 2620001).is_none(), "not loaded yet");
    assert_eq!(n.get("DMR", 2620001).unwrap().label(), "OZ1ABC Lars");
    assert_eq!(n.peek("DMR", 2620001).unwrap().callsign, "OZ1ABC");
    assert_eq!(n.get("NXDN48", 4711).unwrap().label(), "DL1NX Kai");
    assert!(n.get("NXDN96", 2620001).is_none());
    assert!(n.get("P25", 2620001).is_none());
    std::fs::remove_dir_all(&cfg).unwrap();
}

#[test]
fn repeaters_from_json() {
    let j = r#"{"rptrs":[
        {"id":238001,"callsign":"OZ0ABC","city":"Copenhagen","state":"","country":"Denmark","frequency":"434.73750","offset":"-2.000","color_code":1,"ipsc_network":"BrandMeister","trustee":["OZ1X"]},
        {"callsign":"BAD1","country":"Denmark","frequency":"n/a","color_code":1},
        {"callsign":"BAD2","country":"Denmark","frequency":"439.0","color_code":99},
        {"callsign":"","country":"Denmark","frequency":"439.0","color_code":1},
        {"callsign":"K6UHF","city":"Wrightwood","country":"United States","frequency":"449.74000","offset":"-5.000","color_code":"7","ipsc_network":"BrandMeister"}
    ]}"#;
    let r = parse_repeaters(j);
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].callsign, "OZ0ABC");
    assert_eq!(
        (r[0].freq_hz, r[0].color_code, r[0].offset.as_str()),
        (434.7375e6, 1, "-2.000")
    );
    assert_eq!(
        (r[1].country.as_str(), r[1].color_code),
        ("United States", 7)
    );
    assert!(parse_repeaters("not json").is_empty());
}

#[test]
fn annotate_names_dmr_and_nxdn_calls_only() {
    let name = |_: &str, group: bool, id: u32| match (group, id) {
        (true, 238) => Some("Denmark".to_string()),
        (false, 2620001) => Some("OZ1ABC Lars".to_string()),
        _ => None,
    };
    let mut p = json!({"protocol": "DMR", "kind": "voice_start", "call": "group", "src": 2620001, "dst": 238});
    annotate(&mut p, name);
    assert_eq!(
        (p["from_name"].as_str(), p["to_name"].as_str()),
        (Some("OZ1ABC Lars"), Some("Denmark"))
    );
    // A private call to radio 238 is not the talkgroup 238.
    let mut p = json!({"protocol": "NXDN48", "call": "private", "src": 1, "dst": 238});
    annotate(&mut p, name);
    assert!(p.get("from_name").is_none() && p.get("to_name").is_none());
    let mut p = json!({"protocol": "YSF", "src_call": "OZ1ABC", "src": 2620001});
    annotate(&mut p, name);
    assert!(p.get("from_name").is_none());
}

/// A one-shot HTTP server: answers each request with `reply(request)`.
fn serve(replies: usize, reply: impl Fn(&str) -> String + Send + 'static) -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for s in l.incoming().take(replies) {
            let mut s = s.unwrap();
            let mut req = Vec::new();
            let mut b = [0u8; 1024];
            while !req.ends_with(b"\r\n\r\n") {
                let n = s.read(&mut b).unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&b[..n]);
            }
            s.write_all(reply(&String::from_utf8_lossy(&req).to_lowercase()).as_bytes())
                .unwrap();
        }
    });
    format!("http://{addr}/static/user.csv")
}

#[test]
fn update_is_a_conditional_get() {
    assert!(conditional_headers(None).is_empty());
    let m = Meta {
        etag: Some("\"abc\"".into()),
        last_modified: Some("Sun, 13 Dec 2026 05:01:54 GMT".into()),
    };
    assert_eq!(
        conditional_headers(Some(&m)),
        vec![
            ("If-None-Match", "\"abc\"".to_string()),
            (
                "If-Modified-Since",
                "Sun, 13 Dec 2026 05:01:54 GMT".to_string()
            )
        ]
    );

    let url = serve(2, |req| {
        if req.contains("if-none-match: \"abc\"") {
            "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into()
        } else {
            assert!(req.contains("user-agent: rustsdr\r\n"), "{req}");
            format!(
                "HTTP/1.1 200 OK\r\nETag: \"abc\"\r\nLast-Modified: Sun, 13 Dec 2026 05:01:54 GMT\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{USERS}",
                USERS.len()
            )
        }
    });
    let cfg = std::env::temp_dir().join(format!("sdr-radioid-dl-{}", std::process::id()));
    std::fs::create_dir_all(dir(&cfg)).unwrap();
    let dest = dir(&cfg).join("user.csv");
    let mut seen = 0;
    assert_eq!(
        fetch(&url, &dest, |d, _| seen = d, || false),
        Ok(Fetched::Updated(USERS.len() as u64))
    );
    assert_eq!(seen, USERS.len() as u64);
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), USERS);
    assert_eq!(meta(&cfg, "user.csv"), Some(m));
    assert_eq!(
        fetch(&url, &dest, |_, _| (), || false),
        Ok(Fetched::Unchanged)
    );
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), USERS, "kept");
    std::fs::remove_dir_all(&cfg).unwrap();
}

/// Downloads the three real lists, then updates them (expects 304). Needs the internet:
/// `RADIOID_DIR=/some/dir cargo test --release -p sdr-radioid -- --ignored --nocapture`
#[test]
#[ignore]
fn real_download_and_update() {
    let cfg = std::env::var_os("RADIOID_DIR")
        .map(PathBuf::from)
        .unwrap_or(std::env::temp_dir().join("sdr-radioid-real"));
    for round in ["download", "update"] {
        for (file, _) in LISTS {
            let t = std::time::Instant::now();
            let r = download(&cfg, file, |_, _| (), || false).unwrap();
            let size = std::fs::metadata(dir(&cfg).join(file)).unwrap().len();
            eprintln!(
                "{round} {file}: {r:?}, {size} bytes on disk, {:.1} s",
                t.elapsed().as_secs_f64()
            );
            if round == "update" {
                assert_eq!(r, Fetched::Unchanged);
            }
        }
    }
    let t = std::time::Instant::now();
    let n = Names::new(&cfg);
    n.load();
    let reps = repeaters(&cfg);
    eprintln!(
        "indexed {} DMR + {} NXDN IDs, {} repeaters in {:.2} s",
        n.dmr.get().unwrap().len(),
        n.nxdn.get().unwrap().len(),
        reps.len(),
        t.elapsed().as_secs_f64()
    );
}
