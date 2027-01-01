"""Run `ety` and the completion of `ethyr setup shell powershell` in a real PowerShell."""

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

# Stands in for ethyr behind `ety`: shows its arguments, and leaves the directory to go to.
STUB = """
import json, os, sys
option, out, *words = sys.argv[1:]
assert option == "--print-dir"
if words == ["cd"]:
    with open(out, "w", encoding="utf-8", newline="\\n") as file:
        file.write(os.environ["ETY_DIR"] + "\\n")
print("ARGS " + json.dumps(words))
sys.exit(7 if words == ["fail"] else 0)
"""

# Each call of `ety`, and the words that ethyr must get.
CALLS = [
    ("ety", []),
    ("ety ssh prod", ["ssh", "prod"]),
    ("ety run lab -- ls -la '/a b'", ["run", "lab", "--", "ls", "-la", "/a b"]),
    ("$h = 'lab'; ety run $h -- uptime", ["run", "lab", "--", "uptime"]),
    ("if ($true) { ety run lab -- df }", ["run", "lab", "--", "df"]),
    ("$x = ety run lab -- id; $x", ["run", "lab", "--", "id"]),
    ("'lab' | ForEach-Object { ety run $_ -- w }", ["run", "lab", "--", "w"]),
    ("ety run lab `\n  -- uptime", ["run", "lab", "--", "uptime"]),
    ("ety run lab -- `\n  uptime `\n  -p", ["run", "lab", "--", "uptime", "-p"]),
    ("ety ssh lab\nWrite-Output -- x | Out-Null", ["ssh", "lab"]),
]

# What is typed before Tab, and some of what must be offered.
COMPLETIONS = [
    ("", ["ssh", "run", "host"]),
    ("se", ["session", "setup"]),
    ("--route ts", ["ts-first"]),
    ("setup shell p", ["powershell"]),
    ("host ls --t", ["--tag", "--theme"]),
]


def check(binary, shell):
    """Returns what went wrong in `shell`, None when everything is right."""
    with tempfile.TemporaryDirectory(prefix="ethyr-ps-") as temporary:
        temp = Path(temporary)
        (temp / "stub.py").write_text(STUB, encoding="ascii")
        target = temp / "Ga\u00ebtan \u00e9t\u00e9"
        target.mkdir()
        # Found by its content: the same directory can have a short name on Windows.
        (target / "arrived").touch()
        env = {
            **os.environ,
            "PATH": f"{binary.parent}{os.pathsep}{os.environ['PATH']}",
            "ETY_DIR": str(target),
            "ETY_PYTHON": sys.executable,
            "ETY_STUB": str(temp / "stub.py"),
        }
        lines = [
            "$setup = ethyr setup shell powershell | Out-String",
            "$real = '& ethyr --print-dir'",
            "if (-not $setup.Contains($real)) { throw 'ety does not call ethyr' }",
            "$setup.Replace($real, '& $env:ETY_PYTHON $env:ETY_STUB --print-dir') | Invoke-Expression",
        ]
        for name in ("ety", "ethyr"):
            for typed, _ in COMPLETIONS:
                line = f"{name} {typed}"
                lines.append(
                    f"$m = (TabExpansion2 -inputScript '{line}' -cursorColumn {len(line)})."
                    "CompletionMatches; 'TAB ' + (@($m | ForEach-Object { $_.CompletionText }) -join ' ')"
                )
        lines += [call for call, _ in CALLS]
        lines += [
            "ety fail; \"EXIT $LASTEXITCODE\"",
            "ety cd; \"CD $(Test-Path arrived)\"",
            "'in ' + [uri]::EscapeDataString((Get-Location).ProviderPath)",
            "Set-Location $PSHOME",
        ]
        script = temp / "check.ps1"
        script.write_text("\n".join(lines) + "\n", encoding="ascii")
        command = [shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script)]
        result = subprocess.run(command, env=env, capture_output=True, text=True, timeout=300)

    output = result.stdout.splitlines()
    shown = [line for line in output if line.startswith(("ARGS ", "TAB ", "EXIT ", "CD "))]
    errors = [result.stderr] if result.stderr.strip() else []
    expected = [("Tab", wanted) for _ in range(2) for wanted in COMPLETIONS]
    expected += [("call", wanted) for wanted in CALLS]
    expected += [("line", 'ARGS ["fail"]'), ("line", "EXIT 7")]
    expected += [("line", 'ARGS ["cd"]'), ("line", "CD True")]
    if len(shown) != len(expected):
        errors.append(f"{len(shown)} results instead of {len(expected)}")
    for line, (kind, wanted) in zip(shown, expected):
        if kind == "Tab":
            good = line.startswith("TAB ") and set(wanted[1]) <= set(line.split()[1:])
        elif kind == "call":
            good = line == "ARGS " + json.dumps(wanted[1])
        else:
            good = line == wanted
        if not good:
            errors.append(f"expected {wanted}, got: {line}")
    if errors or result.returncode != 0:
        return "\n".join([f"{shell}: exit {result.returncode}", *errors, *output])
    print(f"ety and the completion verified in {shell}: {len(shown)} checks")
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="ethyr executable")
    parser.add_argument("shells", nargs="+", help="powershell, pwsh")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    failures = [failure for shell in args.shells if (failure := check(binary, shell))]
    if failures:
        raise SystemExit("\n\n".join(failures))


if __name__ == "__main__":
    main()
