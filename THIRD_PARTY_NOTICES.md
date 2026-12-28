# Third-Party Notices

`ethyr` is licensed under the Apache License, Version 2.0 (see `LICENSE.txt`).

Release binaries statically link Rust crate dependencies listed in `Cargo.lock`,
checked automatically by `cargo deny` (`deny.toml`). Most dependencies are
licensed under MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, or
Unicode-3.0.

## Mozilla Public License 2.0 (MPL-2.0) components

In accordance with Section 3.2 of the Mozilla Public License 2.0, source code
for MPL-2.0 components linked into `ethyr` is unmodified and publicly available
at the upstream repositories listed below:

- **`option-ext` (`0.2.0`)** — Licensed under `MPL-2.0` (transitive dependency
  of `dirs` / `dirs-sys`).
  Upstream source: <https://github.com/soc/option-ext>
- **`termina` (`0.3.x`)** — Dual-licensed under `MIT OR MPL-2.0` (used under
  MIT; transitive dependency of `crossterm`).
  Upstream source: <https://github.com/wezterm/wezterm>

Complete dependency metadata and exact locked versions are recorded in
`Cargo.lock` in the `ethyr` source repository
(<https://github.com/pytgaen/ethyr>).
