> [← TODO index](../TODO.md)

## 5. JS8Call

- [ ] Check against real JS8Call: WAV round trip both ways, also at low SNR with added noise (spec open question 2). Also check the WSJT-X UDP output, the N1MM broadcast and the new API messages against real listeners and clients.
- [ ] Check on air: typeahead on a real rig, and JS8Call-improved stations answering the waiting counts, `RETRIEVE MSG` and the inbox Reply targets.
- [ ] TCI, DX Lab Commander and Ham Radio Deluxe back ends (the rig path is rigctld only: each needs its program to test PTT on and off). Check the started rigctld, DTR/RTS PTT, split and a rig's audio through `soundiq://` on a real rig.
- [ ] Check JS8NET, APRS-IS (grid reports, the `@APRSIS CMD` relay, the inbound read connection) and N3FJP against the real services. Check early decodes in a browser.
