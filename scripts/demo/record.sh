#!/usr/bin/env bash
# Records the animated README demo (docs/assets/ethyr-demo.gif): a laptop and
# five servers, in containers on a network of their own, over real SSH.
# Requires only Docker or Podman.
#
# Usage: scripts/demo/record.sh [MUSL_BINARY]
# (default: dist/local/ethyr-x86_64-unknown-linux-musl, built by
# `mise run release-local`; `mise run demo:record` does both).
# SCREENS=DIR writes the screen of each step there, and records nothing.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
demo=$root/scripts/demo
gif=$root/docs/assets/ethyr-demo.gif
binary=$(realpath "${1:-$root/dist/local/ethyr-x86_64-unknown-linux-musl}")
servers=(web-1 web-2 db-1 backup ci-runner)
docker=$(command -v podman || command -v docker)

work=$(mktemp -d)
clean() {
  "$docker" rm -f ethyr-demo-laptop "${servers[@]/#/ethyr-demo-}" >/dev/null 2>&1 || true
  "$docker" network rm ethyr-demo >/dev/null 2>&1 || true
}
trap 'clean; rm -rf "$work"' EXIT
clean

echo "Building the demo images…"
for image in server laptop; do
  "$docker" build --quiet --target "$image" --tag "ethyr-demo-$image" "$demo" >/dev/null
done

"$docker" network create --internal ethyr-demo >/dev/null
for server in "${servers[@]}"; do
  "$docker" run --detach --name "ethyr-demo-$server" --hostname "$server" \
    --network ethyr-demo --network-alias "$server" ethyr-demo-server >/dev/null
done
for server in web-1 web-2; do
  "$docker" exec --user deploy "ethyr-demo-$server" project.sh
done

laptop=("$docker" run --rm --name ethyr-demo-laptop --hostname laptop
  --network ethyr-demo --security-opt label=disable
  --volume "$binary:/usr/local/bin/ethyr:ro")
if [[ -n ${SCREENS:-} ]]; then
  "${laptop[@]}" --env SCREENS=1 --volume "$(realpath "$SCREENS"):/out" ethyr-demo-laptop --screens
  exit
fi
echo "Recording (about a minute)…"
"${laptop[@]}" --volume "$work:/out" ethyr-demo-laptop
cp "$work/ethyr-demo.gif" "$gif"
echo "Wrote docs/assets/ethyr-demo.gif ($(du -h "$gif" | cut -f1))"
