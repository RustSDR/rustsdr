# LoRa · Meshtastic · MeshCore

Meshtastic and MeshCore are off-grid text networks built from small LoRa radios, and RustSDR shows their public messages and positions. It also decodes LoRa APRS, radio amateur positions sent over LoRa, and the headers of LoRaWAN sensor frames.

## What it is

LoRa is a radio technique made for small devices that send little data over long distances on very little power. Its signals are "chirps": tones that sweep across the channel. This makes them hard to disturb, and they can be received below the noise.

**Meshtastic** and **MeshCore** are community projects that use cheap LoRa boards as text messengers. Each radio (a "node") passes messages on for others, so messages hop across a town without the mobile network or the internet. Nodes can also share their position and sensor readings. Both projects started in the 2020s and are popular with hikers, sailors, preppers and radio hobbyists.

**LoRaWAN** links sensors and meters to gateways of public and private networks. Their payloads are encrypted end to end.

**LoRa APRS** carries ordinary APRS packets (see [aprs.md](aprs.md)) over LoRa instead of 1200 baud FM. Radio amateurs use small trackers and iGates built on the same cheap boards.

## Where and when to hear it

In Europe these networks use licence-free bands:

- **Meshtastic, 869.525 MHz, LongFast:** the default European channel (EU_868). Most activity is here.
- **Meshtastic, 433.875 MHz, LongFast:** the 433 MHz option (EU_433).
- **MeshCore, 869.618 MHz, Narrow:** the MeshCore default in Europe and the UK.
- **LoRaWAN, 867.1–868.5 MHz:** the eight EU868 channels, mostly SF7 to SF12 at 125 kHz. The band scan visits them at SF7.
- **LoRa APRS, 433.775 MHz:** the European LoRa APRS frequency (SF12, 125 kHz, CR 4/5). Trackers send every few minutes while moving.

Activity depends on whether people near you run nodes; there is most in and around cities. Nodes announce themselves every few hours, positions come every 15–30 minutes, and messages whenever someone writes. Nodes on high places can be heard many kilometres away.

## What you need

- **Any RTL-SDR or HackRF.** No special sample rate.
- **An antenna for 868 MHz** (or 433 MHz). A quarter-wave whip for 868 MHz is about 8.6 cm. An outdoor antenna helps a lot.
- **Correct frequency.** Correct the dongle's frequency error (ppm); LoRa tolerates some error, but not a lot.

## What you will see in RustSDR

Every LoRa frame is listed. On the Meshtastic, MeshCore and LoRaWAN sync words a frame's raw bytes are never shown, only its length, because the unencrypted header carries node numbers, keys and device addresses. Frames that are Meshtastic or MeshCore packets are decoded further: the sender, node names, positions, telemetry (battery, weather, power monitors and air quality), traceroutes and neighbour lists, waypoints, map reports, acknowledgements and routing errors, and text messages on the channels whose key you entered. Senders, and the nodes on a route or in a neighbour list, are shown as per-session labels (*Node #3*), never their node number or key, and positions are rounded to about 1 km. Nodes that send a position appear on the map. The card counts nodes and messages. LoRa APRS packets are decoded like the 2 m APRS decoder's: call sign, position, symbol, comment or message, telemetry with the names, units and scaling the station sends for it, and stations with a position appear on the map. The APRS-IS iGate (see [aprs.md](aprs.md)) passes them on too. LoRaWAN frames (the public sync word 0x34) show only their header: join request, join accept, or an uplink with whether it is confirmed, the ADR and ACK flags, the length of MAC options, the port and the payload length. The device address and the device and join server EUIs are shown as per-session labels (*device #2*, *join server #1*), never raw; the frame counter and the encrypted payload are not shown. Downlinks from gateways use inverted chirps, which the receiver does not pick up. Each symbol is demodulated with soft decisions (how sure every bit is goes into the error correction), which decodes weak frames about 1.5 dB further down than deciding each bit first.

## Channel keys

RustSDR decrypts only with keys you type in; it has none built in, not even the well-known public ones. Give them as decoder settings, for example with the `start_decoder` tool (see [mcp.md](../mcp.md)):

```json
{"meshtastic_keys": [["LongFast", "AQ=="]], "meshcore_keys": [["Public", "izOH6cXN6mrJ5e26oRXNcg=="]]}
```

Each entry is a channel name and its key in base64, as the Meshtastic and MeshCore apps show it. In 🔑 Decryption keys a key may also be typed in hex (16 or 32 bytes); it is saved as base64. That window also has one-click buttons for the public LongFast, MediumFast and MeshCore channels, and a short guide to key formats and frequencies. `AQ==` is Meshtastic's published default key; name the channel after the preset it runs on (LongFast, MediumFast, …). The MeshCore value above is the published key of its *Public* channel. A MeshCore hashtag channel (a name starting with `#`) needs no key: type its name with the `#` and leave the key empty, and the key is made from the name as the MeshCore apps do. Without a key, a channel message shows its channel hash and that none of your keys fits it. Direct messages between two nodes (MeshCore, and Meshtastic's public-key messages) are end-to-end encrypted: no channel key reads them, and the list says so.

## Scan

*🔍 Scan bands* on the card listens 30 s on each band in its list and the eight LoRaWAN channels of EU868, where only frame headers are read (bands close together at once) and lists those where something was decoded; click one to start the decoder there. The radio is busy until it is done.

## Nothing decodes?

- Use the right preset. Meshtastic LongFast, MeshCore Narrow and LoRa APRS are different settings; the band buttons choose for you.
- Correct the frequency error (ppm). MeshCore Narrow (62.5 kHz) is the most sensitive: a dongle without a TCXO is often 20–50 ppm out, a third of the channel at 869 MHz, and then packets are heard but their headers cannot be read. The card says so and offers Calibrate…; `rustsdr calibrate` measures it against phone masts.
- Wait. Nodes may be quiet for many minutes.
- Lower the gain if the 868 MHz band is crowded with strong nearby devices (smart meters, alarms).
- If frames are listed but messages are not, they are encrypted: add the channel's key (see Channel keys).
- Check that nodes near you use the default settings. For a group with custom settings, add a band to your own `decoder-bands.json` with its frequency, `bandwidth_hz` and `settings` such as `{"preset": null, "sf": 8, "bw_hz": 62500, "sync_word": 18}` (see docs/config.md).
- Frames without a header (implicit-header mode, used by some sensors and point-to-point links) need their length, coding rate and CRC flag in the settings, for example `{"implicit_header": {"len": 12, "cr": 1, "crc": true}}`; then every frame on that band is read that way.

## Legal and privacy

Receiving licence-free radio is generally allowed in the EU. LoRa APRS is amateur radio and unencrypted. Messages on the public default channels are open to all users of the network, but RustSDR reads them only once you enter their published key. Other channels are encrypted; RustSDR shows them as encrypted and does not try to read them. Positions belong to real people; do not use them to follow anyone. This is not legal advice.

## Links

- [Meshtastic documentation](https://meshtastic.org/docs/)
- [LoRa Alliance](https://lora-alliance.org/)
- [LoRa APRS iGate firmware (CA2RXU)](https://github.com/richonguzman/LoRa_APRS_iGate)
- [CEPT ERC Recommendation 70-03](https://docdb.cept.org/document/845): the European rules for short-range devices, including the 868 MHz band.
- [Wikipedia: LoRa](https://en.wikipedia.org/wiki/LoRa)
- [Wikipedia: Meshtastic](https://en.wikipedia.org/wiki/Meshtastic)
- [Wikipedia: MeshCore](https://en.wikipedia.org/wiki/MeshCore)
- [Signal Identification Wiki: LoRa](https://www.sigidwiki.com/wiki/LoRa)
