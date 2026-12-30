# Spec: MAVLink telemetry and RTP H.264 from an FPV ground station

- **Sources:** the public MAVLink documentation (serialization: v1 and v2 frame layouts, the X.25
  checksum with CRC_EXTRA, v2 payload truncation and signing) and the common message set
  definitions; IETF RFC 3550 (RTP) and RFC 6184 (RTP payload format for H.264).

## Implementation status
- **Implemented in:** `crates/sdr-app/src/ui/mavlink.rs` (parsing, depacketising, the UDP listeners and
  the controls); the craft joins the drone list in `crates/sdr-app/src/ui/drones.rs`.
- **Done:** v1 and v2 frames, signature skipped (not verified); the five messages below; RTP single
  NAL unit, STAP-A and FU-A packets to an Annex B `.h264` file.
- **Not implemented:** decoding the video (no licence-compatible H.264 decoder in the app); FU-B,
  STAP-B, MTAP and interleaved mode; reordering by RTP sequence number; any message sent back.
- **Tests:** `crc_is_mcrf4xx`, `v1_and_v2_frames_in_one_datagram`,
  `bad_checksum_and_unknown_messages_are_skipped`, `rtp_single_stap_and_fragments`,
  `rtp_header_extension_csrc_and_padding`.
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:** none.

## Behaviour

### MAVLink frames
| | v1 | v2 |
|---|---|---|
| Start byte | 0xFE | 0xFD |
| Header after start | len, seq, sysid, compid, msgid (1 byte) | len, incompat flags, compat flags, seq, sysid, compid, msgid (3 bytes LE) |
| Checksum | CRC-16/MCRF4XX over header (without start) and payload, then CRC_EXTRA; little-endian | same |
| Extra | — | 13-byte signature when incompat flag bit 0 is set; trailing zero payload bytes are trimmed and read as zero |

The checksum's check value for "123456789" is 0x6F91. A frame with an unknown message id or a wrong
checksum is skipped byte by byte, so a datagram may hold several frames and junk.

### Messages read
| Id | Name | CRC_EXTRA | Length | Used |
|---|---|---|---|---|
| 0 | HEARTBEAT | 50 | 9 | type (offset 4), base_mode bit 7 = armed (offset 6) |
| 1 | SYS_STATUS | 124 | 31 | battery voltage mV (u16 at 14), remaining % (i8 at 30, −1 unknown) |
| 24 | GPS_RAW_INT | 24 | 30 | fix type (28), satellites (29) |
| 30 | ATTITUDE | 39 | 28 | roll, pitch, yaw in radians (f32 at 4, 8, 12) |
| 33 | GLOBAL_POSITION_INT | 104 | 28 | lat, lon (i32 1e-7 deg at 4, 8), alt and relative alt mm (12, 16), vx, vy, vz cm/s (i16 at 20, 22, 24, z down), heading cdeg (u16 at 26, 65535 unknown) |

Position 0, 0 means none yet. Each system id is one craft ("MAVLink system N").

### RTP H.264
RTP version 2; the payload starts after 12 bytes, 4 per CSRC, and a header extension (4 bytes plus
its length in words) when X is set, and ends before the padding when P is set. NAL type (low 5 bits
of the first byte): 1–23 a single unit; 24 STAP-A, units each preceded by a 16-bit size; 28 FU-A,
an indicator then a header with start (0x80) and end (0x40) bits, the unit's header rebuilt from the
indicator's top 3 bits and the header's type. Each unit is written after a 00 00 00 01 start code.
A fragment whose start was lost is dropped.

## Test vectors
Built in the tests: frames are encoded by a test helper with the CRC_EXTRA above and must decode to
the same values; flipping a checksum byte, or changing the id under the same bytes, must not decode.
