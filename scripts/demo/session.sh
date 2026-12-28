#!/usr/bin/env bash
# Entry point of the laptop container (record.sh): starts a terminal in tmux and
# drive.sh, which presses the keys, and records with VHS into /out.
set -euo pipefail

for host in web-1 web-2 db-1 backup ci-runner; do
  until ssh-keyscan -t ed25519 "$host" 2>/dev/null >>~/.ssh/known_hosts; do sleep 0.2; done
done
mkdir -p ~/shop/docs
printf '# Notes\n\n- More workers on staging\n' >~/shop/notes.md
printf 'name,price\nmug,12\n' >~/shop/prices.csv

export TERM=xterm-256color COLORTERM=truecolor
cd ~/shop
tmux -f /demo/tmux.conf new-session -d -s demo -x 100 -y 30 'bash --rcfile /demo/bashrc'

/demo/drive.sh &
driver=$!
if [[ ${1:-} == --screens ]]; then # look at each step without recording
  wait "$driver"
  exit
fi
vhs /demo/hero.tape
wait "$driver"
