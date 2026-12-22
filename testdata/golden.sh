#!/bin/sh
# Golden tests: fetch openly licensed real recordings (pinned commits) into testdata/ on demand,
# then run the decoders on them. The recordings are never committed; see testdata/README.md.
set -eu
cd "$(dirname "$0")"
here=$(pwd)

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

cd ..
RUSTSDR_MODES1_BIN="$here/adsb/modes1.bin" cargo test --release -q -p sdr-ch-adsb real_modes1_recording -- --ignored
FT8_WAV_DIR="$here/ft8" cargo test --release -q -p ft8 wav -- --ignored
