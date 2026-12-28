> [← TODO index](../TODO.md)

## 8. Quality

- [ ] Accessibility: try the app with a screen reader (VoiceOver, NVDA); the custom views are labelled.
- [ ] Golden tests on real recordings (`testdata/golden.sh`): ADS-B, FT8, WSPR, cubesats, HFDL, aero, STD-C, VDL2, SARSAT, ISM, APT and APRS so far. Still open: DSC and DAB, the known gaps in testdata/README.md (VDL2 bursts that fade over the sync, second-generation SARSAT, URH's two-participant FSK capture); no open AIS or RDS recording found yet.
- [ ] ⏸ Secrets in the OS keychain: secrets.json is AES-encrypted with a built-in password, which only stops casual reading.

### Debt: `shortcut:` comments (223 in code)
Each names its limit and when to upgrade. `git grep -n "shortcut:" <path>`:
- [ ] `plugins/channels/dmr` (digital voice and trunking): 24, many `[U]` vendor layouts to check against real captures.
- [ ] `crates/sdr-app` (UI): 40.
- [ ] `plugins/channels/tetra`: 6 (ETSI clauses still to confirm).
- [ ] `crates/sdr-session`: 6.
- [ ] `plugins/channels/gnss`: 6.
- [ ] `plugins/channels/sonde` 4, `drm` 3, `ism` 21, `acars` 5.
- [ ] `crates/sdr-server` 4, `crates/sdr-dsp` 7, `crates/js8` 2, `crates/sdr-remoteid` 2, other crates 10.
- [ ] `plugins/channels/packets` 9, `dvbt` 3, `atv` 4, `cellscan` 3, `dab` 6, other channel plugins 27.
- [ ] Device plugins 19 (`rtlsdr` 3, `node` 3, `rtltcp` 2, `coherent` 2, `hackrf` 2, `airspy` 2, …); adapters 12 (`rig` 4, `packet` 1, `licences` 1, …).

