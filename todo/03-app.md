> [← TODO index](../TODO.md)

## 3. App

Nothing in this list can be done right now: every item is a check that needs hardware, a second program or a real network. Each row says what blocks it and when it was last tried. Move a row back to a checkbox item once its blocker is gone.

| Item | Why it is not done yet | Last tried |
|---|---|---|
| Jog dial on a real ShuttleXpress (macOS and Windows may refuse the HID device; on Linux, check the system driver comes back after the app lets go) | Needs a ShuttleXpress | 2026-12-31 |
| Hydrogen line with a dish and LNA; the LSR correction against a published calculator | Needs a dish, an LNA and a 1420 MHz feed | 2026-12-31 |
| GSM passive-radar reference on a real base station | Needs two coherent receivers sharing one clock; only one RTL-SDR is in reach | 2026-12-31 |
| Conversation hunter with two real radios | Needs a second radio; checked on the demo radio only | 2026-12-31 |
| Flowgraph ZeroMQ PUB against a C-library ZeroMQ peer (GNU Radio) | Needs GNU Radio or another libzmq program installed to listen | 2026-12-31 |
| LimeRFE on a real board: the hello after the port opens, replies at the expected lengths, RX and off accepted with the fixed TX port; power and SWR calibration with an external coupler | Needs a LimeRFE board and an external directional coupler | 2026-12-31 |
| IoT devices and pager rules against a real broker; pager speech on Windows | Needs a running MQTT broker with real devices on it, and a Windows machine for the speech | 2026-12-31 |

Not planned: the 3D globe and imagery. Rotators on a local serial port go through rotctld (no serial-port code).

Signal workbench (what URH, inspectrum and SigDigger have; receive side only): URH's generator and send become the HackRF signal generator and frame builder (§ 4). Its fuzzer and simulator only in conducted mode against your own device.
