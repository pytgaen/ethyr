# Contributing

## Local development

Install [mise](https://mise.jdx.dev/), then run `mise trust` and `mise install`.
Python 3.11 or newer is used by the documentation, minimum-Rust task, CLI
reference generator, and release-script checks.

```sh
mise run build
mise run test
mise run lint
mise run outdated
```

`lint` checks formatting, Clippy warnings (`-D warnings`), release-script unit
tests, and `cargo deny` advisories, licenses, and sources. `outdated` lists the
direct dependencies that have a newer version.

Install the Rust version declared by `package.rust-version` in `Cargo.toml`,
then run `mise run lint:msrv`. CI reads that declaration too, so raising the
compiler requirement must update it deliberately.

### Codebase layout

- `src/cli/`: Clap definitions and CLI subcommands (`ssh`, `run`, `host`,
  `file`, `session`, `setup`, `doctor`).
- `src/app/`: TUI application state and handlers, split by domain (`hosts`,
  `sftp`, `tunnels`, `snippets`, `editor`, `modals`, `input`, `events`,
  `palette_settings`, `dialogs`).
- `src/ui/`: Ratatui renderers (`hosts`, `sftp_view`, `editor_view`,
  `editor_syntax`, `git_tower`, `tunnels`, `snippets`, `settings`, `palette`,
  `modals/*`, `theme`). All colors live exclusively in `src/ui/theme.rs` — do
  not use raw `Color::` elsewhere, and avoid NerdFont Private Use Area glyphs.
- `src/ssh/`, `src/sftp/`, `src/git/`, `src/editor/`, `src/config/`,
  `src/actions/`: Core domain modules.

## Documentation

The site uses Zensical, pinned in `docs/requirements.txt`. Its configuration is
`zensical.toml`; guides and reference pages live in `docs/`. Contribution,
changelog, and license pages include the root files via `pymdownx.snippets` so
their content stays in one place.

```sh
mise run docs:serve
mise run docs:build
```

The preview runs at `http://127.0.0.1:8000/`. A strict build writes `site/` and
fails on documentation warnings. CI runs it before building release archives and
uploads the site as the `documentation-site` artifact, retained for 14 days.

After changing CLI help or options, regenerate and verify the reference:

```sh
mise run docs:cli
mise run docs:check
```

CI verifies this reference against the compiled binary.

### Publish to GitHub Pages

The documentation is published at `https://pytgaen.github.io/ethyr/`.

1. In **Settings -> Pages**, select **GitHub Actions** as the build source.
2. Run the **Documentation** workflow on `main` with **Publish to GitHub Pages**
   enabled: it builds and publishes the site. No push starts it.
3. To inspect the site first, run it without `deploy` and download its artifact.

## Issues and pull requests

Include your OS, terminal emulator, `ethyr --version`, sanitized
`ethyr doctor --json` output, and reproduction steps. Mask private hostnames,
IP addresses, SSH keys, and sensitive file paths. For security-sensitive
reports, use GitHub private vulnerability reporting; do not publish exploit
details in an issue.

Keep changes focused, explain the user-visible effect, and list the checks run.
Work on a dedicated branch and use squash-merged PRs. Use a Conventional Commit
PR title and a body with one conventional bullet per meaningful change; the
squash commit retains both.

## Changelog convention

During development, write user-facing changes in `notes/changelog-X.Y.Z.md`.
**Do not edit `CHANGELOG.md` in feature, fix, or maintenance commits.** The
draft is the complete future public section, headed `## [X.Y.Z] — YYYY-MM-DD`,
with editorial Highlights when useful and scoped bullets explaining behavior and
benefit.

```sh
python3 scripts/release-notes.py vX.Y.Z --draft
```

## Release preparation

The detailed procedure is in
[the release workflow](https://github.com/pytgaen/ethyr/blob/main/.agents/skills/release-workflow/release-workflow.md).

1. Before opening a PR, run `mise run outdated`, `mise run lint`,
   `mise run test`, `mise run lint:msrv`, `mise run docs:check`, and
   `mise run docs:build` when docs change.
2. After green CI and the squash merge, prepare the release on a
   `release/X.Y.Z` branch from an up-to-date `main`.
3. Set `Cargo.toml` to `X.Y.Z`, refresh `Cargo.lock` with
   `mise exec -- cargo build`, and verify tests pass with `--locked`.
4. Date the draft, move its section into `CHANGELOG.md` above older entries, and
   delete `notes/changelog-X.Y.Z.md`.
   `python3 scripts/release-notes.py vX.Y.Z` must pass **without `--draft`**.
5. Commit only `Cargo.toml`, `Cargo.lock`, `CHANGELOG.md`, and the draft
   deletion with subject `chore(release): X.Y.Z`, and open a PR with that title.
   Opening the PR starts CI, and the maintainer merges it only after a
   successful run on its head commit.
6. On updated `main`, create a signed annotated tag on the squash commit
   (`git tag -s vX.Y.Z -m "ethyr X.Y.Z"`), verify it with
   `scripts/verify-release-tag.sh vX.Y.Z`, and push only that tag
   (`git push origin vX.Y.Z`). Never run `git push --tags`.

Run `mise run dist`, `mise run dist:smoke`, and `mise run dist:install` to build
and test a host-platform `-dev` archive locally outside the checkout.

Before 1.0, features and breaking changes increment the minor version; compatible
fixes increment the patch version.
