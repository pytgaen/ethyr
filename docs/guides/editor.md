# Built-in Mini-Editor

Open any local or remote SFTP file with `e` in `[2] Files` or directly from the
CLI:

```sh
ethyr file edit ./docker-compose.yml
ethyr file edit prod:/etc/nginx/nginx.conf
```

Press `E` in `[2] Files` whenever you prefer your external `$VISUAL` / `$EDITOR`.

## Editing features

- **Syntax highlighting:** SSH config, YAML, TOML, JSON, INI, Shell, Conf,
  Markdown, SQL, Python, Rust, JS/TS, Go, C/C++, XML/HTML, and Dockerfile.
- **Live diagnostics:** debounced real-time validation for `JSON`, `TOML`,
  `YAML`, and `SSH config` with `✗` gutter markers and jump-to-error (`Alt+E`
  or `F8` / `Shift+F8`).
- **Formatting:** JSON pretty-print (`Alt+F` / `F4`) and minify (`Alt+M` /
  `Shift+F4`).
- **Bracket matching:** highlights matching `()`, `[]`, and `{}` pairs.
- **Search & replace:** `Ctrl+F` find, `Ctrl+H` replace, match counter `[i/N]`,
  case sensitivity (`Alt+C`), whole word (`Alt+W`), next/previous occurrence
  (`F3` / `Shift+F3`, `Shift+Enter` / `Alt+P`), and replace all (`Ctrl+A`).
  Press `F1` for an inline shortcut summary. Unicode case-folding is mapped
  accurately back to original character indices.
- **Editing comfort:** delta-based 100-level undo/redo (`Ctrl+Z` / `Ctrl+Y`),
  toggle line comment (`Ctrl+/`), word wrap (`Alt+Z`), bracketed paste, mouse
  selection, and OSC 52 (bounded to 74,994 bytes) + OS clipboard integration.

## Safe saving

- Atomic saves preserve file permissions and symlinks.
- Detects external modifications made while the file was open before
  overwriting.
- Preserves original encoding (UTF-8 or Windows-1252 / Latin-1).
- Automatically attempts SFTP reconnection on save if a remote session dropped.
- Displays a prominent `⚠ PROTECTED` banner when editing files on hosts tagged
  as protected (`prod`, `production`, `critical`).
