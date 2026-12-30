# Spec: LimeRFE front-end control

- **Spec author:** the implementer, from the sources below.
- **Sources:**
  - LimeSuite (github.com/myriadrf/LimeSuite, Apache-2.0): `src/limeRFE/limeRFE.h` (public API, channel IDs, modes, error codes, ADC constants), `src/limeRFE/limeRFE_constants.h` (command bytes, buffer sizes, hello retries), `src/limeRFE/limeRFE_cmd.cpp` (serial settings, buffer layout of each command, reply parsing), `src/limeRFE/limeRFE_api.cpp` (baud rate, open sequence), `src/limeRFE/RFE_Device.cpp` (frequency to channel), `src/limeRFE/limeRFE_wxgui.cpp` (channel names, attenuation steps, notch and port rules, power and return-loss formulas, port enumeration).
  - SDRangel (github.com/f4exb/sdrangel, GPL-3.0): `plugins/feature/limerfe/limerfe.cpp` and `readme.md` (how a host drives the board: open, configure, mode, ADC reads; cellular FDD bands always in TX+RX; serial devices listed as `ttyUSB*` on Linux).

## Implementation status
- **Implemented in:** `adapters/limerfe` (protocol, client over a byte link, worker thread, serial port), `crates/sdr-app/src/ui/limerfe.rs` (panel), `crates/sdr-app/src/ui/connections.rs` (row).
- **Done / partial / not implemented:** §1–§7 done for the receive side; the TX side refused on purpose (§8); GPIO, fan, reset, get-config, the `_FULL` commands, the I2C route through a LimeSDR and the cellular power source not implemented.
- **Tests:** `adapters/limerfe` unit tests (`config_bytes`, `mode_bytes`, `tx_modes_refused`, `fdd_cell_bands_refused`, `channel_for_frequency`, `replies`, `power_and_swr`, `client_talks_to_a_fake_board`, `worker_switches_the_board_off_when_closed`, `worker_reports_a_silent_port`), `crates/sdr-app/tests/ui_render.rs` `limerfe_panel_lists_rx_channels_without_tx`.
- **Deviations from this spec:** the host always sends the TX channel equal to the RX channel and a fixed TX port (§4), as the board's TX path is never switched on. Replies shorter than 2 bytes (3 for an ADC read, 16 for the version) are errors, where LimeSuite accepts any length.
- **`shortcut:` limits in the code:** `crates/sdr-app/src/ui/limerfe.rs`: follow-the-radio uses the displayed centre frequency, so with a converter in front of the LimeRFE pick the channel by hand.

## Behaviour

### 1. Serial link
- USB serial, 9600 baud, 8 data bits, no parity, 1 stop bit, no flow control, raw mode (`limeRFE_api.cpp` `SERIAL_BAUDRATE 9600`; `limeRFE_cmd.cpp` `serialport_init`).
- LimeSuite's Linux port list scans `/dev/ttyUSB0…255`; SDRangel lists `ttyUSB[0-9]+`. On Windows LimeSuite lists `COM0…COM255` (via `QueryDosDevice`) and opens `\\.\COMn`, with DTR off "because in Windows each time the port opens the Arduino is reset" (`limeRFE_cmd.cpp` comment).
- A read waits for the full reply for at most 1 s (`read_buffer_fd`).

### 2. Hello (open)
After opening, send the single byte `0x00`, wait 200 ms, read 1 byte; the board answers `0x00`. Up to 10 attempts (`RFE_CMD_HELLO`, `RFE_MAX_HELLO_ATTEMPTS 10`, `RFE_TIME_BETWEEN_HELLO_MS 200`; `Cmd_Hello`). No answer: the device is not a LimeRFE.

### 3. Commands
Every command except mode and fan is a 16-byte buffer (`RFE_BUFFER_SIZE 16`), zero-filled, command byte first; the board answers with a buffer of the same size. Mode and fan are 2 bytes (`RFE_BUFFER_SIZE_MODE 2`).

| Command | Byte | Sent | Reply |
|---|---|---|---|
| Hello | `0x00` | 1 byte | `0x00` |
| Mode | `0xd1` | `[d1, mode]` | `[d1, result]` |
| Configure | `0xd2` | §4 | `[d2, result, …]` |
| Read ADC1 (forward power) | `0xa1` | `[a1, 0…]` | value = `buf[2]·256 + buf[1]` |
| Read ADC2 (return loss) | `0xa2` | `[a2, 0…]` | same |
| Read temperature | `0xa3` | (defined, unused by LimeSuite) | |
| GPIO 4/5 configure / set / get | `0xb1` / `0xb2` / `0xb3` | `[cmd, pin, value]` | get: `buf[1]` |
| Fan | `0xc1` | `[c1, on]` | |
| Get info (version) | `0xe1` | `[e1, 0…]` | `buf[1]` firmware, `buf[2]` hardware, `buf[3]`, `buf[4]` status (reserved) |
| Reset | `0xe2` | `[e2, 0…]` | |
| Get config | `0xe3` | `[e3, 0…]` | `buf[1..=9]` as the configure layout |
| `0xd3`, `0xd4`, `0xe4`, `0xe5` | mode/config full, get config full, I2C master | not used by the LimeSuite host code | |

Source: `limeRFE_constants.h` (`RFE_CMD_*`), `limeRFE_cmd.cpp` (`Cmd_*`). A version reply of firmware and hardware both `0xff` or both `0x00` means the link is wrong (`limeRFE_wxgui.cpp`).

### 4. Configure buffer
`[0xd2, rx_channel, tx_channel, rx_port, tx_port, mode, notch, attenuation, swr_enable, swr_source, 0 × 6]` (`Cmd_Configure`). A TX channel of −1 means "same as RX" in the API; the host replaces it before sending. Reply `buf[1]` is the result code:

| Code | Meaning (`limeRFE.h`) |
|---|---|
| 0 | success |
| 1 | the TX of the channel cannot go to that TX port |
| 2 | the RX of the channel cannot come from that RX port |
| 3 | TX+RX not allowed when RX and TX use the same port |
| 4 | wrong mode for a cellular channel: FDD bands 1, 2, 3, 7 only TX+RX; TDD band 38 only RX or TX |
| 5 | cellular RX and TX channels must be equal |
| 6 | wrong channel code |

RustSDR sends TX channel = RX channel and TX port 3 for the 30 MHz and 50–70 MHz channels, port 1 otherwise (the ports `limeRFE_wxgui.cpp` `SetConfigurationOptions` offers first for those channels).

### 5. Values
- **Channel IDs** (`limeRFE.h` `RFE_CID_*`), with the names `limeRFE_wxgui.cpp` shows:

| ID | Group | Name | Notch, RX on J5 |
|---|---|---|---|
| 1 | Wideband | 1–1000 MHz | yes |
| 2 | Wideband | 1000–4000 MHz | no |
| 3 | HAM | 30 MHz (HF) | yes |
| 4 | HAM | 50–70 MHz (6 & 4 m) | yes |
| 5 | HAM | 144–146 MHz (2 m) | yes |
| 6 | HAM | 220–225 MHz (1.25 m) | yes |
| 7 | HAM | 430–440 MHz (70 cm) | yes |
| 8 | HAM | 902–928 MHz (33 cm) | no |
| 9 | HAM | 1240–1325 MHz (23 cm) | no |
| 10 | HAM | 2300–2450 MHz (13 cm) | no |
| 11 | HAM | 3300–3500 MHz | no |
| 12, 13, 14, 15 | Cellular | Band 1, Band 2/PCS-1900, Band 3/DCS-1800, Band 7 | no |
| 16 | Cellular | Band 38 | no |

  `-2` is "auto" (host picks from the SDR's LO) and `100` "not selected"; neither is sent to the board.
- **Ports** (`RFE_PORT_*`): 1 = J3 "TX/RX", 2 = J4 "TX", 3 = J5 "30 MHz TX/RX". RX may use J5 only on the channels marked above (`SetConfigurationOptions`, `RxPortCheck`).
- **Modes** (`RFE_MODE_*`): 0 = RX, 1 = TX, 2 = none (both off), 3 = TX+RX.
- **Notch** (`RFE_NOTCH_ON 1`, `RFE_NOTCH_OFF 0`): the AM/FM broadcast notch, shown only on the channels marked above.
- **Attenuation**: 0–7, the RX attenuation in dB is 2 × value (0–14 dB) (`rfe_boardState.attValue`, the GUI's list).
- **SWR subsystem**: enable 0/1; source 0 = external coupler (connectors J18 and J17; the header comment says "J18 for forward and J17 for forward", the second meaning reflected), 1 = cellular (the cellular TX amplifier outputs).

### 6. Power and return loss (`limeRFE_wxgui.cpp` `CalculatePowerAndGamma`, `OnbtnReadADC`)
- `V = 5.0 · adc / 1024` (`RFE_ADC_VREF 5.0`, 10-bit ADC).
- External source: `P_dBm = −87 + V1 / (0.021 · 2) + 21 + correction`; `RL_dB = V2 / (0.021 · 2) + correction` (ADL5513 intercept at 100 MHz, 21 mV/dB slope).
- Cellular source: `P_dBm = −89 + V1 / 0.042 + 25 + correction`; no return loss.
- `Γ = 10^(−RL/20)`, `SWR = (1 + Γ)/(1 − Γ)` (infinite when Γ ≥ 1); `P_W = 10^((P_dBm − 30)/10)`.

### 7. Frequency to channel (`RFE_Device.cpp` `FreqToBand`, `RxPortCheck`)
First match in this order: 0–30 MHz → 3; 50–70 MHz → 4; 140–150 MHz → 5; 220–225 MHz → 6; 400–450 MHz → 7; 902–928 MHz → 8; 1220–1420 MHz → 9; 2300–2500 MHz → 10; 3300–3700 MHz → 11; 1 Hz–1 GHz → 1; otherwise → 2. If RX is on J5 and the result is not 3, 4, 5, 6 or 7, use 1.

### 8. What RustSDR refuses (receive side only)
The LimeRFE's TX path drives its own power amplifiers. RustSDR's transmit gate caps the HackRF's gain, not an external amplifier, so the board's TX path stays outside anything the app can check. The client refuses, before any byte is sent:
- modes 1 (TX) and 3 (TX+RX);
- cellular bands 1, 2, 3 and 7 (the board runs them only in TX+RX, §4 code 4);
- the cellular SWR source (it measures the cellular TX amplifier).

Only RX and none (off) are offered. On disconnect, panel close and app quit the host sends mode 2 (none).

## Test vectors
Byte-for-byte expectations from §3–§4, in `adapters/limerfe/src/lib.rs` tests:
- 2 m, J3, RX, notch on, 6 dB: `d2 05 05 01 01 00 01 03 00 00 00 00 00 00 00 00`.
- 30 MHz, J5, off, SWR external on: `d2 03 03 03 03 02 00 00 01 00 00 00 00 00 00 00`.
- Mode off: `d1 02`. Version request: `e1` then 15 zeros. ADC1 reply `a1 34 02 …` reads 0x0234 = 564.

## Open questions
- Whether opening the port on Linux and macOS resets the board (DTR), as LimeSuite says it does on Windows. The hello retries cover a restart of about 2 s.
- Whether the firmware echoes the command byte in every reply; LimeSuite only reads `buf[1]`, and so does RustSDR.
- Whether the board's USB serial chip is CDC-ACM (`ttyACM*`, `cu.usbmodem*`) or a UART bridge (`ttyUSB*`, `cu.usbserial*`); RustSDR lists every USB serial port.
