# Animated README demo recorded with VHS (`mise run demo:record`).
# Requires `vhs` installed and `target/release/ethyr` built.

Output "docs/assets/ethyr-demo.gif"

Set Shell bash
Set FontSize 16
Set Width 1400
Set Height 760
Set Padding 16
Set Theme "Catppuccin Mocha"
Set WindowBar Colorful
Set TypingSpeed 45ms

Hide
Type "export PATH=\"$PWD/target/release:$PATH\""
Enter
Type "clear"
Enter
Show

Type "# Offline environment diagnostic"
Enter
Sleep 400ms
Type "ethyr doctor"
Enter
Sleep 1.8s

Type "# Open local file explorer & Git Control Tower"
Enter
Sleep 400ms
Type "ethyr file open ."
Enter
Sleep 1.5s

# Toggle dual-pane local view
Type "p"
Sleep 1.2s

# Open Git Control Tower
Type "G"
Sleep 2s
Type "2"
Sleep 1.2s
Escape
Sleep 600ms

# Open Command Palette
Ctrl+P
Sleep 800ms
Type "theme"
Sleep 1.2s
Escape
Sleep 400ms

# Quit cleanly
Type "q"
Sleep 600ms
