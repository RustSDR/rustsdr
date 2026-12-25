# Security

## Reporting a vulnerability

Report it privately through GitHub: the repository's **Security** tab › **Report a
vulnerability**. Please do not open a public issue for it. Say what an attacker can do, and how to
reproduce it (a recording or a file helps). Fixes go into the next release; the latest release is
the one supported.

## What counts

RustSDR reads input that anyone can send:

- **Radio signals.** Every decoder parses what it hears. A transmission that crashes RustSDR, makes
  it hang or use unbounded memory, or runs code is a vulnerability. A decoder that panics is
  stopped on its own and the rest keeps running; please report it anyway.
- **Files:** recordings, presets and downloaded lists (signal databases, registers).
- **The network servers,** when you start them: the web receiver (`rustsdr serve`), remote control
  (rigctl), rtl_tcp, the assistant (MCP) server and `rustsdr-node`. The MCP server listens on
  127.0.0.1 unless you allow the local network, needs its token on every request and refuses
  requests from web pages on other sites; the web receiver needs its token when it listens beyond
  127.0.0.1; a node needs its pairing code. A way round any of these is a vulnerability.
- **MQTT:** decoded devices and readings go to the broker you set up; a way to make RustSDR send them
  anywhere else, or to leak the broker's password, is a vulnerability.

## Known limits

- `secrets.json` (keys you entered) is encrypted with a password built into the program. That
  stops casual reading, not someone with your files; storing it in the OS keychain is planned.
- The web receiver uses HTTPS only with `--tls` (or your own certificate). Remote control, rtl_tcp,
  the MCP server and `rustsdr-node` do not use TLS, and rtl_tcp and remote control have no password.
  Run them on a trusted network, or behind a TLS proxy or a VPN.
