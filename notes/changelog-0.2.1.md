## [0.2.1] — YYYY-MM-DD

### Changed

- **hosts:** `a` attaches the remote `tmux` session, without Shift; `A` still
  works.
- **hosts:** `h` opens a small window with what changes `~/.ssh/config`: add,
  edit or delete a host, or open the file. `e` still edits the selected host.
  Adding (`a`), deleting (`d`) and opening the file (`E`) no longer have a key
  of their own; they can be given one in the settings (`,`).
- **hosts:** the keys at the bottom of the screen and in the help start with
  what is used every day. Keys set in `config.toml` stay as they are.

### Fixed

- **sessions:** what is typed, or done with the mouse, while ethyr is still
  connecting no longer ends up on the server's command line as
  `^[[113:81:97;2u`. The same goes for the editor and for the shell after
  quitting.
- **sessions:** ethyr says that it is connecting while it looks for the route
  and asks Tailscale.
- **sessions:** when a session is cut, the message that explains it waits for
  Enter, even if keys were typed before. Mouse and keyboard modes left on by the
  remote program no longer reach ethyr, nor the shell after quitting.
- **ssh:** `ssh` and Git no longer write a question over the interface, where it
  took half of the keys: password of a jump host (`ProxyJump`), passphrase, new
  host key. They stop, and ethyr shows what was asked. Files then offers to log
  in, also through a jump host. Not on Windows, nor before OpenSSH 8.4.
- **hosts:** a host behind a jump host that refuses the login is no longer shown
  as online.
- **tunnels:** a tunnel that stops is shown as stopped, with the reason, instead
  of `ON`.
- **files:** a file that is followed (`f` in its preview) shows new lines as they
  come, without a key press.
