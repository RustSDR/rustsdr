# Contributing to RustSDR

Bug reports, recordings, decoders and fixes are welcome. RustSDR is AGPL-3.0-only; by contributing
you agree that your contribution is distributed under that licence.

## Ground rules

- **Receive first.** RustSDR listens and measures (see [PURPOSE.md](PURPOSE.md)). It transmits only
  to learn, through the paths and the gate in [TRANSMISSION.md](TRANSMISSION.md); its *Never* list
  stays closed, and a new transmit feature goes through the same gate.
- **Your own keys only.** Encrypted traffic is decrypted only with a key the user entered for
  their own device; everything else stays opaque.
- **No bundled third-party data.** Lists such as signal databases or licence registers are
  downloaded when the user asks, never committed.

## Code from other projects

- Only from projects whose licence is compatible with the AGPL-3.0-only (MIT, BSD, Apache-2.0,
  GPL-2.0-or-later, GPL-3.0, LGPL-3.0, AGPL-3.0, public domain). Not GPL-2.0-only, and LGPL-2.1-only
  code is not copied.
- Each copied or ported part gets a row in [THIRD_PARTY.md](THIRD_PARTY.md) (the rules are at
  its top) and a notice in the file that names the source and its licence, keeping its copyright
  notice.
- New dependencies must pass `cargo deny check licenses` ([deny.toml](deny.toml)).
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

CI runs these on Linux, macOS and Windows:

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --exclude sdr-app
cargo test -p sdr-app -- --test-threads=2
```

and for the browser build (`cargo install trunk`):

```sh
cargo clippy --workspace --exclude sdr-server --exclude sdr-node --exclude sdr-mqtt --target wasm32-unknown-unknown -- -D warnings
(cd crates/sdr-app && trunk build --release)
```

CI also checks that `sdr-core` and `sdr-dsp` depend on no outer crate, and the dependency licences.

The [README](README.md#build-from-source) lists the system packages and the browser build. Keep a
change to one subject, and say in the pull request how it was tested.

## Releases

Changes reach `main` through pull requests; every merge to `main` that passes CI is released at the
next patch version, for every platform at once. Maintainers start a new major or minor version by changing `version` in the root `Cargo.toml`;
patch numbers are counted from the tags.

## Security

See [SECURITY.md](SECURITY.md) for reporting a vulnerability.
