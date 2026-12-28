"""Verify archive checksums, provenance and extracted CLI behavior outside the checkout."""

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path


def run(command, *, cwd, env, expect_success=True):
    result = subprocess.run(
        command, cwd=cwd, env=env, capture_output=True, text=True, timeout=60
    )
    output = result.stdout + result.stderr
    if (result.returncode == 0) != expect_success:
        raise SystemExit(
            f"unexpected exit {result.returncode} for {command}:\n{output}"
        )
    return result


def verify_sha256_sidecar(archive: Path):
    sidecar = archive.with_name(archive.name + ".sha256")
    if not sidecar.is_file():
        raise SystemExit(f"missing checksum sidecar: {sidecar}")
    line = sidecar.read_text(encoding="utf-8").strip()
    parts = line.split()
    if len(parts) != 2 or parts[1].lstrip("*") != archive.name:
        raise SystemExit(f"malformed checksum sidecar {sidecar}: {line!r}")
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    if actual != parts[0]:
        raise SystemExit(
            f"checksum mismatch for {archive.name}: expected {parts[0]}, got {actual}"
        )


def extract_and_check_metadata(archive: Path, dest: Path) -> tuple[Path, dict]:
    is_zip = archive.name.endswith(".zip")
    executable = "ethyr.exe" if is_zip else "ethyr"
    required = (
        executable,
        "LICENSE.txt",
        "THIRD_PARTY_NOTICES.md",
        "QUICKSTART.txt",
        "BUILD.json",
    )

    if is_zip:
        with zipfile.ZipFile(archive, "r") as zf:
            names = set(zf.namelist())
            missing = [name for name in required if name not in names]
            if missing:
                raise SystemExit(
                    f"archive {archive.name} is missing required files: {', '.join(missing)}"
                )
            for name in names:
                if name.startswith("/") or ".." in Path(name).parts:
                    raise SystemExit(f"unsafe archive member path: {name}")
            zf.extractall(dest)
    else:
        with tarfile.open(archive, "r:gz") as tf:
            names = set(tf.getnames())
            missing = [name for name in required if name not in names]
            if missing:
                raise SystemExit(
                    f"archive {archive.name} is missing required files: {', '.join(missing)}"
                )
            for member in tf.getmembers():
                if member.name.startswith("/") or ".." in Path(member.name).parts:
                    raise SystemExit(f"unsafe archive member path: {member.name}")
            tf.extractall(dest, filter="data")

    build = json.loads((dest / "BUILD.json").read_text(encoding="utf-8"))
    binary = dest / executable
    if not binary.is_file():
        raise SystemExit(f"missing extracted binary: {binary}")
    if os.name != "nt" and not is_zip and not os.access(binary, os.X_OK):
        raise SystemExit(f"extracted binary is not executable: {binary}")
    actual_sha = hashlib.sha256(binary.read_bytes()).hexdigest()
    if build.get("binary_sha256") != actual_sha:
        raise SystemExit(
            f"BUILD.json binary_sha256 mismatch: expected {build.get('binary_sha256')}, got {actual_sha}"
        )
    if not (dest / "LICENSE.txt").read_text(encoding="utf-8").strip():
        raise SystemExit("LICENSE.txt in archive is empty")
    if not (dest / "QUICKSTART.txt").read_text(encoding="utf-8").strip():
        raise SystemExit("QUICKSTART.txt in archive is empty")
    return binary, build


def smoke_binary(binary: Path, build: dict, workdir: Path):
    home = workdir / "home"
    ssh_dir = home / ".ssh"
    ssh_dir.mkdir(parents=True)
    ssh_config = ssh_dir / "config"
    ssh_config.write_text(
        "# tags: prod, web\n"
        "# dir: /srv/app\n"
        "Host web-1\n"
        "    HostName 192.0.2.10\n"
        "    User deploy\n"
        "    Port 2222\n",
        encoding="utf-8",
    )
    if os.name != "nt":
        os.chmod(ssh_dir, 0o700)
        os.chmod(ssh_config, 0o600)

    env = {
        **os.environ,
        "HOME": str(home),
        "USERPROFILE": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "APPDATA": str(home / "AppData" / "Roaming"),
        "LOCALAPPDATA": str(home / "AppData" / "Local"),
        "TERM": "xterm-256color",
    }

    short_ver = run([str(binary), "-V"], cwd=workdir, env=env).stdout.strip()
    expected_short = f"ethyr v{build['version']}"
    if short_ver != expected_short:
        raise SystemExit(f"unexpected -V output: {short_ver!r} != {expected_short!r}")

    long_ver = run([str(binary), "--version"], cwd=workdir, env=env).stdout.strip()
    if f"  Platform  {build['target']}" not in long_ver:
        raise SystemExit(f"--version missing platform {build['target']}:\n{long_ver}")

    doctor_out = run([str(binary), "doctor", "--json"], cwd=workdir, env=env).stdout
    doctor = json.loads(doctor_out)
    if doctor.get("version") != build["version"]:
        raise SystemExit(f"doctor JSON version mismatch: {doctor}")

    # On Windows the home directory comes from the system, for ssh as for ethyr: the variables
    # above do not move it.
    windows = os.name == "nt"
    config = ["--config", str(ssh_config)] if windows else []
    hosts_out = run(
        [str(binary), *config, "host", "ls", "--no-tailscale", "--json"], cwd=workdir, env=env
    ).stdout
    hosts = json.loads(hosts_out)
    if not any(h.get("alias") == "web-1" for h in hosts):
        raise SystemExit(f"host ls did not parse synthetic SSH config: {hosts}")

    tags_out = run(
        [str(binary), *config, "host", "tags", "--no-tailscale", "--json"], cwd=workdir, env=env
    ).stdout
    tags = json.loads(tags_out)
    if "prod" not in tags or "web" not in tags:
        raise SystemExit(f"host tags missing expected tags: {tags}")

    if not windows or os.environ.get("CI"):
        run([str(binary), "setup", "config", "init"], cwd=workdir, env=env)
    run([str(binary), "setup", "config", "validate"], cwd=workdir, env=env)
    show_out = run([str(binary), "setup", "config", "show"], cwd=workdir, env=env).stdout
    if "general.theme" not in show_out:
        raise SystemExit(f"config show missing expected settings:\n{show_out}")

    for shell in ("bash", "zsh", "fish", "powershell"):
        comp = run([str(binary), "setup", "completion", shell], cwd=workdir, env=env).stdout
        if "ethyr" not in comp:
            raise SystemExit(f"empty completion output for {shell}")
        setup = run([str(binary), "setup", "shell", shell], cwd=workdir, env=env).stdout
        if comp not in setup or "ethyr --print-dir" not in setup:
            raise SystemExit(f"setup shell output for {shell} misses the completion or `ety`")


def check_archive(archive: Path, *, skip_run: bool = False):
    archive = archive.resolve(strict=True)
    verify_sha256_sidecar(archive)
    with tempfile.TemporaryDirectory(prefix="ethyr-smoke-") as temporary:
        temp = Path(temporary)
        extracted = temp / "extracted"
        extracted.mkdir()
        binary, build = extract_and_check_metadata(archive, extracted)
        if not skip_run:
            workdir = temp / "work"
            workdir.mkdir()
            smoke_binary(binary, build, workdir)
    mode = "metadata/checksum only" if skip_run else "checksum, metadata and CLI smoke"
    print(f"archive verified ({mode}): {archive.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "archives",
        nargs="*",
        type=Path,
        help="archive(s) to verify (default: all ethyr-*.tar.gz / .zip in dist/)",
    )
    parser.add_argument(
        "--skip-run",
        action="store_true",
        help="Verify checksum and archive contents without executing the binary (for cross-compiled arches)",
    )
    args = parser.parse_args()
    archives = args.archives or (
        sorted(Path("dist").glob("ethyr-*.tar.gz"))
        + sorted(Path("dist").glob("ethyr-*.zip"))
    )
    if not archives:
        parser.error("pass an archive path or run `mise run dist` first")
    for archive in archives:
        check_archive(archive, skip_run=args.skip_run)


if __name__ == "__main__":
    sys.exit(main())
