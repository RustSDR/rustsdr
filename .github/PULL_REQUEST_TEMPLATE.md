**What this changes and why**

**How it was tested** (tests added, and on air or with a recording if it touches a decoder)

- [ ] `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` pass
- [ ] Code taken from another project is AGPL-3.0-compatible and listed in THIRD_PARTY.md
- [ ] Transmit: nothing new sends, or it goes through `sdr_core::tx::check` and TRANSMISSION.md
