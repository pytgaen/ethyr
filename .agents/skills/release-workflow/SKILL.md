---
name: release-workflow
description: Prepare ethyr commits, PR closeout, editorial changelog drafts and stable releases following the repository's release workflow. Use for changelog, version bump, release preparation or Git closeout.
---

# ethyr release workflow

Follow [release-workflow.md](release-workflow.md) and use
the `mise` tasks.

## Maintainer-only actions

These steps belong to the maintainer. An agent prepares them, gives the exact
commands, and checks the result read-only afterwards.

- **Merging**: never merge a pull request, never run `gh pr merge --admin`, and
  never bypass a ruleset. The maintainer merges once every check of the pull
  request is green.
- **CI runs**: opening a pull request and pushing to its branch start CI, so a
  request to do either covers that run. Any other run (dispatch, re-run, any
  workflow) needs the maintainer's explicit approval, with its platforms and
  expected duration stated; approval covers one run only. Run the CI locally
  with `act` first, and reproduce failures there instead of iterating on GitHub.
- **Keys and signatures**: never sign with the maintainer's key except the
  commits and tags explicitly requested. Never generate keys or modify the SSH
  agent, `~/.ssh`, or git signing configuration.
- **Release tags**: `v*` tags are immutable once pushed. Create and push one
  only on an explicit request, after `scripts/verify-release-tag.sh` passes.
- **Visibility**: the repository must be public before the first `v*` tag, or
  the publication fails. Check it with `gh repo view --json visibility`; if it
  is private, stop and say so. Never change it.
- **Reporting**: state which checks ran, which were skipped, and why. Never
  report a skipped or refused check as done.

## Assess the current state

Inspect `git status --short --branch`, staged/unstaged/untracked changes, recent
commit subjects and bodies, stable tags (`git tag --list 'v*'`), and the target
draft `notes/changelog-X.Y.Z.md`.

## Work branch and editorial draft

1. Choose the target version from the semantic delta (`feat` -> minor,
   `fix`/`perf` -> patch; breaking -> minor before 1.0).
2. Update `notes/changelog-X.Y.Z.md`, headed `## [X.Y.Z] — YYYY-MM-DD`, with
   scoped bullets (`- **scope:** ...`). Leave `CHANGELOG.md` untouched.
3. Validate the draft: `python3 scripts/release-notes.py vX.Y.Z --draft`.
4. Run `mise run outdated`, `mise run lint`, `mise run test`,
   `mise run lint:msrv`, `mise run docs:check`, `mise run docs:build`, and the
   [prerelease skill](../prerelease-workflow/SKILL.md). If `outdated` fails,
   update the dependencies and rerun the checks, or defer them and record the
   deferred versions and the reason in the draft.
5. Run the CI workflow itself with `act`, as described in
   [development.md](../../../docs/maintainers/development.md): the `mise` tasks
   reuse what is already built, the workflow starts from nothing.
6. Stage the intended scope, run `git diff --cached --check`, and commit with a
   Conventional Commit subject and body.

## Stable release

- Start from clean, up-to-date `main` and create `release/X.Y.Z`.
- Run `mise run outdated`. Update `Cargo.toml` to `X.Y.Z`, refresh `Cargo.lock`
  with `mise exec -- cargo build`, and run `mise exec -- cargo test --locked --all-features`.
- Date the draft, move it into `CHANGELOG.md` above older sections, and delete
  `notes/changelog-X.Y.Z.md`.
- Validate: `python3 scripts/release-notes.py vX.Y.Z` (without `--draft`).
- Commit only `Cargo.toml`, `Cargo.lock`, `CHANGELOG.md`, and the draft deletion
  with subject `chore(release): X.Y.Z`, and open the release PR, which starts CI.
- After green CI and squash merge into `main`, check that the repository is public,
  update `main`, create the signed
  annotated tag (`git tag -s vX.Y.Z -m "ethyr X.Y.Z"`), check it with
  `scripts/verify-release-tag.sh vX.Y.Z`, and push only that tag
  (`git push origin vX.Y.Z`). Never run `git push --tags`.
