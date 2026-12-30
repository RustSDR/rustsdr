#!/bin/sh
# Golden tests: fetch openly licensed real recordings (pinned commits) into testdata/ on demand,
# then run the decoders on them. The recordings are never committed; see testdata/README.md.
set -eu
cd "$(dirname "$0")"
here=$(pwd)

le() { # number bytes: little-endian bytes
    out= i=0
    while [ $i -lt "$2" ]; do out="$out$(printf '\\%03o' $(($1 >> (8 * i) & 255)))"; i=$((i + 1)); done
    printf "$out"
}
wav() { # url file rate channels: a raw 16-bit recording, given a WAV header
    [ -s "$2" ] && return
    get "$1" "$2.raw"
    n=$(wc -c < "$2.raw" | tr -d ' ')
    { printf RIFF; le $((36 + n)) 4; printf 'WAVEfmt '; le 16 4; le 1 2; le "$4" 2; le "$3" 4
      le $(($3 * $4 * 2)) 4; le $(($4 * 2)) 2; le 16 2; printf data; le "$n" 4; cat "$2.raw"; } > "$2"
    rm "$2.raw"
}

get() { # url file
    [ -s "$2" ] && return
    mkdir -p "$(dirname "$2")"
    curl -sfL -o "$2.part" "$1" && mv "$2.part" "$2"
}

# ADS-B: antirez/dump1090 (BSD-3-Clause), 8-bit IQ at 2 MS/s.
get https://raw.githubusercontent.com/antirez/dump1090/f263dee8e600100097b500e7d42f7108bf933718/testfiles/modes1.bin adsb/modes1.bin

# FT8: kgoba/ft8_lib (MIT), 15 s recordings at 12 kHz with WSJT-X's decodes beside them.
ft8=9fec6ca39886edbf96f4f5e71edc76da5074e871
if [ ! -s ft8/.done ]; then
    curl -sfL "https://api.github.com/repos/kgoba/ft8_lib/git/trees/$ft8?recursive=1" |
        grep -o '"path": *"test/wav/[^"]*\.\(wav\|txt\)"' | sed 's/.*"test\/wav\/\(.*\)"/\1/' |
        while read -r f; do
            get "https://raw.githubusercontent.com/kgoba/ft8_lib/$ft8/test/wav/$f" "ft8/$(echo "$f" | tr / _)"
        done
    touch ft8/.done
fi

# WSPR: the WSJT-X project's published WSPR sample (GPL-3.0), a 2-minute slot of 12 kHz 16-bit audio.
get https://downloads.sourceforge.net/project/wsjt/samples/WSPR/150426_0918.wav wspr/150426_0918.wav

# Cubesats: daniestevez/satellite-recordings (Unlicense), FM-demodulated WAVs; name and frames found.
# U482C (gomx_1, au03), AX100 Reed-Solomon mode (ca03_9k6, tw_1c), CCSDS Reed-Solomon (astrocast_9k6);
# SMOG-P's AO-40 short and long frames and a signalling frame (smog_p, smog_p_long; smog_p_5k at
# 5000 Bd), ATL-1's RA frames (atl_1), Mobitex (beesat_9, technosat), all at 1250 or 4800 Bd FSK;
# ao73 is FUNcube-1's differential BPSK with AO-40 FEC in SSB audio, its carrier near 1100 Hz;
# qo100 is the QO-100 beacon's 400 Bd Manchester-coded DBPSK in SSB audio, its carrier near 1500 Hz;
# ao40_uncoded is AO-40's uncoded frames on the same kind of signal; by701 is BY70-1's 9600 Bd BPSK
# (CCSDS concatenated) in SSB audio, its carrier near 12 kHz. cape3 is CAPE-3's AX5043 FEC frames at
# 1200 Bd; swiatowid is Swiatowid's 9600 Bd image packets (each 58-byte Reed-Solomon piece a frame).
sats="swiatowid-ax25:2 us01:1 koyo:3 quetzal1:1 facsat_1:8 suomi_100:2 ty_4:3 innosat_2:7 luojia-1:8 gomx_1:1 au03:1 ca03_9k6:9 tw_1c:3 astrocast_9k6:3 smog_p:3 smog_p_5k:3 smog_p_long:3 atl_1:4 beesat_9:1 technosat:2 cape3:1 swiatowid:282"
for s in $sats ao73 qo100 ao40_uncoded by701; do
    get "https://raw.githubusercontent.com/daniestevez/satellite-recordings/952ddfe53f62a150c53559249c83370630254cab/${s%:*}.wav" "cubesat/${s%:*}.wav"
done

# airframesio/xng off-air fixtures. HFDL: a sigidwiki recording slice (CC BY-SA), IQ at 24 kHz.
# Inmarsat aero: JAERO's 600 bit/s sample and two 1200 bit/s C-band T-burst samples (MIT), USB audio at 48 kHz.
xng=https://raw.githubusercontent.com/airframesio/xng/5cb6b17d417480f6e5eae3ff52e8771c6859632d
wav "$xng/crates/xng-mode-hfdl/tests/data/hfdl_21931khz_8s.i16" hfdl/hfdl_21931khz.wav 24000 2
wav "$xng/crates/xng-mode-aero/tests/data/600bps_offair_12s.i16" aero/aero_600.wav 48000 1
wav "$xng/crates/xng-mode-aero/tests/data/1200bps_burst1.i16" aero/aero_burst1.wav 48000 1
wav "$xng/crates/xng-mode-aero/tests/data/1200bps_burst2.i16" aero/aero_burst2.wav 48000 1
# HFDL: the whole sigidwiki recording (skip.land, CC BY-SA), 127 s of float IQ at 20.25 kHz.
if [ ! -s hfdl/hfdl_21931khz_full.wav ]; then
    get "https://www.sigidwiki.com/images/c/ca/Skip.land_2024-11-05T21_18_09Z_21931.00_iq.wav.zip" hfdl/full.zip
    unzip -p hfdl/full.zip > hfdl/hfdl_21931khz_full.wav && rm hfdl/full.zip
fi
# STD-C: a sigidwiki TDM/EGC slice (CC BY-SA), IQ at 24 kHz. VDL2: a sigidwiki slice (CC BY-SA), IQ
# at 50 kHz. COSPAS-SARSAT: a first-generation EPIRB burst (sigidwiki), IQ at 37.5 kHz.
wav "$xng/crates/xng-mode-stdc/tests/data/stdc_egc_14s.i16" stdc/stdc_egc.wav 24000 2
wav "$xng/crates/xng-mode-vdl2/tests/data/vdl2_offair_6s.i16" vdl2/vdl2_offair.wav 50000 2
wav "$xng/bench/data/sarsat_37500.cs16" sarsat/epirb.wav 37500 2

# ISM: jopohl/urh test captures (GPL-3.0), raw IQ taken at 1 MS/s.
urh=https://raw.githubusercontent.com/jopohl/urh/1403d92987cc3d01d41aff64250955ce455dabd2/tests/data
get "$urh/steckdose_anlernen.complex" ism/steckdose_anlernen.complex
get "$urh/ook_overshoot.complex16s" ism/ook_overshoot.complex16s

# NOAA APT: martinber/noaa-apt (GPL-3.0), a pass as FM-demodulated audio at 11025 Hz.
get https://raw.githubusercontent.com/martinber/noaa-apt/48a9eb8321f722634aafd1f9dcf4d80e9bfe274d/test/test_11025hz.wav apt/test_11025hz.wav

# Meteor-M N2-4 LRPT: RodeanAzari/ccsds-meteor-lrpt-receiver (MIT), 2.4 s of RTL-SDR cu8 IQ at 1.024 MS/s.
get https://raw.githubusercontent.com/RodeanAzari/ccsds-meteor-lrpt-receiver/7893738/data/samples/2026-11-21T195100Z_meteor-m2-4_2.4s.cu8 lrpt/meteor-m2-4.cu8

# APRS: handiko/gr-APRS (GPL-3.0), FM-demodulated audio at 24 kHz.
aprs=https://raw.githubusercontent.com/handiko/gr-APRS/9516e9724a8a5d813b31b7a2364e3057ae68ff8f/WAV
get "$aprs/aprs.wav" aprs/aprs.wav
get "$aprs/aprs_random.wav" aprs/aprs_random.wav

cd ..
RUSTSDR_MODES1_BIN="$here/adsb/modes1.bin" cargo test --release -q -p sdr-ch-adsb real_modes1_recording -- --ignored
FT8_WAV_DIR="$here/ft8" cargo test --release -q -p ft8 wav -- --ignored
# WSPR: three strong signals every correct decoder must recover; each is an FEC-checked Type 1
# message whose grid matches the licensed station, so WSPR's own coding is the reference.
WSPR_WAV="$here/wspr/150426_0918.wav" WSPR_EXPECT=WD4LHT,ND6P,W3HH cargo test --release -q -p wspr golden -- --ignored
for s in $sats; do
    RUSTSDR_CUBESAT_WAV="$here/cubesat/${s%:*}.wav" RUSTSDR_CUBESAT_MIN="${s#*:}" cargo test --release -q -p sdr-ch-cubesat real_recording -- --ignored
done
RUSTSDR_CUBESAT_WAV="$here/cubesat/ao73.wav" RUSTSDR_CUBESAT_BPSK=1200:1100 cargo test --release -q -p sdr-ch-cubesat real_recording -- --ignored
RUSTSDR_CUBESAT_WAV="$here/cubesat/qo100.wav" RUSTSDR_CUBESAT_BPSK=400:1500 RUSTSDR_CUBESAT_MIN=2 cargo test --release -q -p sdr-ch-cubesat real_recording -- --ignored
RUSTSDR_CUBESAT_WAV="$here/cubesat/ao40_uncoded.wav" RUSTSDR_CUBESAT_BPSK=400:1500 RUSTSDR_CUBESAT_MIN=3 cargo test --release -q -p sdr-ch-cubesat real_recording -- --ignored
RUSTSDR_CUBESAT_WAV="$here/cubesat/by701.wav" RUSTSDR_CUBESAT_BPSK=9600:12000 RUSTSDR_CUBESAT_MIN=27 cargo test --release -q -p sdr-ch-cubesat real_recording -- --ignored
# SatDump decodes 20 frames in this cut.
RUSTSDR_LRPT_IQ="$here/lrpt/meteor-m2-4.cu8" RUSTSDR_LRPT_MIN=20 cargo test --release -q -p sdr-ch-wxsat real_lrpt_recording -- --ignored
# dumphfdl reads the same squitter: ground station 4, frame 2397, system table 52.
RUSTSDR_HFDL_WAV="$here/hfdl/hfdl_21931khz.wav" RUSTSDR_HFDL_EXPECT='"frame_index":2397,"freq_hz"' cargo test --release -q -p sdr-ch-acars real_hfdl_recording -- --ignored
# dumphfdl reads 36 PDUs from the whole file (37 resampled to 24 kHz); we give 38, among them THY8DE's
# performance report that dumphfdl misses.
RUSTSDR_HFDL_WAV="$here/hfdl/hfdl_21931khz_full.wav" RUSTSDR_HFDL_EXPECT=THY8DE RUSTSDR_HFDL_MIN=45 cargo test --release -q -p sdr-ch-acars real_hfdl_recording -- --ignored
RUSTSDR_AERO_WAV="$here/aero/aero_600.wav" RUSTSDR_AERO_EXPECT=B-16333,HL8217 cargo test --release -q -p sdr-ch-acars real_aero_recording -- --ignored
RUSTSDR_AERO_WAV="$here/aero/aero_burst1.wav" RUSTSDR_AERO_BPS=1200 RUSTSDR_AERO_EXPECT=/YQXE2YA.ADS.C-GGTS07224 cargo test --release -q -p sdr-ch-acars real_aero_recording -- --ignored
RUSTSDR_AERO_WAV="$here/aero/aero_burst2.wav" RUSTSDR_AERO_BPS=1200 RUSTSDR_AERO_EXPECT="#M1B/B6 YQXE2YA.ADS." cargo test --release -q -p sdr-ch-acars real_aero_recording -- --ignored
# xng reads the same frame number from this window (bulletin board, frame 5987).
RUSTSDR_STDC_WAV="$here/stdc/stdc_egc.wav" RUSTSDR_STDC_FRAME=5987 cargo test --release -q -p sdr-ch-stdc real_stdc_recording -- --ignored
# xng reads these two of HB-IJW's three messages (A9 ATIS, _d); B9 is a known gap (README.md).
RUSTSDR_VDL2_WAV="$here/vdl2/vdl2_offair.wav" RUSTSDR_VDL2_EXPECT='EHAM ARR ATIS C|"msg_no":"S13A","reg":"HB-IJW"' cargo test --release -q -p sdr-ch-acars real_vdl2_recording -- --ignored
# xng reads the same message, hex ID and country.
RUSTSDR_SARSAT_WAV="$here/sarsat/epirb.wav" RUSTSDR_SARSAT_EXPECT='A00B0CB61FC0FF02A3C6779F3C0010 4016196C3F81FE0 MID 512 national location PLB' cargo test --release -q -p sdr-ch-sarsat real_recording -- --ignored
# URH demodulates the same 408 bits after the preamble.
RUSTSDR_ISM_IQ="$here/ism/steckdose_anlernen.complex" RUSTSDR_ISM_EXPECT='"hex":"69F669F74985B5EBB618A11365EB4CE4C29D0FF47385D275B436D51B45671A8AFCD32064D1124F764FB8ACA3F770BCF4BB5B5A"' cargo test --release -q -p sdr-ch-ism real_ism_recording -- --ignored
RUSTSDR_ISM_IQ="$here/ism/ook_overshoot.complex16s" RUSTSDR_ISM_EXPECT='"id":"01FF1FF10100","protocol":"pt2262"' cargo test --release -q -p sdr-ch-ism real_ism_recording -- --ignored
RUSTSDR_APT_WAV="$here/apt/test_11025hz.wav" RUSTSDR_APT_MIN=1504 cargo test --release -q -p sdr-ch-wxsat real_apt_recording -- --ignored
RUSTSDR_APRS_WAV="$here/aprs/aprs.wav" RUSTSDR_APRS_MIN=82 cargo test --release -q -p sdr-ch-aprs real_aprs_recording -- --ignored
RUSTSDR_APRS_WAV="$here/aprs/aprs_random.wav" RUSTSDR_APRS_MIN=69 cargo test --release -q -p sdr-ch-aprs real_aprs_recording -- --ignored
# The decoders opened as flowgraphs on the same recordings: as many as the plain decoder on the same
# IQ (APRS, ADS-B, APT), the PT2262 code (ISM), and the receivers' audio read back by the APRS demodulator.
RUSTSDR_APRS_WAV="$here/aprs/aprs.wav" RUSTSDR_FLOW_MIN=82 cargo test --release -q -p sdr-ch-flow real_aprs_recording -- --ignored
RUSTSDR_APRS_WAV="$here/aprs/aprs_random.wav" RUSTSDR_FLOW_MIN=69 cargo test --release -q -p sdr-ch-flow real_aprs_recording -- --ignored
RUSTSDR_ISM_IQ="$here/ism/ook_overshoot.complex16s" RUSTSDR_ISM_EXPECT='"id":"01FF1FF10100","protocol":"pt2262"' cargo test --release -q -p sdr-ch-flow real_ism_recording -- --ignored
RUSTSDR_MODES1_BIN="$here/adsb/modes1.bin" RUSTSDR_FLOW_MIN=320 cargo test --release -q -p sdr-ch-flow real_adsb_recording -- --ignored
RUSTSDR_APT_WAV="$here/apt/test_11025hz.wav" RUSTSDR_FLOW_MIN=1520 cargo test --release -q -p sdr-ch-flow real_apt_recording -- --ignored
