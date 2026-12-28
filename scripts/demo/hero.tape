# The animated README demo, recorded by `mise run demo:record`.
# session.sh has already started drive.sh, which presses the keys; this tape
# only attaches to its terminal and records until the last command is done.

Output "/out/ethyr-demo.gif"

Set Shell bash
Set FontSize 19
Set Width 1200
Set Height 660
Set Padding 12
Set Framerate 25
Set Theme "Catppuccin Mocha"
Set WaitTimeout 120s

Hide
Type "tmux attach -t demo"
Enter
Sleep 1s
Show

Wait+Screen /nothing on the servers/
Sleep 3s
