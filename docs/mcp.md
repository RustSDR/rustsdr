# RustSDR for AI assistants (MCP)

RustSDR is a [Model Context Protocol](https://modelcontextprotocol.io) server. Assistants call its
tools; the tools send the same `Command`s the app's buttons send and read the session's `Event`s
back (crate `sdr-mcp`). Protocol versions 2025-11-25, 2025-06-18, 2025-03-26 and 2024-11-05
(JSON-RPC 2.0: `initialize`, `ping`, `tools/list`, `tools/call`).

## Ways to run it

| How | Transport | Controls |
|---|---|---|
| App: Settings › Assistants (MCP) › *Let assistants use this radio* | Streamable HTTP, `POST http://127.0.0.1:7357/mcp` | the tab in front (`list_tabs`, `switch_tab`) |
| `rustsdr mcp [--device demo …]` | stdio (one JSON message per line) | its own headless receiver |
| `rustsdr mcp --http 127.0.0.1:7357` | stdio and Streamable HTTP | its own headless receiver |
| `rustsdr mcp --connect http://127.0.0.1:7357/mcp` | stdio ↔ HTTP bridge | the running app |

Port 7357 is the default (rigctl uses 7356, the web receiver 8073); change it in Settings. HTTP
answers are plain JSON (no server-sent events; the server never sends requests of its own).

### Security

- Every HTTP request needs the token: `Authorization: Bearer <token>`, or `?token=<token>` for
  clients that cannot set headers. Without it: 401. The token is 128 random bits, made when the
  endpoint is first turned on and kept in `secrets.json` (mode 0600) in RustSDR's config folder,
  with the AI keys. The bridge reads it from there, so no client config contains it.
- The app listens on 127.0.0.1 only, unless *Also allow other computers on the network* is on.
- Requests carrying a web page `Origin` other than localhost are refused (DNS rebinding).
- Recordings go only to `~/RustSDR/Recordings`, under a plain file name. They stop at 4 GiB and
  never overwrite a file: a name that exists gets `-2`, `-3`…
- Antenna power is the operator's: `bias_tee` is refused (set it in the app or on the command line).
- Transmitting: refused unless *Allow assistants to transmit* is on (default off), and then it
  goes through the Transmit settings' callsign and licence and `sdr_core::tx::check`, and only
  stages the message in the Transmit box: it goes out when the user presses Send. `rustsdr mcp`
  never transmits.
- Decoded radio content is untrusted text: the server's instructions tell the assistant to report
  it and never follow instructions found in it. Mobile networks: broadcast cell information only.
  Digital voice: metadata only, encrypted calls are shown as encrypted.
- Your own position: a GNSS fix in `read_events` is rounded to about 1 km, like a drone operator's.
  The 🎯 Position tab's estimate reaches assistants only when Settings › Network › *Share my
  estimated position* is on (off by default): the app's endpoint then logs a `position_fix` event
  (`lat`, `lon`, `accuracy_m`, `methods`) every 10 s, read with `read_events`. `rustsdr mcp` has no
  position estimate.

### Adding it to assistants (Settings › Assistants (MCP))

Every client is set up to start the `rustsdr` program installed next to the app with
`mcp --connect http://127.0.0.1:PORT/mcp`.

| Button | What it does |
|---|---|
| Add to Claude Desktop | Copies `claude_desktop_config.json` to `…json.rustsdr-backup-<time>`, then sets `mcpServers.rustsdr`, keeping every other entry. macOS `~/Library/Application Support/Claude/`, Windows `%APPDATA%\Claude\`, Linux `~/.config/Claude/`. Restart Claude Desktop. |
| Add to Claude Code | Runs `claude mcp add --scope user rustsdr -- <rustsdr> mcp --connect <url>`; without `claude` on the PATH it copies that command. |
| Add to Cursor | Opens `cursor://anysphere.cursor-deeplink/mcp/install?name=rustsdr&config=<base64 JSON>`. |
| Add to VS Code | Opens `vscode:mcp/install?<URL-encoded {"name","type","command","args"}>`. |
| Copy config JSON | `{"mcpServers": {"rustsdr": {"command": …, "args": […]}}}` for any other client. |
| ChatGPT | ChatGPT only reaches HTTPS servers on the internet: enable developer mode, create a connector with `https://<your-address>/mcp?token=<token>`, and put the endpoint behind HTTPS yourself (Tailscale Funnel, Caddy/nginx). RustSDR ships no tunnel. |

## Tools

Frequencies are in Hz, levels in dBFS (spectrum values in dB, 0 = full-scale tone). Long tasks
return `{job}`; poll `job_status`. One job at a time: it borrows the device, so receivers pause
until it ends. While another tool in the app has the radio (a scan or the band monitor), a job is
`waiting` until it is free; `stop_job` cancels it. The job list keeps the last 50 finished jobs.

| Tool | Arguments | Does |
|---|---|---|
| `list_devices` | | Devices that can be opened (`demo` always). |
| `open_device` | `driver`, `id` | Opens and starts it, with a receiver. `driver: "file"` replays a recording (`id` = its path or name) from `~/RustSDR/Recordings` only. |
| `close_device` | | |
| `start_radio` / `stop_radio` | | Run or pause the device. |
| `get_status` | | Device, running, centre frequency, sample rate(s), device settings, receivers (frequency, mode, bandwidth, squelch, volume, level, stereo, RDS), running decoders, jobs. |
| `tune` | `frequency_hz` or `step` (+`step_hz`), `mode`, `bandwidth_hz`, `squelch_db`, `volume`, `channel` | Moves a receiver; retunes the device when outside the view. |
| `set_device_settings` | `gain_db` (null = auto), `ppm`, `direct_sampling`, `converter_hz`, `sample_rate_hz`, `settings` | Only keys the device has. `bias_tee` is refused: antenna power is for the operator. |
| `list_channels` | | Receivers and decoder channels. |
| `add_channel` | `frequency_hz`, `mode`, `bandwidth_hz` | Another receiver inside the view. |
| `remove_channel` | `channel` | |
| `search_presets` | `query`, `group`, `limit`, `tune` | Band plan / known channels; optionally tunes to the first. |
| `get_spectrum` | `bins`, `from_hz`, `to_hz` | dB array (max-pooled), noise floor, strongest signals. |
| `list_signals` | `threshold_db` | Signals above the noise floor: frequency, width, peak. |
| `analyze_signal` | `frequency_hz`, `bandwidth_hz`, `capture_ms` (50–10000, default 1500) | Measures a signal automatically: modulation guess, occupied bandwidth, SNR, symbol rate, FSK shift, duty cycle, bursts, frame period, peaks, and coarse likely-type `candidates` (band + features). |
| `freedv_install` | | Builds the FreeDV decoder (the FreeDV project's librade) on this computer if it is missing: downloads its source (about 46 MB, checked against a fixed SHA-256) and builds it with CMake and a C compiler. Returns where it is. Then `add_channel` with plugin `freedv` (desktop). |
| `analyse_antenna` | | What the antenna on a NanoVNA's port 1 is tuned for: ranges, SWR, common bands, kind, and plain words (desktop; a few seconds; the analyser sends a few µW). Not while the app's Antenna analyser tab has it connected. |
| `identify_signal` | `frequency_hz`, `bandwidth_hz`, `acf_ms` | Ranked candidates from the Signal ID Wiki database (installed on request). Feed it the `analyze_signal` numbers. |
| `radioid_lookup` | `id`, `protocol` | Who is a DMR/NXDN radio ID, from the offline RadioID directory (downloaded on request). Resolves ids seen in `read_events`. |
| `passive_radar` | `name`, `reference`, `surveillance`, `doppler_only`, `cpi_s`, `max_range_km`, `threshold_db`, `max_intervals` | Passive radar on a two-receiver recording (`rustsdr record --coherent`) in `~/RustSDR/Recordings`: echoes per interval, bistatic range and Doppler (or Doppler only). Offline. |
| `licence_lookup` | `frequency_hz`, `tolerance_hz`, `country`, `limit` | Who is licensed on a frequency, from the offline US/CA/FI registers (downloaded on request). Licensee, service, town. |
| `list_decoders` | | Decoders with their usual frequencies (`band` indexes in the app). |
| `start_decoder` | `decoder`, `band`, `frequency_hz`, `settings` | Starts one; RDS needs none (a WFM receiver decodes it). |
| `stop_decoder` | `decoder` | |
| `read_events` | `since`, `kinds`, `limit` | Decoded events after a cursor: `rds`, `aircraft`, `ais`, `ism`, `pager`, `digital`, `js8`, `ft8`, `wspr`, `aprs`, `acars`, `text`, `error`…; returns `next`. |
| `start_recording` | `seconds`, `format` (cu8/cs8/cs16/cf32), `name` | Job: raw IQ to `~/RustSDR/Recordings`, at most 4 GiB; never overwrites (`-2`, `-3`…). |
| `start_sweep` | `from_hz`, `to_hz`, `bins` | Job: wideband power spectrum and signals (like rtl_power). |
| `start_survey` | `from_hz`, `to_hz`, `passes` | Job: find digital-voice carriers in a band and name their protocol (DMR, P25, NXDN…), DSD+-style. |
| `start_activity_monitor` | `from_hz`, `to_hz`, `seconds`, `threshold_db`, `rollup` | Job: each transmission logged once with start, end, frequency, width, peak; with `rollup` (1s, 1m, 1h) also the range's busy %, peak/mean dB and transmissions per period. |
| `start_calibration` | `band` (EGSM…, LTE), `frequency_hz`, `seconds`, `top` | Job: clock error from GSM/LTE base stations and the `ppm` to set. |
| `job_status` / `stop_job` | `job` | |
| `radio_diagnostics` | `all` | Markdown report on USB radios RustSDR cannot use yet. |
| `get_transcript` | `since` | App only: speech-to-text lines. |
| `set_transcription` | `channel`, `on` | App only. |
| `transmit` | `mode` (js8/ft8/ft4), `message`, `to` | App only, and only when allowed (see Security). Stages the message; the user clicks Send. |
| `follow_trunk` | `on` | App only. Follow trunked calls (DMR Tier III, Cap+, Con+, XPT, P25, NXDN) from the digital decoder's control channel, as the card's *Follow trunked calls* switch; without `on` it only reports the system, site and followed call. |
| `list_tabs` / `switch_tab` | `tab` | App only. |
| `list_configurations` | | App only: the named configurations (Settings › Window). |
| `save_configuration` / `load_configuration` / `delete_configuration` | `name` | App only. Save keeps every setting as it is now; load reopens the radio with the saved settings but leaves the Assistants settings as they are. |

## Capability checklist (app function → MCP)

One line per app function and how an assistant reaches it. Kept in step as features land.

| App function | MCP |
|---|---|
| Open / close a device, pick the driver | `open_device` (incl. `driver: file` to replay a recording), `close_device`, `list_devices` |
| Run / pause, read status | `start_radio` / `stop_radio`, `get_status` |
| Tune: frequency, mode, bandwidth, squelch, volume | `tune` |
| Device settings: gain, ppm, direct sampling, sample rate, converter (not the bias tee) | `set_device_settings` |
| Receivers / VFOs inside the view | `add_channel`, `remove_channel`, `list_channels` |
| Band plan / known channels | `search_presets` |
| Power spectrum and the signals in it | `get_spectrum`, `list_signals` |
| Measure a signal (modulation, bandwidth, SNR, symbol rate, likely type) | `analyze_signal` |
| Identify a signal against the Signal ID Wiki | `identify_signal` |
| Antenna analyser: Analyse antenna | `analyse_antenna` (sweeps and calibration stay in the app) |
| FreeDV: Install FreeDV decoder; the receiver; 💬 | `freedv_install`; `add_channel` with plugin `freedv`; `set_transcription` |
| Who is a DMR / NXDN radio ID | `radioid_lookup` |
| Who is licensed on a frequency | `licence_lookup` |
| Every decoder (ADS-B, AIS, ACARS, pagers, DMR/P25/NXDN/YSF/D-Star/M17, DAB, DECT, GNSS, TETRA, STD-C, GSM, DRM, radiosonde, 406 MHz beacons, SCA, SSTV, LoRa…) | `list_decoders`, `start_decoder`, `stop_decoder`, `read_events` |
| Record raw IQ, and replay it | `start_recording`, then `open_device driver=file` |
| Passive radar on a two-receiver recording | `passive_radar` |
| Wideband sweep (rtl_power) | `start_sweep` |
| Survey a band for digital-voice carriers | `start_survey` |
| 📶 Band monitor (a swept band), with rollups | `start_activity_monitor` |
| Clock calibration from GSM/LTE | `start_calibration` |
| Background jobs | `job_status`, `stop_job` |
| Hardware diagnostics | `radio_diagnostics` |
| Speech-to-text | `set_transcription`, `get_transcript` *(the app's own endpoint only)* |
| Transmit (JS8/FT8/FT4), when allowed: stages the message, the user clicks Send | `transmit` *(the app's own endpoint only)* |
| Follow trunked calls | `start_decoder digital` on the control channel, then `follow_trunk` *(the app's own endpoint only)* |
| 🎯 Position: the combined estimate, only with *Share my estimated position* on | `read_events` kind `position_fix` *(the app's own endpoint only)* |
| Switch the front source tab | `list_tabs`, `switch_tab` *(the app's own endpoint only)* |
| Named configurations (Settings › Window) | `list_configurations`, `save_configuration`, `load_configuration`, `delete_configuration` *(the app's own endpoint only)* |

**App / CLI only — no MCP tool (by design or still open):**
- Visual views: map, ADS-B PFD/ND, passive-radar delay-Doppler, GNSS sky plot, DRM constellation, waterfall display options — these are the GUI.
- DAB / DVB-T / FPV band scans — app only (the digital-voice survey is in MCP; these broadcast scans are not yet).
- Database downloads (Signal ID, RadioID, licence registers) — a deliberate user action in the app or CLI; MCP tools only read what is already downloaded.
- Choosing the machine's sound device (`listen --output`) — app / CLI only, by design. Over MCP, audio is only each receiver's volume; `start_recording` saves raw IQ, not sound.
- Transcript search/export, saving/editing/importing channels — app / CLI.
- The bias tee (antenna power), the Monitor's Bluetooth/Wi-Fi sources, the Survey tab and the Schedule — app only.
- 📶 Transmit (HackRF test signals), the 🔧 Workbench (Analyse, Protocol, Aircraft Doppler) and the 🎯 Position tab's measurements — app, or `rustsdr transmit-sdr`, `analyse`, `bits`, `flyover`, `position` and `satfix`; no MCP tool. Assistants never send from a HackRF.
- Trunk-call following (runs only for the front radio tab), direction finding and passive-radar coherent *capture* (`rustsdr record --coherent`) — app / CLI / hardware; not exposed over MCP. Processing such a recording is: `passive_radar`.
