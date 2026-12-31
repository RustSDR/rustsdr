> [← TODO index](../TODO.md)

## 4. Devices and remote

- [ ] The sound card as IQ in the browser build (the desktop has `soundiq://`): a stereo input through the browser's media API with its voice processing (echo cancelling, gain control, noise suppression) turned off.

Nothing else in this list can be done right now. Each row says what blocks it and when it was last tried. Move a row back to a checkbox item once its blocker is gone.

| Item | Why it is not done yet | Last tried |
|---|---|---|
| Remote listening in Opus (browsers decode it with WebCodecs, which needs HTTPS: `--tls`) | The pure-Rust Opus encoders (rusty-opus, opus-pure, opus-rs: BSD-3-Clause; oxideav-opus: MIT) are new single-maintainer crates: one must have its code reviewed before it is added | 2026-12-31 |
| MCP tools for drones, radar and direction finding | Need that hardware to test against | 2026-12-31 |
| SpyServer client | No public protocol description: only its author's header with no licence, copied into other clients | 2026-12-31 |
| The SDR++ Server's own source settings (its UI draw lists) | About 700–900 lines: 28 kinds of draw step to parse and draw, and the server's replies come mixed into the sample stream, so settings must wait for a reply while samples keep arriving. No SDR++ server here to check it against. (Compressed samples are done) | 2026-12-31 |
| KiwiSDR in the browser build over its WebSocket | An https page may only open `wss://`, and Kiwis serve plain `ws://`. The browser's radio worker also cannot wait for a device's answers, so a new asynchronous device path would be needed (the same blocker as Pi nodes in the browser) | 2026-12-31 |
| Pi nodes in the browser build over their WebSocket port | About 500 lines: the browser's radio worker cannot wait for the node's answers (opening, pairing, commands), and an https page needs `wss://`, which the node does not serve, so a TLS proxy is needed anyway. (The desktop app connects over `ws://`) | 2026-12-31 |
| Raw IQ streams in the browser build | Browsers cannot open raw TCP or UDP sockets | 2026-12-31 |
| Input corrections: baseband filter on the MSi2500, SDRplay IF mode and notch (also rsp_tcp's antenna, notch and LNA state), Airspy HF+ AGC threshold, BladeRF bias tee | Each needs its radio to check. The SDRplay ones go through SDRplay's closed API today | 2026-12-31 |
| Native SDRplay RSP1A, RSP1B, RSP2, RSPduo, RSPdx(-R2) and nRSP-ST drivers, so SDRplay's closed API is no longer needed | Large (L), and needs an RSP to check each step. Sources: libmirisdr-6 (github.com/BertoldVdb/libmirisdr-6, GPL-2.0-or-later) with its bridge firmware msi2500-pps (MIT), and OpenRSP (openrsp.dev, GPL-3.0-or-later). Start from libmirisdr-6 with the RSP1A, against a real one, and list what is ported in THIRD_PARTY.md | 2026-12-31 |
| Mini SDR and RSP1 spur list (the receiver's own lines near multiples of 12 and 24 MHz and on a 38.4 kHz grid) | The 231-line list (`DefaultNotchLines.h`) is not in OpenRSP's published source tarball, its only download, and there is no public repository. Measuring the lines needs a Mini SDR or RSP1 | 2026-12-31 |
| Mini SDR driver from libmirisdr-6 and msi2500-pps: open firmware so the stream survives rate changes and USB stalls, lost-sample markers, real modes with half the USB data, decimation bypass up to about 30 MS/s, rates down to about 3.5 kS/s, frequency lists hopped inside the receiver, GNSS PPS time stamps | Each step needs a Mini SDR to check (firmware loading and USB timing cannot be tested without one). M each | 2026-12-31 |
| Native Pluto, Lime and BladeRF drivers (today through SoapySDR; the ANTSDR E200/E310/E316 speak the same iiod protocol) | Each needs its board. Pluto: libiio's USB backend (LGPL-2.1-or-later) speaks the iiod text protocol over bulk pipes; sdr-usb needs interface-recipient requests, bulk OUT and an interface claim first. LimeSDR Mini: the LMS7002M bring-up and FT601 stream setup from LimeSuite (Apache-2.0) is thousands of lines. bladeRF: four libbladeRF files have no header and count as LGPL-2.1-only (do not copy from them); the host must load the FPGA image from Nuand. SDRplay v3 stays out (closed API). Not supported at all: FUNcube Pro/Pro+, Perseus, RFspace/NetSDR, Hermes Lite 2/HPSDR/Red Pitaya, Fobos, RFNM, Harogic, Aaronia Spectran, HydraSDR, DragonLabs, SDDC/RX888, KC SDR, XTRX, FreeSRP, UmTRX | 2026-12-31 |
| rigctl: an allowlist of hosts | Not needed while the rigctl server listens on 127.0.0.1 only, as it does | 2026-12-31 |
| A scripting API (SDRangel) | Needs the owner to choose a scripting language and how far scripts may reach (the radio, files, the network, transmit). (The reverse API is done: `--reverse-api URL`) | 2026-12-31 |
| Pi node: A/B updates | A second root partition and signed update bundles: large, and needs a Pi and an update server to test | 2026-12-31 |
| Pi node: the Pi's own Bluetooth in the presence counter | Needs a Pi with Bluetooth to test | 2026-12-31 |
| HackRF transmit in the browser build (WebUSB bulk OUT) and the Transmit tab there | Transmit code is not shipped untested: needs a HackRF to check | 2026-12-31 |
| HackRF on air: a weak carrier in the 433 MHz SRD segment received by an RTL-SDR (`cargo test --release -p sdr-server on_air_carrier -- --ignored --nocapture`), then each modulator into a cable with attenuators and RustSDR's own decoder on the other end | Needs a HackRF, attenuators and a cable | 2026-12-31 |
| M17 transmit | No Codec 2 encoder or M17 modulator in the tree | 2026-12-31 |
| ATV and DATV transmit (DVB-S/S2; the QO-100 uplink needs an amplifier and a filter) | A DVB-S2 modulator is a large new transmitter, and the uplink needs hardware. (Spectrum painting is done) | 2026-12-31 |
| A DRM test signal for conducted tests | The DRM synthesiser fills in the tables the standard defines in its own way, so only RustSDR would decode it. (DAB and DVB-T are done) | 2026-12-31 |
