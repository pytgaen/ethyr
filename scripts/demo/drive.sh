#!/usr/bin/env bash
# Presses the keys of the demo like a person would, waiting for each screen
# before going on, and tells on the top line what they do. Runs inside the
# laptop container (session.sh).
set -euo pipefail

screen=0
# Presses keys, one after the other: key KEY...
key() {
  local name
  for name in "$@"; do
    tmux send-keys -t demo "$name"
    sleep 0.25
  done
}

# Waits until the terminal shows a line matching an extended regex.
wait_for() {
  local tries=200
  while ((tries-- > 0)); do
    if grep -Eq -- "$1" <<<"$(tmux capture-pane -p -t demo)"; then
      return 0
    fi
    sleep 0.1
  done
  echo "drive.sh: timed out waiting for /$1/" >&2
  tmux capture-pane -p -t demo >&2
  exit 1
}

# Tells what comes next: say KEY TEXT
say() {
  local pressed=""
  if [[ -n $1 ]]; then pressed="#[bg=#f9e2af,fg=#1e1e2e,bold] $1 #[default] "; fi
  tmux set -g status-left " $pressed#[bold]$2"
}

# Leaves time to read the screen: look SECONDS
look() {
  screen=$((screen + 1))
  tmux capture-pane -e -p -t demo >"/out/screen-$screen.ansi" 2>/dev/null || true
  if [[ -z ${SCREENS:-} ]]; then sleep "$1"; fi
}

type_in() {
  local text=$1 i
  for ((i = 0; i < ${#text}; i++)); do
    tmux send-keys -t demo -l -- "${text:i:1}"
    sleep "${2:-0.06}"
  done
}

say '' 'ethyr: your servers, their files and their Git, in one terminal'
[[ ${SCREENS:-} ]] || until [[ $(tmux list-clients -t demo) ]]; do sleep 0.2; done
wait_for 'laptop'
sleep 1.2
type_in 'ethyr'
sleep 0.4
key Enter
wait_for 'web-1'
say '' 'The hosts of your ~/.ssh/config, as they are'
look 1.6
say P 'Which ones answer?'
key P
wait_for 'web-2.*ms'
look 1.8

say f 'Files: yours on the left, those of the server on the right'
sleep 0.6
key f
wait_for 'config/'
look 2.2
key Down Enter
wait_for 'app.yml'
key Down
look 0.6

say e 'Edit a file of the server'
sleep 0.4
key e
wait_for 'workers: 2'
look 1.2
key Down Down Down Down End BSpace
type_in '8'
wait_for 'workers: 8'
look 1.2
say Ctrl+S 'Saved on the server, with its permissions'
key C-s
sleep 0.4
look 1.6
key Escape
wait_for 'nginx.conf'

say F 'What changed since the last commit, over there'
sleep 0.6
key F
wait_for 'workers: 2'
look 2.8
key Escape
wait_for 'nginx.conf'

say G 'The Git history of the server, read over SSH'
sleep 0.6
key G
wait_for 'gift'
look 2.2
key Down Down Down
look 1.8
say 2 'Its branches, and what each one adds'
key 2
wait_for 'Own work'
key Down
look 2.8
key Escape
sleep 0.4
key q
wait_for 'laptop.*\$ *$'

say '' 'The same from a script, on all the web servers'
sleep 0.6
type_in 'ethyr run --tag web -- grep workers: /srv/shop/config/app.yml' 0.035
sleep 0.4
key Enter
wait_for 'workers: 2'
look 2.6
say '' 'One file to install on your side, nothing on the servers'
look 1
