# Raspberry Pi radios (`rustsdr-node`)

Plug an RTL-SDR, HackRF, Airspy or Mini SDR into a Raspberry Pi, put the Pi where reception is good (an attic, a mast, a summer house) and listen from RustSDR on your computer. Several Pis can be open at once, one tab each, all playing and decoding at the same time.

```
 Pi in the attic  ─┐
 Pi at the cabin  ─┼──(home network or Tailscale)──▶ RustSDR: one tab per Pi
 Pi by the window ─┘
```

## 1. Install on the Pi
You need Raspberry Pi OS (64-bit recommended) on a Pi 3, 4, 5 or Zero 2 W.

**Option A, a release.** Each [release](https://github.com/RustSDR/rustsdr/releases) has a Linux
`aarch64` build for 64-bit Raspberry Pi OS, as a `.tar.gz` and a `.deb`. The `.tar.gz` holds
`rustsdr-node`, `rustsdr`, the app (`rustsdr-gui`) and the install files:
```sh
sudo apt install libasound2 libdbus-1-3 libpcap0.8
tar xzf RustSDR-v*-linux-aarch64.tar.gz && cd RustSDR-v*-linux-aarch64
./install.sh
```
The `.deb` (`sudo apt install ./RustSDR-v*-linux-aarch64.deb`) puts the app, `rustsdr` and
`rustsdr-node` in `/usr/bin` with the udev rule, but sets up no service: for that, run `install.sh`
from the `.tar.gz`.

**Option B, build on the Pi.** It takes about 15–30 minutes on a Pi 4.
```sh
curl https://sh.rustup.rs -sSf | sh        # Rust, if not installed
git clone https://github.com/RustSDR/rustsdr rustsdr && cd rustsdr
cargo build --release -p sdr-node
./scripts/pi/install.sh target/release/rustsdr-node
```

**Option C, cross-build on your computer**, then copy the binary to the Pi:
```sh
cargo install cargo-zigbuild && rustup target add aarch64-unknown-linux-gnu   # 64-bit Pi OS
cargo zigbuild --release -p sdr-node --target aarch64-unknown-linux-gnu
# 32-bit Pi OS: use armv7-unknown-linux-gnueabihf instead
scp target/aarch64-unknown-linux-gnu/release/rustsdr-node scripts/pi/* pi@roof-pi.local:
ssh pi@roof-pi.local ./install.sh ./rustsdr-node
```

`install.sh` does the following:
- copies the binary to `/usr/local/bin`;
- installs udev rules, so the radios work without root;
- starts the `rustsdr-node` service, which also starts at boot;
- prints the **pairing code**.

To see the pairing code again: `rustsdr-node --show-code`. To watch the log: `journalctl -u rustsdr-node -f`.

`install.sh` also keeps the system logs in RAM (32 MB at most), so they do not wear out the SD card;
they are gone after a reboot. Undo it with `sudo rm /etc/systemd/journald.conf.d/rustsdr-ram.conf`.
Two watchdogs keep the Pi running unattended:
- systemd restarts the node when it stops reporting that it is well for 30 s: its shared state
  locked up, or its own decoders (section 7) stuck for two minutes on a radio that hangs;
- the board's hardware watchdog restarts a Pi that hangs altogether.

**Setup file.** Options can also go in `rustsdr-node.txt` on the SD card's boot partition (the one a
computer's card reader shows), for example right after flashing the card, before the Pi's first start:
```
# rustsdr-node.txt
name = Roof Pi
max_rate = 1.2M
decode = adsb@1090M
presence = yes
```
- One option per line, named as the long options below without the dashes (`_` or `-`). `decode`
  may come more than once; `demo`, `no_mdns` and `presence` take `yes` or `no`.
- The node reads `/boot/firmware/rustsdr-node.txt`, else `/boot/rustsdr-node.txt`, at every start.
  Options on the command line win over the file's. A line it does not know stops the node, and the
  log says which line.

## 2. Connect from RustSDR
- **On the same network:**
  - The Pi shows up by itself under **Your radios**, e.g. "roof-pi · RTL-SDR".
  - Click it. The first time, RustSDR asks for the pairing code and remembers it.
- **Elsewhere:** type the Pi's address on the start page under **More ways to connect › Raspberry Pi**, e.g. `roof-pi.local`, `192.168.1.20` or a Tailscale name.
- **More Pis:** click **➕ Add source** for a new tab and pick the next Pi. Every tab keeps receiving and playing in the background.

**Listening along.** A radio another computer is using shows as "in use". Open it anyway to listen
along: you get the same band as they do, and follow when they retune, but only they can tune it.
Each of you decodes and listens to your own receivers within that band.

A dot on each Pi's tab shows how it is doing. Hover over the dot for details.
- **Green:** all well.
- **Amber:**
  - blocks lost (the network is too slow), or over UDP samples lost on the way;
  - the Pi is hot (80 °C or more);
  - the power supply is too weak.
- **Red:** disconnected. RustSDR keeps retrying and picks up where it was.

## 3. Bandwidth: pick the sample rate to fit the link
Raw samples are heavy. The Pi can thin them out before sending, and the rate menu shows what each choice costs.

| View width (sample rate) | Network | Good over |
|---|---|---|
| 2.4 MS/s | 38 Mbit/s | Ethernet |
| 1.2 MS/s | 19 Mbit/s | good 5 GHz Wi-Fi |
| 600 kS/s | 19 Mbit/s* | Wi-Fi |
| 300 kS/s | 10 Mbit/s* | Tailscale over 4G/5G, one station or decoder |
| 150 kS/s | 5 Mbit/s* | weak links |

\*Rates the Pi thins out by more than half are sent with 16-bit samples, so weak signals keep their detail.

Tips:
- Use Ethernet or 5 GHz Wi-Fi rather than 2.4 GHz Wi-Fi.
- `--max-rate 1.2M` stops a Pi 3, or a Pi on Wi-Fi, from being asked for more than it can deliver.
- ADS-B needs at least 2 MS/s, so it needs a good link.

## 4. Security
- Every connection must prove it knows the pairing code. The code never travels over the network.
- **Samples are not encrypted.** Outside your home network, use **Tailscale** or **WireGuard**, never port forwarding on your router.
  - With Tailscale, install it on the Pi and on your computer, then connect to the Pi's Tailscale name.
  - mDNS does not cross Tailscale, so you type the name once. RustSDR remembers it.
- The node warns in its log when someone connects from a public internet address.
- **WebSocket:** `--ws 7374` also serves the node protocol over a WebSocket on that port, for a
  reverse proxy that adds HTTPS in front of the node (Caddy, nginx), or a client that can only use
  HTTP. The same pairing code applies. To connect RustSDR through it, type `ws://roof-pi.local:7374`
  (the port given to `--ws`; 7374 if left out) under *More ways to connect*. The browser build cannot
  yet.
- **UDP:** type `udp://roof-pi.local` to have the samples sent as UDP datagrams to your computer
  while tuning and status stay on the TCP connection. A lost datagram does not hold up the rest:
  RustSDR fills it with silence of the same length, so timing holds, and the dot's tooltip counts
  the samples lost. The Pi must be able to reach your computer on UDP (no NAT in between: the same
  network, Tailscale or WireGuard). A second computer listening along gets TCP.
- The node takes at most 32 connections at once. A client must send its pairing proof within 10 s,
  in a frame of at most 4 KiB, or it is dropped. A client that stops reading is dropped too.

## 5. Power and hardware
- Use the official Raspberry Pi power supply. A weak supply makes USB radios drop out.
  - The tab dot turns amber when the Pi reports under-voltage.
  - Its tooltip also says if the supply dipped since boot.
- A HackRF or several dongles draw a lot of current. Use a powered USB hub.
- **Several identical RTL-SDRs on one Pi** often all report serial `00000001`. The node then tells them apart by USB port. Keep each dongle in the same port.
- The Pi's own temperature shows on the tab. Over 80 °C it slows down, so add a heatsink or fan.

## 6. Also for SDR++, gqrx and SDR#
`rustsdr-node --rtl-tcp 1234` also shares one radio as a plain rtl_tcp server. Pick which with `--rtl-tcp-device <id>`; `rustsdr-node --devices` lists the ids.
- rtl_tcp has **no password**, so only use it on a trusted network.
- Only a program on the Pi itself may switch the bias tee (antenna power) over rtl_tcp; the same
  command from another machine is ignored.
- That radio is then reserved for rtl_tcp.

## 7. Decoders that run on the Pi by themselves
A Pi can decode around the clock without RustSDR being open, and send only what it finds: a few
bytes instead of megabits.
```sh
rustsdr-node --decode adsb@1090M                       # aircraft
rustsdr-node --decode ais@162M                         # ships (both AIS channels)
rustsdr-node --decode ism@433.92M                      # weather stations, sensors
rustsdr-node --decode adsb@1090M --beast --sbs         # aircraft for a feeder or plotter (dump1090's ports 30005, 30003)
```
- Decoders: adsb, ais, aprs, digital (DMR, dPMR, NXDN, P25, YSF, D-Star, M17), ism, lora, pager, tones.
- They share one radio (`--decode-device ID`, default the first free one), so their frequencies must lie within 2 MHz of each other. That radio shows as "in use".
- `--beast` and `--sbs` (with adsb) serve the aircraft as dump1090 does: Beast frames on port 30005 and BaseStation text lines on port 30003, to a feeder or plotter on the Pi itself; `--beast 0.0.0.0:30005` lets other computers connect.
- Every message goes to the log as a JSON line: `journalctl -u rustsdr-node -o cat | grep kind`.
- A paired RustSDR picks them up by itself and shows them under **🌐 Pis** in the top bar, from every Pi at once.
- `--presence` (opt-in) adds a **presence counter**: once a minute a `presence` event with how many distinct
  devices the decoders heard, by kind (TPMS, weather sensor, other ISM, ships, aircraft), for the minute that
  just ended and the current hour, plus how many of this hour's were new today. Counts only: each ID is hashed
  in memory with a random salt that is replaced at every UTC midnight and never written or logged, the hashes
  are dropped when their minute/hour/day ends, and no ID or hash is ever sent. Example:
  `rustsdr-node --decode ism@433.92M --presence`.

To add options to the service, run `sudo systemctl edit --full rustsdr-node` and append them to `ExecStart`.

## Options
```
rustsdr-node [--name "Roof Pi"] [--port 7373] [--bind 0.0.0.0] [--ws 7374] [--max-rate 1.2M]
             [--rtl-tcp 1234 [--rtl-tcp-device ID]] [--no-mdns] [--demo]
             [--decode PLUGIN@FREQ ... [--decode-device ID] [--presence] [--beast [HOST:]PORT] [--sbs [HOST:]PORT]]
             [--devices] [--show-code] [--key-file PATH]
```
`--demo` adds the virtual demo radio, for trying the setup without hardware.
