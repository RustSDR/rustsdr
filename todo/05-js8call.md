> [← TODO index](../TODO.md)

## 5. JS8Call

Nothing in this list can be done right now: every item is a check against real programs, rigs or services. Each row says what blocks it and when it was last tried. Move a row back to a checkbox item once its blocker is gone.

| Item | Why it is not done yet | Last tried |
|---|---|---|
| Real JS8Call: WAV round trip both ways, also at low SNR with added noise (spec open question 2) | Needs JS8Call installed, to decode our WAVs and make WAVs for ours | 2026-12-31 |
| The WSJT-X UDP output, the N1MM broadcast and the new API messages against real listeners and clients | Needs the real programs listening (N1MM Logger+ runs on Windows only) | 2026-12-31 |
| On air: typeahead on a real rig, and JS8Call-improved stations answering the waiting counts, `RETRIEVE MSG` and the inbox Reply targets | Needs an HF rig, an antenna, a licence and other JS8 stations on the air | 2026-12-31 |
| TCI, DX Lab Commander and Ham Radio Deluxe back ends | The rig path is rigctld only. Each back end needs its own program running with a rig, to test PTT on and off | 2026-12-31 |
| The started rigctld, DTR/RTS PTT, split and a rig's audio through `soundiq://` | Needs a real rig on a serial port and its sound card | 2026-12-31 |
| JS8NET, APRS-IS (grid reports, the `@APRSIS CMD` relay, the inbound read connection) and N3FJP against the real services | Sending to the live services needs a licensed callsign (and an APRS-IS passcode); N3FJP runs on Windows only | 2026-12-31 |
| Early decodes in a browser | Needs a person watching the browser build decode a JS8 signal: there is no browser test harness | 2026-12-31 |
