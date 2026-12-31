# rustsdr-node wire protocol, version 1

Our own design (no outside source). Code: `plugins/devices/node/src/proto.rs` (shared by the client
plugin `sdr-dev-node` and the server binary `rustsdr-node`).

## Implementation status
- **Implemented in:** `plugins/devices/node/src/proto.rs` (frames, pairing, IQ formats, rates), `plugins/devices/node/src/lib.rs` (client plugin), `crates/sdr-node/src/main.rs` (`rustsdr-node`).
- **Done:** everything below: transport and mDNS, all seven frame kinds, the decoder feed with `--presence`, pairing, halved rates with node-side FIR decimation, cs8/cs16, generation and `seq`, STATUS.
- **Not implemented:** browser clients over WebSocket (the plugin lists no nodes in a browser). The desktop app connects over WebSocket for a `ws://host[:port]` address (device id `node://ws://host:port/<device>`, port 7374 if left out), and takes the samples over UDP for a `udp://host[:port]` address (device id `node://udp://host:port/<device>`, the TCP port, 7373 if left out).
- **Tests:** `proto.rs`: `hmac_matches_rfc4231_case_2`, `codes_are_typable_and_forgiving`, `frames_and_iq_round_trip`, `udp_gaps_become_zeros` (datagrams lost, repeated and late), `rates_add_halvings_without_duplicates`. `lib.rs`: `ids_and_addresses`, `pairing_errors_round_trip`. `ws.rs`: `upgrade_and_stream_both_ways`, `refuses_a_plain_request`. `main.rs`: `handshake_has_a_deadline`, `private_addresses`, `client_streams_from_node` (pairing, tuning, decimation, samples and a second client listening along, over loopback), `app_follows_decoders_on_the_node`, `websocket_clients_reach_the_node`, `app_opens_a_node_over_its_websocket_port`, `app_takes_samples_over_udp`, `setup_file_becomes_options`, `watchdog_needs_a_live_node`.
- **Limits the node adds:** the AUTH frame may be at most 4096 bytes and must arrive within 10 s of connecting. Writes time out after 10 s, so a client that stops reading is dropped and frees the radio. Up to 32 frames wait for the network; IQ frames beyond that are dropped and counted. "Public address" means anything but private IPv4, loopback, link-local, 100.64.0.0/10 (Tailscale), IPv6 ULA and link-local.
- **Deviations from this spec:** none known.
- **`shortcut:` limits in the code:** `lib.rs`: browsers cannot open TCP sockets; a browser client would use the WebSocket port. `ws.rs`: pings are not answered, and the client masking key is not from a CSPRNG.

## Transport
- TCP, default port **7373**, one connection per radio. A Pi with two radios serves two connections.
- Discovery: the node announces mDNS service `_rustsdr._tcp.local.`. Its TXT record has `id`, the node id, and `v=1`.
  Networks without mDNS, such as Tailscale or routed subnets, use a typed address.
- Every message is a frame:

  ```
  [kind u8][len u32 little-endian][payload: len bytes]
  ```

  Payloads are at most 16 MiB.

| kind | direction | payload |
|---|---|---|
| 1 HELLO | node → client, first frame | JSON `{version, node_id, name, devices:[{info:{driver,id,label}, busy}], nonce, feeds}`; `feeds` lists the decoders running on the node, e.g. `"adsb @ 1090.000 MHz"` (may be absent: empty) |
| 2 AUTH | client → node | JSON `{mac, device, udp_port?}`; `device` is the device id, empty for the first free radio, or `@decoded` to follow the node's decoders; `udp_port`: see [UDP](#udp) |
| 3 CMD | client → node | JSON tagged by `op`: `set_frequency {hz}`, `set_rate {hz}`, `set_settings {settings}` |
| 4 REPLY | node → client, one per AUTH and CMD | JSON `{ok, error?, state?}` |
| 5 IQ | node → client | `generation u32 LE, seq u64 LE, format u8, samples` |
| 6 STATUS | node → client, every 2 s (every 15 s of silence on a feed) | JSON `{temp_c?, under_voltage, under_voltage_seen, dropped, mbps}` |
| 7 EVENT | node → client, feed only | JSON `{time, kind, data}`: one decoded message; `time` is Unix seconds, `kind` and `data` are the decoder's event |

A client that only wants the device list reads HELLO and hangs up.

**Listening along.** AUTH for a radio that another client streams does not fail with `busy`: the node
replies `{ok:true, state}` with that radio's state and sends the same IQ and STATUS frames as to the
client that tunes it, plus an unsolicited REPLY `{ok:true, state}` after each of that client's
commands, so the listener follows retunes (`generation` included). The listener's own CMDs get
`{ok:false, error:"listening along: <who> tunes this radio"}`. When the tuning client leaves, the
listeners are disconnected. A radio held by rtl_tcp or by the node's own decoders still answers `busy`.

**Feed.** After `AUTH {device:"@decoded"}` the node replies `{ok:true}` (or `{ok:false, error:"no decoders run on this node"}`),
sends the latest messages (up to 200), then each new one as EVENT, with a STATUS after 15 s of silence.
The client sends nothing more. Status, meter and picture events are not forwarded, and aircraft at most
once per aircraft every 10 s. With `--presence` the node adds a `presence` event once a minute whose `data`
holds only counts (`minute_<kind>`, `hour_<kind>`, `new_this_hour`, `seen_earlier_today`), never IDs.

## WebSocket
`rustsdr-node --ws PORT` also accepts the protocol over a WebSocket (RFC 6455) on that port, for
reverse proxies and clients that can only use HTTP.
- Upgrade: `GET <any path>` with `Upgrade: websocket` and `Sec-WebSocket-Key`; anything else gets `400`.
- After the upgrade, binary (or text) messages carry exactly the byte stream of the TCP transport,
  frames above included, in both directions. Message boundaries mean nothing: a node frame may span
  messages and a message may hold several frames. Clients mask their messages, as RFC 6455 requires.
- Ping and pong are ignored; a close message ends the connection.
- The node joins each WebSocket connection to its own TCP port, so pairing, limits and listening
  along are the same, and each connection counts twice towards the 32-connection limit.

## UDP
A client that sends `udp_port` in AUTH gets its IQ as UDP datagrams instead of IQ frames on the
connection; REPLY and STATUS stay on TCP, and so does every listener that listens along.
- The node sends from a UDP socket of its own to the TCP peer's address at `udp_port`; the client
  keeps only datagrams from the node's address.
- Each datagram is one IQ payload (the IQ frame's payload without the frame header: `generation,
  seq, format, samples`), at most 1400 bytes, so it fits one Ethernet frame unfragmented.
- `seq` is the number of the datagram's first sample in the connection's stream (counting every
  sample sent, across generations), not a frame count.
- The client resynchronises on a new generation. A datagram that skips ahead is preceded by zeros
  for the samples lost, so timing holds, and they are counted; a late or repeated one is dropped.
  Gaps over 2^22 samples restart the count without filling.
- The node never blocks on the socket: a datagram the kernel will not take is counted in STATUS
  `dropped`.

## Pairing
- On first start the node makes a 100-bit random code and stores it at `~/.config/rustsdr-node/key` (mode 0600).
  - The code is 20 Crockford base-32 characters in groups of four.
  - Show it with `rustsdr-node --show-code`.
- The code is compared after normalising: upper case, dashes and spaces removed, O→0, I/L→1.
- The client sends `mac = hex(HMAC-SHA256(key = normalised code, msg = nonce))`.
  - The node compares in constant time.
  - On a mismatch it replies `{ok:false, error:"wrong pairing code"}` and closes.
  - The code itself never travels over the network.
- Samples and commands are **not encrypted**. Outside the home network, use Tailscale or WireGuard. The node logs a warning when a client connects from a public address.

## State and rates
`state` is `{info, freq, rate, rates, rates_mbps, settings, generation}`.
- `settings` is the radio's own settings JSON: gain, ppm, bias-T and so on. `set_settings` passes straight through to it.
- `rates` holds the radio's own rates plus its highest rate halved again and again, down to 40 kS/s.
  - The node decimates for these halved rates with a FIR filter, so a slow link carries only what is needed.
  - `--max-rate` caps the list.
- `generation` goes up on every command.
  - IQ frames carry the generation that was current when they were made.
  - The client drops frames from an older generation, which come from before a retune.

## IQ frames
- Format 1 is **cs8**: signed 8-bit I, Q, each scaled by 127.
- Format 2 is **cs16**: signed 16-bit little-endian I, Q, each scaled by 32767.
- The node sends cs8 unless it decimates by more than 2. Then it sends cs16, so the gain from the narrower filter is not lost to 8-bit rounding.
- Bandwidth = rate × (2 or 4 bytes) × 8. For example, 2.4 MS/s in cs8 is 38.4 Mbit/s.
- Each frame holds about 20 ms of samples.
- `seq` goes up by one per frame the node produces.
  - If the network falls behind, the node drops frames rather than stall the radio, and counts them in STATUS `dropped`.
  - The client counts gaps in `seq` as lost.

## Status
- `temp_c` comes from `/sys/class/thermal/thermal_zone0/temp`.
- `under_voltage` and `under_voltage_seen` are bits 0 and 16 of the Raspberry Pi firmware's `get_throttled`.
- `mbps` is what was actually sent over the last interval.
