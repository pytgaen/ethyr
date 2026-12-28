# Release workflow

This note details the ethyr branch, changelog, and release procedure.
[CONTRIBUTING.md](../../../CONTRIBUTING.md) summarizes it, and the skills under
`.agents/skills/` apply it for coding agents.

## Development and changelog drafts

Work on a dedicated branch and merge through a PR with squash merge. One PR
represents one semantic intention. Use a Conventional Commit title and a body
with one conventional bullet per meaningful change, for example:

```text
feat(sftp): add dual-pane local rsync watch

- feat(sftp): watch local source changes during rsync sync
- fix(sftp): guard against deleting more than 50 entries automatically
- docs: document rsync watch safeguards
```

Write the future public section in `notes/changelog-X.Y.Z.md` during
development. Do not edit `CHANGELOG.md` in feature, fix, documentation, or
maintenance commits. The draft is tracked, shared by the work for that target
version, and deleted only when its content is moved into `CHANGELOG.md` at
release time.

Draft heading: `## [X.Y.Z] — YYYY-MM-DD`; replace the placeholder with the
actual release date only when finalizing the release.

Preview a draft without publishing or requiring the manifest to be bumped:

```sh
python3 scripts/release-notes.py vX.Y.Z --draft
```

## Version selection

Inspect subjects and bodies since the latest stable `vX.Y.Z` tag.

| Change | Bump |
| --- | --- |
| `fix`, `perf` | patch |
| `feat` | minor |
| `!` or `BREAKING CHANGE:` | minor before 1.0; major after 1.0 |
| `docs`, `refactor`, `chore`, `ci`, `test`, `style`, `build` alone | no automatic release |

The highest applicable bump wins. Moving to 1.0 is a product decision.

## Before a PR

1. Update `notes/changelog-X.Y.Z.md` with user-visible changes; leave
   `CHANGELOG.md` untouched.
2. Run `mise run outdated`, `mise run lint`, `mise run test`,
   `mise run lint:msrv`, `mise run docs:check`, and `mise run docs:build` when
   docs change.
3. Build and verify a local `-dev` archive with `mise run dist`,
   `mise run dist:smoke`, and `mise run dist:install`.
4. Run the Linux CI workflow locally with `act`, from a clean checkout: see
   [development.md](../../../docs/maintainers/development.md#run-the-linux-ci-locally-with-act).
5. Review the diff and commit, signing when configured.
6. Push the branch and open the PR. CI runs only on manual dispatch: once the
   maintainer approves the run, dispatch it on the branch
   (`gh workflow run ci.yml --ref <branch>`). It covers Linux only, unless
   `-f all_platforms=true` adds macOS and Windows, which cost many more minutes.
   Wait for green CI and the maintainer's squash merge before preparing a
   release.

If `outdated` fails, update the dependencies on a work branch and rerun the
affected checks, or defer them and record the deferred versions and the reason
in the target draft.

## Stable release

Nobody pushes to `main` directly, the release included: the release commit goes
through its own PR, and the tag is created afterwards on the squash commit.

1. Start from a clean, up-to-date `main` (`git pull --ff-only`) after the work
   PR is merged, and create a `release/X.Y.Z` branch.
2. Select the version from the semantic delta and locate its draft.
3. Run `mise run outdated` again. Set `Cargo.toml` to `X.Y.Z`, regenerate
   `Cargo.lock` with `mise exec -- cargo build`, and run
   `mise exec -- cargo test --locked --all-features`.
4. Date the draft and finalize its text. Insert the section before the first
   published version in `CHANGELOG.md`, leaving older sections unchanged. For
   the first release, replace the no-release notice.
5. Delete the consumed `notes/changelog-X.Y.Z.md`. Validate with
   `python3 scripts/release-notes.py vX.Y.Z`: without `--draft`, it reads only
   `CHANGELOG.md`, requires a real date, and matches `Cargo.toml`.
6. Stage only `Cargo.toml`, `Cargo.lock`, `CHANGELOG.md`, and the draft
   deletion. Check `git diff --cached --name-status` and
   `git diff --cached --check`.
7. Commit with subject `chore(release): X.Y.Z`, signing when configured.
8. Push the branch and open the PR titled `chore(release): X.Y.Z`. Dispatch CI
   on it after approval, with `all_platforms=true`. Merge only after that run
   succeeded on the PR's head commit: a pushed tag can no longer be moved.
9. Check that the repository is public (`gh repo view --json visibility`): see
   [the settings](#github-repository-settings). Update `main`
   (`git switch main && git pull --ff-only`) and create a signed annotated tag
   on the squash commit:
   `git tag -s vX.Y.Z -m "ethyr X.Y.Z"`. Verify locally with
   `scripts/verify-release-tag.sh vX.Y.Z`, then push only that tag with
   `git push origin vX.Y.Z`. Never use `git push --tags`, `--all`, or
   `--mirror`.
10. The release workflow verifies the tag, runs the full CI on every platform, then waits for the
    maintainer's approval of the `release` environment before publishing.

## Prerelease validation and publication

The [prerelease skill](../prerelease-workflow/SKILL.md) lists
the local gate: tests, CLI reference check, `-dev` archive packaging, extracted
smoke checks, and install-script smoke checks.

Release candidates (`vX.Y.Z-rc.N`) are not published: there is no prerelease
workflow, and `scripts/release-notes.py` rejects candidate tags.

A stable tag runs the complete reusable CI before publication: Linux, macOS and
Windows tests, MSRV check, `cargo deny`, Zensical strict build, archives with
`LICENSE.txt`, `QUICKSTART.txt`, and `BUILD.json`, checksums, and extracted
smoke checks. Only the publish job has `contents: write`. It attests the build
provenance of the archives, `install.sh` and `install.ps1`
(`gh attestation verify <file> --repo pytgaen/ethyr`).

## GitHub repository settings

Recommended repository rulesets matching the `pytgaen` standard:

- **Visibility**: public before the first `v*` tag. In a private repository,
  required reviewers and artifact attestations need GitHub Enterprise. Without
  it, nothing holds the publication for approval, and the attestation fails.
- **`main` ruleset**: pull request required, squash merge only, linear history,
  signed commits, no force push or deletion. Required checks: `Lint`,
  `Test (ubuntu-latest)`, `Test (macos-latest)`, `Test (windows-latest)`,
  `Minimum Rust`, `Advisories, licenses and sources`, `Documentation`,
  `Build x86_64-unknown-linux-musl`, `Build aarch64-unknown-linux-musl`,
  `Build aarch64-apple-darwin`, and `Build x86_64-pc-windows-msvc`. Dispatched
  runs never satisfy a pull request's required checks: while CI is manual, the
  maintainer merges through the bypass, after checking that CI succeeded on the
  head commit.
- **`release-tags-create` ruleset**: only a repository admin can create `v*`
  tags.
- **`release-tags-immutable` ruleset**: nobody can move or delete a `v*` tag.
  Published releases are immutable.
- **Tag verification**: `.github/workflows/release.yml` runs
  `scripts/verify-release-tag.sh` against `.github/allowed_signers` on `main`.
- **`release` environment**: limited to `v*` tags; maintainer approves each
  publication.
- **`github-pages` environment**: limited to `main`.
- **Actions**: pinned by full commit SHA; workflows from outside contributors
  wait for approval.
- **Security**: private vulnerability reporting, Dependabot alerts and security
  update PRs, secret scanning with push protection.
