---
name: prerelease-workflow
description: Validate ethyr locally before a PR or stable release with native tests, CLI reference checks, extracted development archives and install-script smoke tests. Use for local prerelease or distribution checks.
---

# ethyr local prerelease validation

Read [release-workflow.md](../release-workflow/release-workflow.md) and
[docs/maintainers/development.md](../../../docs/maintainers/development.md)
first, and use the `mise` tasks below.

## Scope

These checks build disposable `-dev` artifacts only. They do not bump the
manifest, edit `CHANGELOG.md`, commit, tag, or publish.

The gate is local: it never triggers a CI run on GitHub. The maintainer-only
rules of the [release skill](../release-workflow/SKILL.md) apply here too.

## Local gate

1. Inspect the branch and worktree. A dirty checkout gets a `-dev` label, never
   a stable one.
2. Verify formatting, lints, unit/integration tests, and CLI reference:

   ```sh
   mise run lint
   mise run test
   mise run lint:msrv
   mise run docs:check
   ```

3. Build and package a local `-dev` archive like CI releases:

   ```sh
   mise run release
   python3 scripts/package-release.py --output dist/prerelease
   ```

   Pass the archive path it prints to:

   ```sh
   python3 scripts/smoke-archive.py ARCHIVE_PATH
   python3 scripts/smoke-install.py ARCHIVE_PATH
   ```

   `smoke-archive.py` checks the `.sha256` sidecar, `BUILD.json`, `LICENSE.txt`,
   `QUICKSTART.txt`, `-V`/`--version`, `doctor --json`, `host ls/tags`,
   `setup config init/validate/show`, `setup shell` and shell completions outside the
   checkout. `smoke-install.py` verifies `scripts/install.sh` (Linux/macOS) or
   `scripts/install.ps1` (Windows) over a loopback release server, including
   upgrade replacement and tampered-archive refusal.
4. Build the documentation with `mise run docs:build` and preview the changelog
   draft with `python3 scripts/release-notes.py vX.Y.Z --draft`.

5. Run the Linux CI workflow with `act` from a clean checkout, as described in
   development.md. It starts from nothing, so it finds what an already built
   checkout hides.

Report which checks ran, which passed, and which were skipped with the reason.
