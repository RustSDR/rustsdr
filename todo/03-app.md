> [← TODO index](../TODO.md)

## 3. App

- [ ] Conversation hunter: a second radio that listens while the first keeps sweeping (one radio now stops sweeping while it listens).
- [ ] Activity monitor: Parquet export (the only Rust writer is the large Apache Arrow `parquet` crate).
- [ ] Passive radar: GMSK demod-and-remodulate for a cleaner GSM reference with two receivers.
- [ ] Space weather: no MUF/E-skip (no documented SWPC JSON feed).
- [ ] Window (SDR++, SDRangel): more than two views tiled, and dragging tabs into a layout (two views side by side are done; egui_dock 0.23, MIT, supports egui 0.38).
- [ ] Map and space (SDRangel): radio astronomy (a hydrogen-line spectrometer, Radio JOVE at 20.1 MHz, VLF sferics and whistlers) and noise figure; a weather radar overlay (METARs are done). Map overlays: repeaters (RadioID's repeater list and the Signal ID wiki carry no positions, so they need another source), EiBi, other web SDRs (OpenWebRX+). Not planned: the 3D globe and imagery. Rotators on a local serial port go through rotctld (no serial-port code).
- [ ] Chat and callsign lookup (OpenWebRX+).
- [ ] Transcription: CUDA/Vulkan builds of Whisper.
- [ ] UX leftovers: drawn icons instead of emoji.
- [ ] Digital FPV from a ground station (RTP video and MAVLink), only if wanted.
- [ ] SDRangel long tail: PER tester, IoT and VISA instrument control, LimeRFE, jog dial (ShuttleXpress), a large frequency display with TTS, pager message routing, a connections view; Discord presence (SDR++, low value).

### Signal workbench (what URH, inspectrum and SigDigger have; receive side only)
- URH's generator and send become the HackRF signal generator and frame builder (§ 4). Its fuzzer and simulator only in conducted mode against your own device.

### Flowgraph (design and order in docs/specs/flowgraph.md)
- [ ] Long tail: impairment blocks, generic OFDM, wavelets, socket/ZeroMQ outputs, a per-instance sample-rate hook in `sdr-plugin-api`.
- [ ] The opened graphs ("Open as flowgraph") tested on golden recordings, not only on synthetic signals.
- [ ] Transmit blocks (modulators, encoders, radio sinks) behind `sdr_core::tx::check`, the gate the HackRF transmit core uses (§ 4).

