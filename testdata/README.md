# Golden tests on real recordings

`testdata/golden.sh` downloads real recordings that other open-source projects publish under an
open licence, at a pinned commit, and runs our decoders on them. Each test checks what the decoder
must still find, so a change that decodes less fails. The recordings stay in this folder and are
never committed (`.gitignore`); the first run downloads about 27 MB.

| Decoder | Recording | Source and licence | Check |
|---|---|---|---|
| ADS-B | `adsb/modes1.bin`, 8-bit IQ at 2 MS/s | antirez/dump1090 `testfiles/` (BSD-3-Clause) | at least 319 messages; one aircraft, 4D2023 AMC421, at its position |
| FT8 | `ft8/*.wav`, 62 periods at 12 kHz with WSJT-X's decodes in `*.txt` | kgoba/ft8_lib `test/wav/` (MIT) | at least 85% of WSJT-X's decodes (90% when added) |
| HFDL | `hfdl/hfdl_21931khz.wav`, 8 s of IQ at 24 kHz | airframesio/xng `crates/xng-mode-hfdl/tests/data/` (Apache-2.0), cut from a sigidwiki recording (CC BY-SA) | the squitter dumphfdl reads: ground station 4, frame 2397 |
| Inmarsat aero | `aero/aero_600.wav`, 12 s of 600 bit/s P-channel audio | airframesio/xng `crates/xng-mode-aero/tests/data/`, from JAERO's sample (MIT) | the ACARS message from B-16333 |
| Cubesats | `cubesat/*.wav`, nine FM-demodulated satellite passes (AX.25 AFSK, G3RUH 4800/9600, AX100) | daniestevez/satellite-recordings (Unlicense) | at least the frames each gave when added (1 to 8 per file) |

Openly licensed recordings for more decoders, still to wire up:

| Decoder | Recording | Source and licence |
|---|---|---|
| Cubesats, packet | about 90 more satellite WAVs | daniestevez/satellite-recordings (Unlicense) |
| Inmarsat aero C-band bursts, STD-C, VDL2 | `1200bps_burst*.i16`, `stdc_egc_14s.i16`, `vdl2_offair_6s.i16` | airframesio/xng `crates/xng-mode-*/tests/data/` (JAERO MIT; sigidwiki CC BY-SA) |
| DSC | VHF calls as WAV | airframesio/xng `crates/xng-mode-dsc/tests/testdata/vhf/` (Apache-2.0) |
| COSPAS-SARSAT | `sarsat_37500.cs16`, second-generation `sgb_*.cs8` | airframesio/xng `bench/data/` (Apache-2.0) |
| ISM (OOK/FSK) | `*.complex` captures | jopohl/urh `tests/data/` (GPL-3.0) |
| NOAA APT | `test_11025hz.wav` (18 MB) | martinber/noaa-apt `test/` (GPL-3.0) |
| GPS L1 | none open yet: PySDR's recording is non-commercial (CC BY-NC-SA) | — |
| DAB | `andimik_hardbits_*.bin`, raw baseband zips (large) | williamyang98/DAB-Radio release `raw-iq-data` (MIT repository) |

No openly licensed AIS or RDS recording was found; radiolab81/AIS_Decoder's recordings have no
licence and PySDR's are non-commercial, so those stay local-only tests.
