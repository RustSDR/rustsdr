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

# Cubesats: daniestevez/satellite-recordings (Unlicense), FM-demodulated WAVs; name and frames found.
sats="swiatowid-ax25:2 us01:1 koyo:3 quetzal1:1 facsat_1:8 suomi_100:2 ty_4:3 innosat_2:7 luojia-1:8"
for s in $sats; do
    get "https://raw.githubusercontent.com/daniestevez/satellite-recordings/952ddfe53f62a150c53559249c83370630254cab/${s%:*}.wav" "cubesat/${s%:*}.wav"
done

# airframesio/xng off-air fixtures. HFDL: a sigidwiki recording slice (CC BY-SA), IQ at 24 kHz.
# Inmarsat aero: JAERO's 600 bit/s sample (MIT), USB audio at 48 kHz.
xng=https://raw.githubusercontent.com/airframesio/xng/5cb6b17d417480f6e5eae3ff52e8771c6859632d
wav "$xng/crates/xng-mode-hfdl/tests/data/hfdl_21931khz_8s.i16" hfdl/hfdl_21931khz.wav 24000 2
wav "$xng/crates/xng-mode-aero/tests/data/600bps_offair_12s.i16" aero/aero_600.wav 48000 1

cd ..
RUSTSDR_MODES1_BIN="$here/adsb/modes1.bin" cargo test --release -q -p sdr-ch-adsb real_modes1_recording -- --ignored
FT8_WAV_DIR="$here/ft8" cargo test --release -q -p ft8 wav -- --ignored
for s in $sats; do
    RUSTSDR_CUBESAT_WAV="$here/cubesat/${s%:*}.wav" RUSTSDR_CUBESAT_MIN="${s#*:}" cargo test --release -q -p sdr-ch-cubesat real_recording -- --ignored
done
# dumphfdl reads the same squitter: ground station 4, frame 2397, system table 52.
RUSTSDR_HFDL_WAV="$here/hfdl/hfdl_21931khz.wav" RUSTSDR_HFDL_EXPECT='"frame_index":2397,"freq_hz"' cargo test --release -q -p sdr-ch-acars real_hfdl_recording -- --ignored
RUSTSDR_AERO_WAV="$here/aero/aero_600.wav" RUSTSDR_AERO_EXPECT=B-16333 cargo test --release -q -p sdr-ch-acars real_aero_recording -- --ignored
