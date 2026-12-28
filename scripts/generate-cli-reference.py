"""Generate or verify the CLI reference from the compiled native binary."""

import argparse
import os
import subprocess
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "--binary",
    type=Path,
    default=Path("target/debug/ethyr" + (".exe" if os.name == "nt" else "")),
)
parser.add_argument("--check", action="store_true")
args = parser.parse_args()

commands = [
    [],
    ["ssh"],
    ["run"],
    ["host"],
    ["host", "ls"],
    ["host", "tags"],
    ["host", "validate"],
    ["file"],
    ["file", "open"],
    ["file", "edit"],
    ["session"],
    ["session", "attach"],
    ["session", "ls"],
    ["session", "cluster"],
    ["setup"],
    ["setup", "config"],
    ["setup", "config", "init"],
    ["setup", "config", "edit"],
    ["setup", "config", "show"],
    ["setup", "config", "validate"],
    ["setup", "shell"],
    ["setup", "completion"],
    ["doctor"],
]

text = (
    "# CLI reference\n\n"
    "Generated from the native CLI's `--help` output. Global options are shown\n"
    "first; place them before the subcommand in portable examples. See\n"
    "[configuration](configuration.md) for `config.toml` precedence and options.\n\n"
    "Use `ethyr --version` for the build commit, target platform, project\n"
    "license, and locked versions of directly used core components (`ratatui`,\n"
    "`crossterm`, `russh-sftp`, `tokio`).\n"
    "`ethyr -V` prints only the application name and version.\n\n"
)

for command in commands:
    help_text = subprocess.check_output(
        [str(args.binary.resolve()), *command, "--help"], text=True, encoding="utf-8"
    ).rstrip()
    help_text = "\n".join(line.rstrip() for line in help_text.splitlines())
    title = " ".join(command) if command else "ethyr"
    text += f"## {title}\n\n```text\n{help_text}\n```\n\n"

text = text.rstrip() + "\n"
output = Path("docs/reference/cli.md")
if args.check:
    if not output.exists() or output.read_text(encoding="utf-8") != text:
        parser.error("CLI reference is stale; run mise run docs:cli")
else:
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(text, encoding="utf-8")
