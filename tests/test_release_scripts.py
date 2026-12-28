"""Release metadata must reject stale binaries, tampered archives and unfinished notes."""

import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent

spec = importlib.util.spec_from_file_location("package_release", ROOT / "scripts/package-release.py")
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)

spec = importlib.util.spec_from_file_location("smoke_archive", ROOT / "scripts/smoke-archive.py")
smoke_archive = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke_archive)

spec = importlib.util.spec_from_file_location("smoke_install", ROOT / "scripts/smoke-install.py")
smoke_install = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke_install)

spec = importlib.util.spec_from_file_location("ci_versions", ROOT / "scripts/ci-versions.py")
ci_versions = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_versions)


class CiVersionsTests(unittest.TestCase):
    """The first CI job runs this script, and every other job depends on it."""

    def versions(self, mise):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "mise.toml").write_text(mise)
            (root / "Cargo.toml").write_text('[package]\nversion = "0.2.0"\nrust-version = "1.89"\n')
            return ci_versions.ci_versions(root)

    def test_repository_pins_everything_ci_reads(self):
        found = ci_versions.ci_versions()
        self.assertEqual(
            set(found), {"rust", "uv", "zig", "cargo-zigbuild", "msrv", "version"}
        )
        self.assertTrue(all(found.values()))

    def test_workflows_only_use_versions_the_script_prints(self):
        printed = set(ci_versions.ci_versions())
        for workflow, step in (("ci.yml", "version"), ("docs.yml", "tools")):
            text = (ROOT / ".github/workflows" / workflow).read_text()
            used = set(re.findall(r"steps\.%s\.outputs\.([\w-]+)" % step, text))
            self.assertTrue(used, workflow)
            self.assertLessEqual(used, printed, workflow)

    def test_reads_global_and_task_tools(self):
        found = self.versions(
            '[tools]\nrust = "1.0"\n'
            '[tasks.a]\ntools = { zig = "2.0", cargo-zigbuild = "3.0" }\n'
            '[tasks.b]\ntools = { uv = { version = "4.0" } }\n'
        )
        self.assertEqual((found["rust"], found["zig"], found["uv"]), ("1.0", "2.0", "4.0"))

    def test_missing_or_conflicting_pins_are_errors(self):
        base = '[tools]\nrust = "1.0"\nzig = "2.0"\ncargo-zigbuild = "3.0"\n'
        with self.assertRaisesRegex(SystemExit, "uv is not pinned"):
            self.versions(base)
        with self.assertRaisesRegex(SystemExit, "zig is pinned to"):
            self.versions(base + 'uv = "4.0"\n[tasks.a]\ntools = { zig = "9.9" }\n')


class PackagingTests(unittest.TestCase):
    def package(self, *, binary_commit="abcdef0", dirty=False, label="v0.2.0", no_run_check=False):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Cargo.toml").write_text('[package]\nversion = "0.2.0"\n')
            (root / "LICENSE.txt").write_text("Apache-2.0")
            (root / "THIRD_PARTY_NOTICES.md").write_text("Third-party notices")
            guide = root / "docs/distribution/QUICKSTART.txt"
            guide.parent.mkdir(parents=True)
            guide.write_text("Offline guide")
            binary = root / "ethyr"
            binary.write_bytes(b"executable fixture")

            def output(args, **kwargs):
                if args[0] == "rustc":
                    return "rustc test\nhost: x86_64-unknown-linux-gnu\n"
                if args[0] == "git":
                    if args[1] == "status":
                        return b" M src/main.rs\n" if dirty else b""
                    return "abcdef0" if "--short=7" in args else "abcdef0" + "1" * 33
                if args[-1] == "-V":
                    return "ethyr v0.2.0\n"
                return (
                    "ethyr v0.2.0\n"
                    f"  Commit    {binary_commit}\n"
                    "  Platform  x86_64-unknown-linux-gnu\n"
                )

            argv = ["package-release", "--binary", str(binary), "--label", label]
            if no_run_check:
                argv.append("--no-run-check")
            with (
                patch.object(package, "ROOT", root),
                patch.object(sys, "argv", argv),
                patch.object(package.subprocess, "check_output", side_effect=output),
                redirect_stdout(io.StringIO()),
                redirect_stderr(io.StringIO()),
            ):
                package.main()
            with tarfile.open(next((root / "dist").glob("*.tar.gz"))) as archive:
                self.assertIn("THIRD_PARTY_NOTICES.md", archive.getnames())
                return json.load(archive.extractfile("BUILD.json"))

    def test_rejects_binary_from_another_commit(self):
        with self.assertRaises(SystemExit) as error:
            self.package(binary_commit="deadbee")
        self.assertEqual(error.exception.code, 2)

    def test_rejects_dirty_stable_archive(self):
        with self.assertRaises(SystemExit) as error:
            self.package(dirty=True)
        self.assertEqual(error.exception.code, 2)

    def test_dev_archive_records_dirty_checkout(self):
        build = self.package(dirty=True, label="v0.2.0-dev")
        self.assertTrue(build["dirty"])
        self.assertTrue(build["commit"].startswith("abcdef0"))

    def test_clean_stable_archive_records_commit(self):
        self.assertFalse(self.package()["dirty"])

    def test_cross_compile_no_run_check_succeeds(self):
        build = self.package(no_run_check=True)
        self.assertIsNone(build["version_output"])
        self.assertFalse(build["dirty"])

    def test_packages_windows_zip_archive(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Cargo.toml").write_text('[package]\nversion = "0.2.0"\n')
            (root / "LICENSE.txt").write_text("Apache-2.0")
            (root / "THIRD_PARTY_NOTICES.md").write_text("Third-party notices")
            guide = root / "docs/distribution/QUICKSTART.txt"
            guide.parent.mkdir(parents=True)
            guide.write_text("Offline guide")
            binary = root / "ethyr.exe"
            binary.write_bytes(b"pe executable fixture")

            def output(args, **kwargs):
                if args[0] == "rustc":
                    return "rustc test\nhost: x86_64-pc-windows-msvc\n"
                if args[0] == "git":
                    if args[1] == "status":
                        return b""
                    return "abcdef0" if "--short=7" in args else "abcdef0" + "1" * 33
                if args[-1] == "-V":
                    return "ethyr v0.2.0\n"
                return (
                    "ethyr v0.2.0\n"
                    "  Commit    abcdef0\n"
                    "  Platform  x86_64-pc-windows-msvc\n"
                )

            argv = [
                "package-release",
                "--binary",
                str(binary),
                "--target",
                "x86_64-pc-windows-msvc",
                "--label",
                "v0.2.0",
            ]
            with (
                patch.object(package, "ROOT", root),
                patch.object(sys, "argv", argv),
                patch.object(package.subprocess, "check_output", side_effect=output),
                redirect_stdout(io.StringIO()),
                redirect_stderr(io.StringIO()),
            ):
                package.main()
            archive_path = root / "dist" / "ethyr-v0.2.0-x86_64-pc-windows-msvc.zip"
            self.assertTrue(archive_path.is_file())
            with zipfile.ZipFile(archive_path) as zf:
                self.assertIn("ethyr.exe", zf.namelist())
                self.assertIn("THIRD_PARTY_NOTICES.md", zf.namelist())
                self.assertIn("BUILD.json", zf.namelist())


class ReleaseNotesTests(unittest.TestCase):
    def notes(self, heading, *, draft=False, version="0.2.0", public=True):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Cargo.toml").write_text('[package]\nversion = "0.2.0"\n')
            (root / "CHANGELOG.md").write_text("# Changelog\n\nNo releases have been published yet.\n")
            if public:
                (root / "CHANGELOG.md").write_text(
                    f"# Changelog\n\n## [{version}] — {heading}\n\n- Feature.\n"
                )
            (root / "notes").mkdir()
            (root / f"notes/changelog-{version}.md").write_text(
                f"## [{version}] — {heading}\n\n- Draft feature.\n"
            )
            args = [sys.executable, str(ROOT / "scripts/release-notes.py"), f"v{version}"]
            if draft:
                args.append("--draft")
            return subprocess.run(args, cwd=root, capture_output=True, text=True)

    def test_requires_finished_release_notes(self):
        self.assertEqual(self.notes("Unreleased").returncode, 2)
        self.assertEqual(self.notes("2026-99-99").returncode, 2)
        self.assertEqual(self.notes("YYYY-MM-DD").returncode, 2)
        result = self.notes("2026-12-27")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "- Feature.\n")

    def test_preview_uses_draft_without_requiring_version_bump(self):
        result = self.notes("YYYY-MM-DD", draft=True, version="0.3.0", public=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "- Draft feature.\n")
        self.assertEqual(self.notes("2026-99-99", draft=True).returncode, 2)

    def test_stable_release_cannot_fall_back_to_draft(self):
        result = self.notes("2026-12-27", public=False)
        self.assertEqual(result.returncode, 2)
        self.assertIn("CHANGELOG.md", result.stderr)

    def test_stable_release_requires_matching_manifest(self):
        self.assertEqual(self.notes("2026-12-27", version="0.3.0").returncode, 2)

    def test_draft_is_required_for_preview(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Cargo.toml").write_text('[package]\nversion = "0.2.0"\n')
            result = subprocess.run(
                [sys.executable, str(ROOT / "scripts/release-notes.py"), "v0.2.0", "--draft"],
                cwd=root,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 2)
            self.assertIn("missing notes/changelog-0.2.0.md", result.stderr)


class ArchiveSmokeTests(unittest.TestCase):
    def test_rejects_mismatched_sidecar_checksum(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            archive = root / "ethyr-v0.2.0-x86_64-unknown-linux-musl.tar.gz"
            archive.write_bytes(b"not-a-tarball")
            archive.with_name(archive.name + ".sha256").write_text(
                f"{'0' * 64}  {archive.name}\n"
            )
            with self.assertRaises(SystemExit) as error:
                smoke_archive.verify_sha256_sidecar(archive)
            self.assertIn("checksum mismatch", str(error.exception))


@unittest.skipIf(os.name == "nt", "install.sh targets Linux and macOS")
class InstallScriptTests(unittest.TestCase):
    """install.sh against a local server shaped like GitHub release downloads."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.home = self.root / "home"
        self.home.mkdir()
        self.release = self.root / "release"
        self.release.mkdir()
        executable = self.root / "ethyr"
        executable.write_text('#!/bin/sh\necho "ethyr v0.2.0"\n')
        self.archive = self.root / "archive.tar.gz"
        with tarfile.open(self.archive, "w:gz") as archive:
            entry = archive.gettarinfo(executable, "ethyr")
            entry.mode = 0o755
            with executable.open("rb") as content:
                archive.addfile(entry, content)
        self.published = "ethyr-v0.2.0-x86_64-unknown-linux-musl.tar.gz"
        smoke_install.publish(
            self.release,
            "v0.2.0",
            [
                (self.archive, self.published),
                (self.archive, "ethyr-v0.2.0-aarch64-unknown-linux-musl.tar.gz"),
                (self.archive, "ethyr-v0.2.0-aarch64-apple-darwin.tar.gz"),
            ],
        )

    def install(
        self,
        *args,
        platform=("Linux", "x86_64"),
        apple_silicon=False,
        tag="v0.2.0",
        path=None,
        base_url=None,
        shell=None,
    ):
        tools = self.root / "tools"
        tools.mkdir(exist_ok=True)
        uname = tools / "uname"
        uname.write_text(
            f'#!/bin/sh\ncase "$1" in -s) echo {platform[0]} ;; -m) echo {platform[1]} ;; esac\n'
        )
        uname.chmod(0o755)
        sysctl = tools / "sysctl"
        sysctl.write_text(f"#!/bin/sh\necho {int(apple_silicon)}\n")
        sysctl.chmod(0o755)
        with smoke_install.release_server(self.release, tag) as url:
            env = {
                "HOME": str(self.home),
                "PATH": f"{tools}:{path or os.environ['PATH']}",
                "ETHYR_INSTALL_BASE_URL": base_url or url,
            }
            if shell:
                env["SHELL"] = shell
            return subprocess.run(
                ["sh", str(ROOT / "scripts/install.sh"), *args],
                env=env,
                capture_output=True,
                text=True,
                timeout=60,
            )

    def test_installs_the_latest_release_after_checking_its_checksum(self):
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("version    v0.2.0 (latest)", result.stdout)
        self.assertIn("checksum   verified (ethyr-v0.2.0-sha256sums.txt)", result.stdout)
        self.assertIn('export PATH="$HOME/.local/bin:$PATH"', result.stdout)
        installed = self.home / ".local/bin/ethyr"
        self.assertTrue(os.access(installed, os.X_OK))
        self.assertIn(f"  installed  {installed}\nethyr v0.2.0\n", result.stdout)

    def test_tells_how_to_start_and_to_set_path_in_the_shell_of_the_user(self):
        cases = [
            ("/bin/bash", "Linux", "to .bashrc in", ".bashrc in", 'eval "$(ethyr setup shell bash)"'),
            ("/bin/bash", "Darwin", "to .bash_profile in", ".bash_profile in", 'eval "$(ethyr setup shell bash)"'),
            ("/usr/bin/zsh", "Darwin", "to .zshrc in", ".zshrc in", 'eval "$(ethyr setup shell zsh)"'),
            ("/bin/ksh", "Linux", "to your shell profile,", None, None),
            (
                "/usr/bin/fish",
                "Linux",
                'fish_add_path "$HOME/.local/bin"',
                ".config/fish/config.fish in",
                "ethyr setup shell fish | source",
            ),
        ]
        for shell, system, expected, profile, line in cases:
            with self.subTest(shell=shell, system=system):
                result = self.install(platform=(system, "arm64"), shell=shell)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(expected, result.stdout)
                self.assertIn("\n  ethyr doctor ", result.stdout)
                if line:
                    self.assertIn(f"at the end of {profile} your home directory:\n  {line}\n", result.stdout)
                else:
                    self.assertNotIn("setup shell", result.stdout)
        found = f"{self.home}/.local/bin:{os.environ['PATH']}"
        result = self.install(path=found, shell="/bin/bash")
        self.assertNotIn("not on PATH", result.stdout)
        self.assertIn("\n  ethyr doctor ", result.stdout)

    def test_installs_linux_arm64_archive(self):
        result = self.install(platform=("Linux", "aarch64"))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("platform   aarch64-unknown-linux-musl", result.stdout)
        self.assertTrue(os.access(self.home / ".local/bin/ethyr", os.X_OK))

    def test_version_and_directory_options_and_replacement(self):
        bin_dir = self.root / "custom bin"
        first = self.install("--version", "0.2.0", "--bin-dir", str(bin_dir))
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertNotIn("(latest)", first.stdout)
        again = self.install("--version", "v0.2.0", "--bin-dir", str(bin_dir))
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertIn("replaced   ethyr v0.2.0", again.stdout)
        self.assertTrue((bin_dir / "ethyr").is_file())

    def test_refuses_a_tampered_archive_and_keeps_the_installation(self):
        self.assertEqual(self.install().returncode, 0)
        installed = self.home / ".local/bin/ethyr"
        before = installed.read_bytes()
        (self.release / self.published).write_bytes(self.archive.read_bytes() + b"tampered")
        result = self.install()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("checksum mismatch", result.stderr)
        self.assertEqual(installed.read_bytes(), before)

    def test_explains_missing_releases_and_platforms(self):
        cases = [
            (dict(args=["--version", "v9.9.9"]), "release v9.9.9 not found"),
            (dict(args=["--version", "latest"]), "invalid version"),
            (dict(platform=("Linux", "riscv64")), "no release archive for Linux riscv64"),
            (dict(platform=("Darwin", "x86_64")), "no release archive for macOS x86_64 (Intel)"),
            (dict(platform=("MINGW64_NT-10.0", "x86_64")), "use install.ps1"),
            (dict(tag=None), "no published release found"),
        ]
        for options, message in cases:
            with self.subTest(message):
                result = self.install(*options.pop("args", []), **options)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
        self.assertFalse((self.home / ".local/bin/ethyr").exists())

    def test_installs_the_apple_silicon_archive_on_macos(self):
        for name, options in [
            ("arm64", dict(platform=("Darwin", "arm64"), apple_silicon=True)),
            ("Rosetta", dict(platform=("Darwin", "x86_64"), apple_silicon=True)),
        ]:
            with self.subTest(name):
                result = self.install(**options)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("platform   aarch64-apple-darwin", result.stdout)
                self.assertTrue(os.access(self.home / ".local/bin/ethyr", os.X_OK))

    def test_refuses_plain_http_outside_loopback(self):
        for base_url in [
            "http://example.com/releases",
            "http://localhost:1@example.com/releases",
            "ftp://127.0.0.1/releases",
        ]:
            with self.subTest(base_url):
                result = self.install(base_url=base_url)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("ETHYR_INSTALL_BASE_URL must use https", result.stderr)
                self.assertNotIn("ethyr installer", result.stdout)
        self.assertFalse((self.home / ".local/bin/ethyr").exists())

    def test_says_when_tar_is_missing(self):
        tools = self.root / "no-tar"
        tools.mkdir()
        (tools / "sh").symlink_to(shutil.which("sh"))
        result = self.install(path=str(tools))
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stderr, "error: tar is required\n")

    @unittest.skipUnless(shutil.which("wget"), "wget is not installed")
    def test_wget_replaces_a_missing_curl(self):
        tools = self.root / "no-curl"
        tools.mkdir()
        for tool in [
            "sh",
            "mktemp",
            "rm",
            "awk",
            "cut",
            "sed",
            "tail",
            "tar",
            "gzip",
            "mkdir",
            "cp",
            "chmod",
            "mv",
            "cat",
            "wget",
            "sha256sum",
            "shasum",
        ]:
            if found := shutil.which(tool):
                (tools / tool).symlink_to(found)
        result = self.install(path=str(tools))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("version    v0.2.0 (latest)", result.stdout)
