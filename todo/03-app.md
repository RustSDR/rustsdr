> [← TODO index](../TODO.md)

## 3. App

- [ ] SDRangel long tail, still open: IoT device control (smart plugs and switches, beside the MQTT
  bridge that only reports), pager message routing (first check whether decode-watch rules already
  cover it), the packet error rate tester's transmit side (through the transmit gate), LimeRFE (needs
  serial-port code, which the app does not have).
- [ ] `rustsdr transmit-sdr` takes `flow:` graphs, as the Transmit tab does.
- Not planned: the 3D globe and imagery. Rotators on a local serial port go through rotctld (no
  serial-port code).

### Checks that need hardware or real recordings
- [ ] Jog dial on a real ShuttleXpress (macOS and Windows may refuse the HID device; on Linux, check
  the system driver comes back after the app lets go).
- [ ] Hydrogen line with a dish and LNA; the LSR correction against a published calculator.
- [ ] GSM passive-radar reference on a real base station with two coherent receivers.
- [ ] Conversation hunter with two real radios.
- [ ] Flowgraph ZeroMQ PUB against a C-library ZeroMQ peer (GNU Radio).

### Signal workbench (what URH, inspectrum and SigDigger have; receive side only)
- URH's generator and send become the HackRF signal generator and frame builder (§ 4). Its fuzzer and simulator only in conducted mode against your own device.
