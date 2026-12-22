# Contributing to RustSDR

Bug reports, recordings, decoders and fixes are welcome. RustSDR is AGPL-3.0-only; by contributing
you agree that your contribution is distributed under that licence.

## Ground rules

- **Receive-only.** RustSDR listens; it does not transmit (see [PURPOSE.md](PURPOSE.md)). The only
  transmit path is the one described in [TRANSMISSION.md](TRANSMISSION.md).
- **Your own keys only.** Encrypted traffic is decrypted only with a key the user entered for
  their own device; everything else stays opaque.
- **No bundled third-party data.** Lists such as signal databases or licence registers are
  downloaded when the user asks, never committed.

## Code from other projects

- Only from projects whose licence is compatible with the AGPL-3.0 (MIT, BSD, Apache-2.0,
  GPL-2.0-or-later, GPL-3.0, LGPL, AGPL-3.0, public domain). Not GPL-2.0-only.
- Each copied or ported part gets a row in [THIRD_PARTY.md](THIRD_PARTY.md) (the rules are at
  its top) and keeps its copyright notice.
- Sources you only read (standards, manuals, other code) go in
  [KNOWLEDGE.md § Provenance](KNOWLEDGE.md#provenance).

## Decoders

- Build from a public specification. Where none exists, write one first from
  [docs/specs/TEMPLATE.md](docs/specs/TEMPLATE.md) and implement from that, using textbook
  methods.
- Add tests from synthetic signals, plus test vectors from the specification or from a
  compatible project. A short real recording helps; keep it local unless its licence allows
  committing it.
- Mark a known limit in the code as `shortcut: <the limit>, <when to upgrade>`.

## Before you open a pull request

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The [README](README.md#build-from-source) lists the system packages and the browser build. Keep a
change to one subject, and say in the pull request how it was tested.

## Security

See [SECURITY.md](SECURITY.md) for reporting a vulnerability.
