# Troubleshooting

Run `ethyr doctor` (or `ethyr doctor --json`) first — it inspects your config,
OpenSSH binaries, and optional tools offline.

## Colors look wrong on a light or 16-color terminal

- Press `F8` inside ethyr (or launch with `ethyr --theme catppuccin-latte`) for
  a light theme.
- Use `ethyr --theme ansi` to inherit your terminal's own 16-color palette and
  background transparency.
- Set `NO_COLOR=1` in your environment to disable colors completely.

## SFTP connection fails with authentication error

Enable interactive ControlMaster fallback (on by default):

```toml
[sftp]
interactive_auth = true
control_persist_seconds = 300
```

When non-interactive SFTP fails (password, key passphrase, or 2FA), ethyr will
offer an interactive OpenSSH login in a private `0700` socket directory on
Linux and macOS. On Windows, OpenSSH does not support ControlMaster sockets —
load your key in the Windows `ssh-agent` (`ssh-add`) instead.

## "It needs an answer to…" or "cannot be asked here"

`ssh` and Git cannot ask for anything while the interface is on the screen: a
password for a jump host (`ProxyJump`), the passphrase of a key, or whether to
trust a new host key. They stop at the first question, and ethyr shows it.

- **Passphrase of a key:** load the key once with `ssh-add`.
- **Password or 2FA of a jump host:** open Files on the host and accept the
  interactive login, or connect with `Enter`. A key avoids the question.
- **`git fetch` and `git pull` in the Control Tower:** when a window for
  passwords is set up (`SSH_ASKPASS`, on a graphical desktop), Git uses it.
  Otherwise, run the command in a terminal.

This needs OpenSSH 8.4 or later. On Windows, `ssh` can still write its question
over the interface.

## Unknown host key on the first connection

ethyr follows `StrictHostKeyChecking` from your `~/.ssh/config`, which is `ask`
unless you changed it. When you open Files on a new host, it offers to show the
fingerprint in OpenSSH. Elsewhere, connect once with `Enter`, or check several
hosts at once:

```sh
ethyr host validate -i
```

To accept new keys without a question, set `host_key_policy = "accept-new"`
under `[ssh]`. Changed keys are still refused.

## Host key verification failed

ethyr interrupts the connection and shows the exact `known_hosts` file, line
number, and `SHA256` fingerprint. Verify the new fingerprint out of band with
the server administrator before confirming targeted key removal.

You can also run an offline/batch audit from the CLI:

```sh
ethyr host validate --only-issues
```

## Tailscale hosts do not appear

- Check `ethyr doctor` to verify `tailscale` is on `PATH` and running.
- Pass `--no-tailscale` to `ethyr host ls` or `ethyr host tags` if you want
  instant `~/.ssh/config`-only output.

## `Alt+Enter` does not change directory in my shell

A program cannot move the shell that started it, so this needs `ety`, the short
name that `ethyr setup shell` adds. Put this line in your shell profile:

```sh
eval "$(ethyr setup shell bash)"   # or zsh
# ethyr setup shell fish | source
```

Then start ethyr with `ety`: pressing `Alt+Enter` in `[2] Files` quits and leaves
your shell in the active local directory.

## macOS says `"ethyr" cannot be opened`

If you downloaded the archive with a browser instead of `install.sh` or `curl`,
remove the quarantine flag:

```sh
xattr -d com.apple.quarantine ./ethyr
```
