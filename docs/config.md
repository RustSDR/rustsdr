# Presets as JSON

Frequency tables and other presets are JSON documents, not code. The built-in ones are in the
repository's `config/` folder and compiled into RustSDR. Your own file with the same name in the
settings folder (macOS: `~/Library/Application Support/rustsdr/`, Windows: `%APPDATA%\rustsdr\`,
Linux: `~/.config/rustsdr/` or `$XDG_CONFIG_HOME/rustsdr/`) is merged in when RustSDR reads
it: an entry with the same `name` replaces the built-in one, a new name is added. A broken file
is reported in the app and the built-in list is used.

Code reads them through `sdr_catalog` (crates/sdr-catalog): the port is `ConfigSource` (where a
named document comes from), with the adapters `Builtin` (the `config/` files) and `Folder` (your
settings folder). `sdr_catalog::load` merges the two by key.

| Document | Used by | Entry fields |
|---|---|---|
| `monitor-bands.json` | 📶 Band monitor: band presets (*Listen with* Radio) | `group`, `name`, `lo_hz`, `hi_hz`, `channel_hz`, `kind` (a signal-kind name) |
| `signal-kinds.json` | 📶 Band monitor: "Signals that count" | `name`, `about`, `min_hz`, `max_hz` (absent: no upper limit), widths measured 8 dB below the peak |
| `decoder-bands.json` | Decode tab: where each decoder card can listen | `decoder` (the card's id; your entry replaces that card's whole list), `bands`: `label`, `hz`, `about`, `preset` (plugin preset, absent: its defaults), and what Start sets on the radio: `mode` (receiver mode: `Nfm`, `Wfm`, `Am`, `Usb`, `Lsb`, `Dsb`, `Cw`) and `bandwidth_hz` (absent: the card's own), `sample_rate_hz` (lowest rate wanted; the radio takes the lowest it offers at or above it, else its fastest; never below what the decoder accepts), `settings` (an object merged into the decoder's settings, e.g. LoRa `{"preset": null, "sf": 8, "bw_hz": 62500, "sync_word": 18}`). A band that leaves these out takes them from the built-in band with the same `hz` and `preset` |
| `room-sweep-bands.json` | Room sweep: the bands it sweeps | `name`, `lo_hz`, `hi_hz` |
| `room-sweep-expected.json` | Room sweep: services expected in a band | `name`, `lo_hz`, `hi_hz`, `steady` (sends all the time; absent: false) |
| `room-sweep-suspect.json` | Room sweep: bands where any signal deserves a look | `name` (why), `lo_hz`, `hi_hz` |
| `drone-bands.json` | 📶 Band monitor › Drone links band presets, `rustsdr activity --band` | `id` (short name), `name`, `lo_hz`, `hi_hz` |
| `converters.json` | 📡 Radio › Converter presets | `name`, `hz` (real frequency minus the radio's: LNB LO, or minus an up-converter's) |
| `transmit-bands.json` | Transmit lock (CEPT / IARU Region 1) | `name`, `from_hz`, `to_hz`, `licence` (`none` or `amateur`), `max_mw`, `duty` (share of the time a transmitter may be on, e.g. `0.01`). Built in only: a file of your own is not read, so it cannot widen the lock |
| `transmit-protected.json` | Transmit lock: bands refused in every mode, even into a cable (aviation, marine, 406 MHz, GNSS, mobile networks) | `name`, `from_hz`, `to_hz`. Built in only |
| `tempest.json` | 🛡 Survey › 💻 This computer: suggested frequencies | `name`, `why` (one line), `mhz` (a list), `hf_only` (needs direct sampling or an upconverter; absent: false) |
| `satellites.json` | 🗺 Map › 🌍 Satellites, 🎯 Position › Satellite Doppler | keyed by `norad`, not `name` ([satellites.md](satellites.md)) |
| `band-plans.json` | Settings › Display › *Band plan*: the bands drawn along the spectrum | `name`, `about`, `bands`: `name`, `lo_hz`, `hi_hz`, `kind` (`amateur`, `broadcast`, `aviation`, … picks the colour) |
| `services.json` | 📶 Band monitor (the mode and filter a signal you click is heard with) and the Workbench's Analyse page (the services at a frequency) | keyed by `id`: `name`, `group`, `about`, `ranges_hz` (`[lo, hi]` pairs; none: anywhere), `raster_hz`, `width_hz` (`[min, max]`), `modulation`, `listen` (`mode`, `bandwidth_hz`), `decode` (decoder `id`, `preset`, `mode`, `bandwidth_hz`), and optional signal details (`symbol_rate`, `fsk_levels_hz`, `afsk_hz`, `subcarriers_hz`, `ofdm`, `tdma`, `line_rate_hz`, `chirp`, `code_ms`, `kind`, `sweep`) |

The band monitor documents and `satellites.json` are re-read when you change them. The others are
read once: your changes apply at the next start. The `rustsdr` command line uses the built-in
documents only.

What stays in code: values that belong to a protocol standard and are used by the DSP or a decoder
(symbol rates, sync words, a decoder's own channel raster or IF, such as the FPV video channel
table and its sweep ranges, or the DECT and DVB-T channel maths), the demodulator bandwidth
choices per mode, the passive-radar illuminator bands (tied to its two modes), test vectors and
test-only values, and the demo radio's synthetic scenes (plugins/devices/demo: a made-up world, not
configuration).

*✏ My bands…* in the 📶 Band monitor creates `monitor-bands.json` with an example and shows it.
Changes are picked up within a couple of seconds.

The same settings folder holds the app's own files: `settings.json` (everything set in ⚙ Settings
and the tabs; a damaged one is kept as `settings.json.bad` and defaults are used) and `secrets.json`
(API keys, pairing codes and tokens, encrypted and readable by your user alone). The browser build
keeps them in the site's local storage.
