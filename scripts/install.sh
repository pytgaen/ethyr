#!/bin/sh
# Install ethyr from a GitHub release on Linux or macOS.
#
#   curl -fsSL https://github.com/pytgaen/ethyr/releases/latest/download/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- --version v0.2.0 --bin-dir /usr/local/bin
#
# The archive is checked against the release's SHA-256 manifest before
# installation. Nothing outside the installation directory is modified.
set -eu

releases="${ETHYR_INSTALL_BASE_URL:-https://github.com/pytgaen/ethyr/releases}"

usage() {
    cat <<'EOF'
Install ethyr from a GitHub release.

Usage: install.sh [--version vX.Y.Z] [--bin-dir DIR]

Options:
  --version VERSION  Release to install (default: the latest release)
  --bin-dir DIR      Installation directory (default: $ETHYR_INSTALL_DIR,
                     or ~/.local/bin)
  -h, --help         Show this help

Supported platforms: Linux (x86_64, arm64) and macOS on Apple silicon (arm64).
Windows uses install.ps1.
EOF
}

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

source_build="build from source instead: https://github.com/pytgaen/ethyr/blob/main/docs/guides/installation.md#build-from-source"

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)
    case "$os" in
        Linux)
            case "$arch" in
                x86_64 | amd64) echo x86_64-unknown-linux-musl ;;
                aarch64 | arm64) echo aarch64-unknown-linux-musl ;;
                *) fail "no release archive for Linux $arch; $source_build" ;;
            esac
            ;;
        Darwin)
            # A terminal running under Rosetta reports x86_64 on Apple silicon:
            # install the native build there too.
            if [ "$arch" = x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
                arch=arm64
            fi
            case "$arch" in
                arm64 | aarch64) echo aarch64-apple-darwin ;;
                *) fail "no release archive for macOS $arch (Intel); $source_build" ;;
            esac
            ;;
        MINGW* | MSYS* | CYGWIN*)
            fail "on Windows, use install.ps1 from PowerShell"
            ;;
        *) fail "no release archive for $os $arch; $source_build" ;;
    esac
}

# Prints the protocols curl may use: HTTPS, plus HTTP for a loopback test server.
base_url_protocols() {
    case "$releases" in
        https://*) echo '=https'; return ;;
        *@*) ;;
        http://127.0.0.1[:/]* | http://localhost[:/]*) echo '=https,http'; return ;;
    esac
    fail "ETHYR_INSTALL_BASE_URL must use https (http is accepted only for 127.0.0.1 or localhost)"
}

download() {
    if command -v curl >/dev/null 2>&1; then
        curl --proto "$proto" -fsSL -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        fail "curl or wget is required"
    fi
}

# Prints the tag that the latest release redirects to.
latest_tag() {
    if command -v curl >/dev/null 2>&1; then
        url=$(curl --proto "$proto" -fsSLI -o /dev/null -w '%{url_effective}' "$releases/latest") ||
            fail "cannot reach $releases/latest"
    elif command -v wget >/dev/null 2>&1; then
        url=$(wget -S --spider "$releases/latest" 2>&1 | sed -n 's/^ *[Ll]ocation: *\([^ ]*\).*/\1/p' | tail -n 1)
    else
        fail "curl or wget is required"
    fi
    case "$url" in
        */tag/v*) echo "${url##*/tag/}" ;;
        *) fail "no published release found at $releases; $source_build" ;;
    esac
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 -r "$1" | cut -d ' ' -f 1
    else
        fail "sha256sum, shasum or openssl is required to verify the download"
    fi
}

# Tells how to put the installation directory on PATH for good, in the user's shell.
# Name and profile of the user's shell, for the lines to add.
detect_shell() {
    user_shell=${SHELL:-}
    user_shell=${user_shell##*/}
    case "$user_shell" in
        fish) profile=".config/fish/config.fish in your home directory" ;;
        zsh) profile=".zshrc in your home directory" ;;
        bash)
            profile=".bashrc in your home directory"
            [ "$(uname -s)" != Darwin ] || profile=".bash_profile in your home directory"
            ;;
        *) profile="your shell profile" ;;
    esac
}

explain_path() {
    dir=$1
    # shellcheck disable=SC2016 # expanded by the user's shell
    [ "$dir" != "$HOME/.local/bin" ] || dir='$HOME/.local/bin'
    echo
    if [ "$user_shell" = fish ]; then
        echo "$1 is not on PATH. Run this to add it:"
        echo "  fish_add_path \"$dir\""
        return
    fi
    echo "$1 is not on PATH. Add this line to $profile,"
    echo "then open a new terminal:"
    echo "  export PATH=\"$dir:\$PATH\""
}

explain_shell_setup() {
    case "$user_shell" in
        bash | zsh) line="eval \"\$(ethyr setup shell $user_shell)\"" ;;
        fish) line="ethyr setup shell fish | source" ;;
        *) return 0 ;;
    esac
    echo
    echo "To type \`ety\` instead of \`ethyr\`, and complete hosts with Tab, add this line"
    echo "at the end of $profile:"
    echo "  $line"
}

main() {
    version=""
    bin_dir="${ETHYR_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}"
    while [ $# -gt 0 ]; do
        case "$1" in
            --version) [ $# -ge 2 ] || fail "--version needs a value"; version=$2; shift 2 ;;
            --bin-dir) [ $# -ge 2 ] || fail "--bin-dir needs a value"; bin_dir=$2; shift 2 ;;
            -h | --help) usage; exit 0 ;;
            *) fail "unknown option: $1 (see --help)" ;;
        esac
    done

    command -v tar >/dev/null 2>&1 || fail "tar is required"
    proto=$(base_url_protocols)
    target=$(detect_target)
    latest=""
    if [ -z "$version" ]; then
        version=$(latest_tag)
        latest=" (latest)"
    fi
    case "$version" in
        v*) ;;
        *) version="v$version" ;;
    esac
    case "$version" in
        v[0-9]*) ;;
        *) fail "invalid version: $version (expected vX.Y.Z)" ;;
    esac
    case "$version" in
        *[!A-Za-z0-9.-]*) fail "invalid version: $version (expected vX.Y.Z)" ;;
    esac

    archive="ethyr-$version-$target.tar.gz"
    manifest="ethyr-$version-sha256sums.txt"
    temp=$(mktemp -d)
    trap 'rm -rf "$temp"' EXIT
    trap 'exit 130' INT TERM

    echo "ethyr installer"
    echo "  version    $version$latest"
    echo "  platform   $target"
    download "$releases/download/$version/$manifest" "$temp/$manifest" ||
        fail "release $version not found at $releases"
    expected=$(awk -v name="$archive" '$2 == name || $2 == "*" name { print $1; exit }' "$temp/$manifest")
    [ -n "$expected" ] || fail "release $version has no archive for $target"
    download "$releases/download/$version/$archive" "$temp/$archive" ||
        fail "cannot download $archive"
    [ "$(sha256 "$temp/$archive")" = "$expected" ] ||
        fail "checksum mismatch for $archive; nothing was installed"
    echo "  checksum   verified ($manifest)"

    mkdir -p "$temp/extract"
    tar -xzf "$temp/$archive" -C "$temp/extract" ethyr ||
        fail "cannot extract ethyr from $archive"
    mkdir -p "$bin_dir" || fail "cannot create $bin_dir"
    bin_dir=$(cd "$bin_dir" && pwd)
    destination="$bin_dir/ethyr"
    previous=""
    if [ -x "$destination" ]; then
        previous=$("$destination" -V 2>/dev/null || true)
    fi
    # Rename within the directory so that a running copy is never half-written.
    cp "$temp/extract/ethyr" "$bin_dir/.ethyr.$$" ||
        fail "cannot write to $bin_dir; choose another --bin-dir"
    chmod 755 "$bin_dir/.ethyr.$$"
    mv -f "$bin_dir/.ethyr.$$" "$destination"
    if [ -n "$previous" ]; then
        echo "  replaced   $previous"
    fi
    echo "  installed  $destination"
    "$destination" -V || fail "the installed executable does not run on this machine"

    detect_shell
    case ":${PATH:-}:" in
        *":$bin_dir:"*)
            found=$(command -v ethyr || true)
            if [ "$found" != "$destination" ]; then
                echo "note: $found comes first on PATH; remove it or reorder PATH"
            fi
            ;;
        *) explain_path "$bin_dir" ;;
    esac
    cat <<'EOF'

To start:
  ethyr          your hosts, their files and their Git
  ethyr doctor   checks ssh, git, rsync and the other tools it can use
EOF
    explain_shell_setup
}

main "$@"
