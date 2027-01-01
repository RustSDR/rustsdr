# Spec: drone Remote ID (ASTM F3411, ASD-STAN EN 4709-002) and its Bluetooth / Wi-Fi framings

- **Spec author:** a spec author, from public descriptions only: summaries of ASTM F3411-19/-22a and ASD-STAN prEN 4709-002 (the standards themselves are paywalled), the OpenDroneID project's README and the MAVLink Open Drone ID service page (documentation only, no source code), IETF RFC 9575 (DRIP Auth Formats), the Bluetooth SIG Assigned Numbers, the IEEE OUI/CID public registries and radiotap.org. No receiver or decoder source code (opendroneid-core-c, receiver-android, Wireshark, Kismet or any other) was read. The same agent implemented it (`crates/sdr-remoteid`, `plugins/channels/packets/src/ble.rs`, `adapters/bluetooth`, `adapters/wifi`).
- **Sources:** rows in `KNOWLEDGE.md` § Provenance (Remote ID).

## Implementation status
- **Implemented in:** `crates/sdr-remoteid/src/lib.rs` (messages, packs, framings, event, ~1 km rounding);
  `plugins/channels/packets/src/ble.rs` (SDR Bluetooth 4 legacy adverts); `adapters/bluetooth` and
  `adapters/wifi` (OS Bluetooth, Wi-Fi beacon and NAN, radiotap, Wi-Fi sensor extras); app view
  `crates/sdr-app/src/ui/drones.rs`. The operator position is rounded to ~1 km and its height dropped on MCP
  and CLI output (`coarse_operator`, called in `crates/sdr-mcp/src/live.rs` and `crates/sdr-server/src/source.rs`).
- **Done:** all message types 0-5 and the Message Pack for versions 0-2 (higher refused); the four framings
  (Bluetooth 5 extended only through the OS); the event; the Wi-Fi sensor extras.
- **Not implemented:** Bluetooth 5 extended/coded adverts on the SDR path (Open question 2); authentication
  data is carried, not verified.
- **Test broadcasts and emergencies:** neither standard carries a test or simulation bit. `is_test` marks a
  drone whose Self-ID description, UAS ID or operator ID has a word starting with "test" or "simul";
  `is_emergency` marks operational status 3 or a Self-ID of description type 1 (emergency). The drone list
  puts emergencies first in red and test broadcasts last under their own heading; the map draws an
  emergency and its path in red.
- **Tests:** `crates/sdr-remoteid`: `location_bytes_by_hand`, `unknown_values_stay_unknown`, `test_and_emergency_flags`,
  `every_type_round_trips_in_a_pack`, `framings`, `operator_position_leaves_rounded`; `ble.rs`:
  `remote_id_advert`; `adapters/wifi`: `remote_id_beacon_and_hints_without_addresses`, `remote_id_in_nan`,
  `fpv_link_and_occupancy`; `adapters/bluetooth`: `service_data_becomes_remote_id`.
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:** `crates/sdr-remoteid/src/lib.rs`: the beacon vendor type 0x0D is marked
  unverified. `adapters/wifi/src/lib.rs`: Service Descriptor Attribute field order from
  general knowledge. `adapters/bluetooth/src/lib.rs`: no passive-scan switch, so the OS may send scan requests.

## Identifiers
| What | Value | Status |
|---|---|---|
| BLE Service Data (AD type 0x16) UUID | 0xFFFA "ASTM Remote ID" | Verified: Bluetooth SIG Assigned Numbers, SDO UUIDs |
| Application code after the UUID | 0x0D | Verified: "Application Code 0x0D = Open Drone ID" in the Open Drone ID draft specifications v0.64.3 (2018, public: github.com/opendroneid/specs, Bluetooth and Wi-Fi PDFs), Bluetooth table (that draft still used a manufacturer-specific AD; the final F3411 moved it to service data 0xFFFA) |
| Wi-Fi beacon vendor-specific element (ID 221) | CID FA-0B-BC | Verified as an IEEE CID registered to CEN (Brussels), which publishes EN 4709-002; its use in beacons is from general knowledge |
| Vendor type after the CID | 0x0D | **Unverified** (the 2018 draft predates beacon framing; RFC 9575/9434/9153 defer to F3411) |
| NAN service name | `org.opendroneid.remoteid`; service ID = first 6 bytes of SHA-256 of the name = 88 69 19 9D 92 09 | Verified: name, hash rule and hash 88-69-19-9D-92-09 in the Open Drone ID draft specifications v0.64.3 (2018, public: github.com/opendroneid/specs, Bluetooth and Wi-Fi PDFs), Wi-Fi table |
| NAN frame | Public action frame (category 4), action 9 (vendor specific), OUI 50-6F-9A (Wi-Fi Alliance, verified in the IEEE registry), type 0x13; Service Descriptor Attribute ID 0x03 | Verified: all five values in the Open Drone ID draft specifications v0.64.3 (2018, public: github.com/opendroneid/specs, Bluetooth and Wi-Fi PDFs), Wi-Fi table |

## Framings
- **Bluetooth 4 legacy advert:** one AD structure: length 30, type 0x16, UUID FA FF (little-endian), app code, message counter (1 byte), one 25-byte message. 31 bytes, the whole legacy payload. ADV_NONCONN_IND on channels 37–39.
- **Bluetooth 5 extended advert (Coded or 1M PHY):** the same service data with a Message Pack instead of one message. Not received by our SDR path yet (needs the secondary channel); the computer's Bluetooth receives them where the OS reports extended adverts.
- **Wi-Fi beacon:** vendor element body: CID FA 0B BC, type, message counter, Message Pack.
- **Wi-Fi NAN:** service info of the Service Descriptor Attribute: message counter, Message Pack. Attribute fields: service ID (6), instance ID, requestor instance ID, service control; then, per control bits, binding bitmap (bit 6, 2 bytes), matching filter (bit 2, length + bytes), service response filter (bit 3, length + bytes), service info (bit 4, length + bytes).

## Messages
Each is 25 bytes, little-endian. Byte 0: message type (high nibble), protocol version (low nibble): 0 = F3411-19, 1 = EN 4709-002 P1, 2 = F3411-22a; higher versions are refused.

| Type | Message | Bytes 1–24 |
|---|---|---|
| 0 | Basic ID | 1: ID type (hi: 0 none, 1 serial number CTA-2063-A, 2 CAA registration, 3 UTM UUID, 4 specific session ID), UA type (lo: 0 none, 1 aeroplane, 2 helicopter/multirotor, 3 gyroplane, 4 hybrid lift, 5 ornithopter, 6 glider, 7 kite, 8 free balloon, 9 captive balloon, 10 airship, 11 parachute, 12 rocket, 13 tethered, 14 ground obstacle, 15 other); 2–21: UAS ID, ASCII, NUL padded |
| 1 | Location/Vector | 1: status (bits 7–4: 0 undeclared, 1 ground, 2 airborne, 3 emergency, 4 Remote ID failure), bit 2 height type (0 above take-off, 1 above ground), bit 1 direction ≥ 180°, bit 0 speed multiplier; 2: direction (add 180 if bit 1; 361 = unknown); 3: speed (×0.25 m/s, or ×0.75 + 63.75 m/s with the multiplier; 255 with it = unknown); 4: vertical speed int8 × 0.5 m/s (63 m/s = unknown); 5–8 latitude, 9–12 longitude int32 × 1e-7° (0 = unknown); 13–14 pressure altitude, 15–16 geodetic altitude, 17–18 height: uint16 × 0.5 − 1000 m (0 = unknown); 19: vertical accuracy (hi) / horizontal accuracy (lo); 20: baro accuracy (hi) / speed accuracy (lo); 21–22: timestamp, tenths of a second after the full hour (> 36000 = unknown); 23 lo: timestamp accuracy in 0.1 s |
| 2 | Authentication (paged) | 1: auth type (hi: 0 none, 1 UAS ID signature, 2 operator ID signature, 3 message set signature, 4 network Remote ID, 5 specific method, 0xA–0xF private), page (lo, 0–15); page 0: 2 last page index, 3 total length, 4–7 timestamp (s since 2019-01-01 UTC), 8–24 data (17); pages 1–15: 2–24 data (23) |
| 3 | Self-ID | 1: description type (0 text, 1 emergency, 2 extended status, 201–255 private); 2–24: text (23 ASCII) |
| 4 | System | 1: bits 4–2 classification (0 undeclared, 1 EU), bits 1–0 operator location (0 take-off, 1 live GNSS, 2 fixed); 2–5 / 6–9 operator latitude / longitude; 10–11 area count; 12 area radius × 10 m; 13–14 area ceiling, 15–16 floor (altitude coding); 17: EU category (hi: 0 undeclared, 1 open, 2 specific, 3 certified) / class (lo: n = class C(n−1)); 18–19 operator geodetic altitude; 20–23 timestamp (s since 2019-01-01) |
| 5 | Operator ID | 1: ID type (0 operator ID); 2–21: ID, ASCII |
| 0xF | Message Pack | 1: message size (25); 2: count (≤ 9); then the messages |

Accuracy codes. Horizontal: 1 < 18.52 km, 2 < 7.408 km, 3 < 3.704 km, 4 < 1852 m, 5 < 926 m, 6 < 555.6 m, 7 < 185.2 m, 8 < 92.6 m, 9 < 30 m, 10 < 10 m, 11 < 3 m, 12 < 1 m. Vertical (also baro): 1 < 150 m, 2 < 45 m, 3 < 25 m, 4 < 10 m, 5 < 3 m, 6 < 1 m. Speed: 1 < 10 m/s, 2 < 3 m/s, 3 < 1 m/s, 4 < 0.3 m/s. 0 = unknown everywhere.

## Event
`remote_id`: flat fields in SI units (`id`, `id_type`, `ua_type`, `status`, `lat`, `lon`, `alt_geo_m`, `alt_baro_m`, `height_m`, `height_ref`, `speed_mps`, `vspeed_mps`, `track_deg`, `time_s`, accuracies, `self_id`, `operator_id`, `operator_lat`, `operator_lon`, `operator_alt_m`, `operator_location`, `category`, `class`, `auth`), `messages` (types in the frame), plus `source` (SDR, Bluetooth, Wi-Fi), `transport`, `device` (a per-session number, never an address) and, from the sensors, `rssi_dbm` and `channel`.

## Wi-Fi sensor extras (not Remote ID)
- Radiotap (radiotap.org): fields in bit order, each aligned to its natural size from the header start; we use Flags (bit 1, 0x10 = FCS at the end), Channel (bit 3: frequency, flags) and antenna signal in dBm (bit 5). Extra presence words follow while bit 31 is set.
- 802.11: frame control type/subtype; management body after 24 bytes; beacons and probe responses carry 12 fixed bytes before the elements.
- Hints: maker prefixes from the IEEE OUI registry (DJI: SZ DJI Technology and DJI Baiwang; Parrot SA; Skydio; no Autel Robotics entry was found) on addresses without the locally-administered bit, and network-name patterns (DJI, Mavic, Phantom, Tello, Anafi, Bebop, Parrot, Skydio, Autel, OpenIPC, OpenHD).
- FPV links: data frames to the broadcast address with neither To-DS nor From-DS (injected, as wfb-ng/OpenIPC do), ≥ 30 per second from one transmitter on one channel. Payloads are not read.

## Test vectors
Built by hand from the tables above (`crates/sdr-remoteid` tests: a Location message byte by byte; unknown values; every type in a pack for versions 0–2; the three framings). No real capture yet.

## Open questions
1. Confirm the Wi-Fi beacon vendor type 0x0D against the standard text or a real capture (app code and NAN name confirmed from the public draft).
   Still open: the code uses 0x0D (`crates/sdr-remoteid/src/lib.rs`), tested only by its own round trip (`framings`).
2. Bluetooth 5 extended/coded adverts on the SDR path (needs AUX_ADV_IND following and the Coded PHY).
   Still open: `ble.rs` decodes legacy adverts only; the OS Bluetooth adapter covers extended adverts where the OS reports them.
