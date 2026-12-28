# Security policy

## Supported versions

ethyr is pre-1.0. Security fixes are released for the latest published version
only.

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub's
[private vulnerability reporting](https://github.com/pytgaen/ethyr/security/advisories/new).
Do not open a public issue, and do not include real private keys, SSH host
addresses, Tailscale node names, `known_hosts` entries, or credentials in the
report.

Include the affected version (`ethyr --version`), your OS and OpenSSH version
(`ethyr doctor --json`, sanitized), and the steps to reproduce.

You should receive an acknowledgement within 7 days. Once a fix is available,
it is published in a release and the advisory is disclosed with credit, unless
you prefer to remain anonymous.

## Scope

The [security model](docs/reference/security.md) describes ethyr's trust
boundaries and mitigations, including:

- SSH option-injection and host-alias validation before invoking `ssh`/`rsync`.
- Single-pass shell-quoted placeholder substitution for file snippets.
- Path-traversal protection on remote SFTP transfers and `0700` anti-symlink
  guards on private control-socket and backup directories.
- Strict `known_hosts` mismatch diagnostics requiring explicit out-of-band
  fingerprint verification before targeted key removal.

ethyr delegates SSH transport and authentication to your system OpenSSH client
and agent (`ssh`, `ssh-keygen`, `rsync`); vulnerabilities in OpenSSH itself
should be reported upstream.
