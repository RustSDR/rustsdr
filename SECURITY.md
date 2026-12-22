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
- **The network servers,** when you start them: the web receiver, remote control, rigctl, rtl_tcp
  and the assistant (MCP) server. The MCP server listens on 127.0.0.1 and needs its token on every
  request; a way round either is a vulnerability.

## Known limits

- `secrets.json` (keys you entered) is encrypted with a password built into the program. That
  stops casual reading, not someone with your files; storing it in the OS keychain is planned.
- Remote control and the web receiver do not use TLS yet. Run them on a trusted network, or
  behind a TLS proxy or a VPN.
