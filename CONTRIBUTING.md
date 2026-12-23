# Contributing

Before opening a pull request, run what CI runs:

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
```

- `src/state.rs` must stay free of I/O, clocks and randomness.
- If `recorded_runs_still_replay` fails, your change alters the meaning of
  existing journals. Raise the format version and keep the old fixture.
- Tests must not call real models or need an API key.
- `unsafe` code is forbidden in this crate.

To release, update the version and `CHANGELOG.md`, then push a `vX.Y.Z` tag.
