# Your own satellites

The Map's 🌍 Satellites view lists a built-in set (the ISS, the weather satellites Meteor-M N2-3,
Meteor-M N2-4, MetOp-B and MetOp-C, and several amateur satellites). Add more with
**✏ My satellites…**: it opens `satellites.json` in the RustSDR settings folder (on macOS
`~/Library/Application Support/rustsdr/`), created with one example the first time. Saved changes show up at once.

The file is a JSON list. Each entry:

| Field | Needed | Meaning |
|---|---|---|
| `norad` | yes | NORAD catalogue number; the orbit is downloaded from CelesTrak by it. An entry with the same number as a built-in one replaces it. |
| `name` | yes | Shown in the list. |
| `about` | no | One line on what you can hear. |
| `downlinks` | no | List of `{ "label", "hz", "mode", "bandwidth_hz" }`; mode is `fm`, `wfm`, `am`, `usb`, `lsb`, `cw` or `dsb` (default `fm`; any other mode tunes as `fm`). Each becomes a button that tunes it and follows Doppler. |
| `tle` | no | `["line 1", "line 2"]`: use these orbit lines instead of downloading (for satellites CelesTrak does not list, or before launch data is public). |

```json
[
  {
    "norad": 53106,
    "name": "IO-117 (GreenCube)",
    "about": "Digital packet repeater (GMSK 1200 bit/s), high orbit: long passes.",
    "downlinks": [{ "label": "Digipeater", "hz": 435310000, "mode": "fm", "bandwidth_hz": 15000 }]
  }
]
```

**Pass alarms:** tick **🔔 Tell me 5 min before each pass** under a satellite's next pass. RustSDR
then gives a notice (and a system notification) five minutes before every pass that gets at least
10° up, also while the map is closed. Alarmed satellites refresh their orbit once a day by
themselves; every other orbit, the ISS included, is downloaded only when you press **Update orbit**.
A download that does not parse into a satellite leaves the cached orbit as it was.

**Satellite Doppler:** the 🎯 Position tab can work out where you are from passes of your own
satellites too. It uses an entry whose downlink mode is `cw`, `carrier`, `bpsk` or `qpsk`, or a
downlink labelled as a beacon in `usb`, `lsb` or `fm`; see [the guide](guide.md#satellite-doppler-your-position-from-satellite-passes).
