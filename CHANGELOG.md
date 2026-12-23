# Changelog

What changed for users, newest first. The git history has the detail.

## Unreleased

### New decoders
- HFDL (HF Data Link) on shortwave: squitters, logons and logoffs, position and frequency data.
- Inmarsat Classic Aero P-channel at 600 and 1200 bit/s, with ADS-C reports.
- Cubesat telemetry: AX.25 at 1200 Bd AFSK and 4800/9600 Bd G3RUH, GOMspace AX100 frames.
- PSK31, PSK63 and PSK125: every signal in the passband at once.
- VOR and ILS: the radial from a VOR, the DDM of a localizer or glideslope.
- COSPAS-SARSAT 406 MHz distress beacons (first generation).
- MPT 1327 trunking control channels; MDC1200 and FleetSync bursts.
- LoRa APRS on 433.775 MHz; MeshCore and Meshtastic channels with keys you enter.
- More radiosondes: Meisei iMS-100 and RS-11G, Meteolabor SRS-C50, Meteo-Radiy MRZ-N1.
- Weather sensors (LaCrosse, Bresser and more) on 433/868 MHz.

### Decoders improved
- DRM plays real broadcasts; DAB shows now/next from the programme guide and the transmitters heard.
- TETRA reads real cells: identity, call setup, SDS text and positions.
- Meteor-M N2-3 and N2-4 LRPT pictures.
- RS41 sondes decode through much more noise; DFM and M10/M20 give their readings.
- AIS reads all 27 message types; Mode S gives selected altitude, heading, speeds and weather.
- FLEX pagers at all speeds; DMR vendor layouts, call bit error rates and data.
- RDS and DVB-T show accented letters correctly; RDS shows alternative frequencies.
- JS8 decodes all four speeds at once and reaches about 1.5 dB deeper; it measures and corrects
  clock drift, keeps a call activity table, logs QSOs to ADIF, and talks to WSJT-X and N1MM
  listeners; the JS8Call API answers the station, selection, text and inbox requests too.
- JS8 decodes JS8 60 too, shows messages before the period ends, and reaches 0.5 to 1.5 dB deeper
  again; the call activity has JS8Call's icons, who-hears-whom and is kept across restarts; QSY to
  centre, an input meter, a TX attenuation fader, pills and word completion in the transmit box,
  and the missing-frame mark.

### App
- A left rail with the six areas (Listen, Decode, Identify, Survey, Map, Tools); resizable rail
  and spectrum strip.
- Flowgraph: build a receiver from blocks on a canvas.
- Survey: room sweep, places, band monitor and this computer in one tab; Bluetooth and Wi-Fi radar.
- Signal Analysis: measurements, likely matches and the Danish frequency register's licences.
- Calibrate on FM stations, a phone mast or GPS.
- One tool uses the radio at a time, and the radio comes back as it was when it stops.
- Automatic gain, lost-sample reports and each radio's tuning range respected.
- HackRF firmware sweeps; RTL-SDR sticks with E4000 and FC0012 tuners.
- Sound cards that cannot run at the stream's rate play resampled.
- Screen readers find the spectrum and the signal meter by name.
- Web receiver: HTTPS (`--tls`, or your own certificate), an aircraft map, a documented API
  (`/api/docs`) and a spectrum-only WebSocket; `rustsdr remote` speaks https://.
- Assistants can list, save, load and delete named configurations, and follow trunked calls.
- The browser build asks the AI about a signal too, with your key, sent from the browser.
- Receivers' IQ over a WebSocket from `rustsdr serve` (`/api/iq`); a receiver can be recorded
  while its IQ goes out.
- SoapySDR radios: antenna input and baseband filter, where the module reports them.
- Raspberry Pi node: a setup file on the boot partition, logs in RAM, watchdogs, listening along
  on a radio someone else tunes, and a WebSocket port.

### Speed
- Much less work per sample in the resampler, filters, GNSS, DAB, DVB-T, TETRA, LoRa, the digital
  voice sync and vocoder, CTCSS and selcall; one shared Viterbi decoder.
- Receivers on one frequency share their mixing; long lists draw only the rows in view.

### Project
- CONTRIBUTING.md, SECURITY.md, issue and pull request templates.
- THIRD_PARTY.md lists every part taken from another project; an open-source survey compares each
  decoder with the open-source ones for the same signals.

## 0.1.0

The first release: the desktop app (macOS, Windows, Linux), the browser build, the `rustsdr`
command line and the web receiver, with RTL-SDR, HackRF, MSi2500, SoapySDR and rtl_tcp radios,
recordings, a demo radio, and Raspberry Pi nodes.
