#!/usr/bin/env python3
"""Print the versions CI needs as `name=value` lines for $GITHUB_OUTPUT.

mise.toml pins some tools globally ([tools]) and others only for the tasks that
use them ([tasks.*].tools). Both places are read, and a tool pinned twice with
different versions is an error rather than a silent choice.
"""

import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOOLS = ("rust", "uv", "zig", "cargo-zigbuild")


def pinned_versions(mise):
    """Map each tool to the set of versions pinned for it."""
    tables = [mise.get("tools", {})]
    tables += [task["tools"] for task in mise.get("tasks", {}).values() if "tools" in task]
    found = {}
    for table in tables:
        for name, value in table.items():
            version = value["version"] if isinstance(value, dict) else value
            found.setdefault(name, set()).add(version)
    return found


def ci_versions(root=ROOT):
    pinned = pinned_versions(tomllib.loads((root / "mise.toml").read_text()))
    result = {}
    for name in TOOLS:
        versions = pinned.get(name, set())
        if len(versions) != 1:
            problem = f"pinned to {sorted(versions)}" if versions else "not pinned"
            raise SystemExit(f"error: {name} is {problem} in mise.toml; expected exactly one version")
        result[name] = versions.pop()
    package = tomllib.loads((root / "Cargo.toml").read_text())["package"]
    result["msrv"] = package["rust-version"]
    result["version"] = package["version"]
    return result


if __name__ == "__main__":
    sys.stdout.writelines(f"{name}={value}\n" for name, value in ci_versions().items())
