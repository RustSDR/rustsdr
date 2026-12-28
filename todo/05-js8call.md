> [← TODO index](../TODO.md)

## 5. JS8Call

- [ ] Check against real JS8Call: WAV round trip both ways, also at low SNR with added noise (spec open question 2). Also check the WSJT-X UDP output, the N1MM broadcast and the new API messages against real listeners and clients.
- [ ] Decoder: early decodes in the browser build (they need a web worker).
- [ ] Composer: typeahead (the rig transmit path builds every frame before keying, so text typed later cannot join). The reply button's "three targets" were not found in JS8Call-improved's source (its Reply button has one target): find where they come from first. Repeating heartbeat and CQ and the Tune carrier are left out: they transmit without a click.
- [ ] Call activity: the relay-through icon (`⚟`, needs the relay path kept per station) and a "clear all activity" button.
- [ ] Intelligent HB ACK, `RETRIEVE MSG` push and waiting-message counts in MSGS?/HB/MSG replies: the JS8Call versions that have them were not read, so their rules are not known.
- [ ] TCI, DX Lab Commander and Ham Radio Deluxe back ends; sound card as receive input and a separate notification sound card; multiple instances and configurations; custom frequency descriptions; band hopping. Check the started rigctld, DTR/RTS PTT and split on a real rig.
- [ ] APRS-IS relaying of `@APRSIS CMD` messages and inbound APRS messages. Check JS8NET, APRS-IS and N3FJP against the real services.

