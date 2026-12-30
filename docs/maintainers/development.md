# Development & verification

This page summarizes the local toolchain and verification checks used in CI and
before every release.

## Toolchain (`mise`)

All tool versions are pinned in `mise.toml`, globally or on the task that uses
them, and CI reads them from there (`scripts/ci-versions.py`):

```sh
mise trust
mise install
```

## Daily checks

```sh
mise run fmt          # format Rust sources
mise run lint         # rustfmt + clippy (-D warnings) + release script tests + cargo deny
mise run test         # Rust unit & integration tests (--locked --all-features)
mise run lint:msrv    # cargo check on package.rust-version (Rust 1.89)
```

## Documentation checks

```sh
mise run docs:cli     # regenerate docs/reference/cli.md from compiled --help
mise run docs:check   # fail if docs/reference/cli.md is stale
mise run docs:build   # strict Zensical build (fails on broken links/warnings)
mise run docs:serve   # live preview at http://127.0.0.1:8000/
```

## Distribution & installer checks

Build a local `-dev` archive and exercise it outside the checkout:

```sh
mise run dist          # builds release binary + packages dist/ethyr-vX.Y.Z-dev-<target>.tar.gz
mise run dist:smoke    # verifies .sha256, BUILD.json, LICENSE.txt, QUICKSTART.txt & CLI commands
mise run dist:install  # tests scripts/install.sh over a loopback HTTP release server
```

Cross-build Linux musl binaries (`x86_64` and `aarch64`) locally with Zig:

```sh
mise run release-local
```

## Animated demo

`docs/assets/ethyr-demo.gif`, at the top of the README, shows the real program: a
laptop and five servers in containers, over real SSH.

```sh
mise run demo:record   # needs Docker or Podman
```

`scripts/demo/drive.sh` is the scenario: it presses the keys and waits for each
screen. To change it, `SCREENS=DIR scripts/demo/record.sh` writes the screen of
each step in `DIR` and records nothing. Record again when a screen of the demo
changes.

## What CI checks

CI runs on GitHub when a pull request to `main` opens, on each later push to it,
and for release tags. It runs the tests, and verifies formatting, Clippy, the
minimum Rust version, dependency advisories and licenses (`cargo deny`),
shellcheck on `install.sh`, the release scripts, the documentation, and the
extracted release archives, on Linux, macOS and Windows. It can also be run by
hand: such a run covers Linux only, unless `all_platforms` is set, and does not
count as a check of a pull request.

## Run the Linux CI locally with act

From a clean checkout, with Docker available:

```sh
mise exec act@0.2.89 -- act workflow_dispatch -W .github/workflows/ci.yml \
  -P ubuntu-latest=ghcr.io/catthehacker/ubuntu:act-24.04 \
  --concurrent-jobs 1 --env-file /dev/null --secret-file /dev/null \
  --var-file /dev/null --input-file /dev/null \
  --artifact-server-path /tmp/ethyr-act-artifacts
```

This runs the real workflow from nothing, without using GitHub Actions minutes.
Use a disposable clone to validate changes that are not committed yet.

## UI & architecture invariants

- Keep all terminal UI strings and CLI messages in English.
- Keep every `Color::` usage inside `src/ui/theme.rs` (zero hardcoded colors
  elsewhere) so all 7 themes and `NO_COLOR=1` remain consistent.
- Never use NerdFont Private Use Area glyphs (`U+E000..U+F8FF`) — stick to
  standard ASCII and Unicode symbols.
- Keep the TUI event loop dirty-driven (~0% idle CPU) and offload blocking disk
  or subprocess work off the UI thread.
