# The README recording of the live view (`cargo xtask screenshots`). It runs in the example kit
# with `siliconcraft` on the PATH. `siliconcraft run flow.tcl` draws the live view on a terminal:
# the box of the running step, its chart, the status line. The xtask reads
# Width and Height (the window, which it sets on a background) and the line below: the video
# plays 5 times faster from the second 4 on, so the run of about 150 seconds is a clip of about
# 35 (frames that do not change are dropped).
# speedup: 4 5
Output tui-raw.mp4

Require siliconcraft

Set Shell "bash"
Set Theme "GitHub Dark"
Set FontFamily "JetBrains Mono"
Set FontSize 17
Set Width 1280
Set Height 720
Set Padding 24
Set Framerate 15
Set TypingSpeed 60ms

Hide
Type "export PS1='$ ' && clear"
Enter
Show

Sleep 500ms
Type "siliconcraft run flow.tcl"
Sleep 500ms
Enter
# The prompt after the run: the live view clears its status line when the run ends.
Wait@10m /^\$ ?$/
Sleep 4s
