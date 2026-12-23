# Silent async clip for social posts: the `dispatch` program (capture/dispatch) at 120x34.
# Four Tokio tasks share two benches. One `n` crosses a pending `.await`, then the Async Tasks
# view shows a task that is still waiting for a bench, and where.
#
# How to render it and cut assets/async-clip.mp4: README.md, "Async clip". It uses the
# `ferros` on PATH, a release build like the one for the captures.

Output target/demo/async-clip.webm
Output target/demo/async-clip.txt

Require ferros

Set Shell bash
Set Columns 120
Set Rows 34
Set FontSize 16
Set Padding 16
# The website's terminal theme; keep it the same as demo.tape and capture/screens/common.tape.
Set Theme { "name": "bore", "background": "#0e1113", "foreground": "#d5dadd", "cursor": "#eef0f1", "selection": "#353c43", "black": "#1a1e22", "red": "#e69a8d", "green": "#b7cf9c", "yellow": "#d9c08a", "blue": "#92b4d3", "magenta": "#e8844a", "cyan": "#9cc4c4", "white": "#d5dadd", "brightBlack": "#8b959e", "brightRed": "#e69a8d", "brightGreen": "#b7cf9c", "brightYellow": "#d9c08a", "brightBlue": "#92b4d3", "brightMagenta": "#e8844a", "brightCyan": "#9cc4c4", "brightWhite": "#eef0f1" }
Set TypingSpeed 35ms
Set WaitTimeout 10s

Hide
Type "export PS1='$ ' FERROS_HISTORY=$PWD/target/demo/history XDG_CONFIG_HOME=$PWD/target/demo/config && unset NO_COLOR FERROS_ASCII && cd tools/demo/capture/dispatch && clear"
Enter
Wait /^\$ *$/
Show

Type "ferros launch --tui target/debug/dispatch"
Sleep 300ms
Enter
Wait+Screen /STOPPED +at entry/
Sleep 1s

# An order seals its second crate and is about to wait; by now two orders wait for a bench.
Type ":b main.rs:{{LINE:src/main.rs:glue dries}} if crate_no == 2"
Enter
Sleep 600ms
Type "c"
Wait+Screen /STOPPED +breakpoint 1 /
Sleep 2.5s

# Step over the pending `.await`: the stop is the next line of the same task. The breakpoint
# goes first, so the order on the other bench does not stop the step.
Type ":d 1"
Enter
Sleep 400ms
Type "n"
Wait+Screen /STOPPED +step /
Sleep 3s

# Every live task, then the await chain of the last one. The scheduler picks which orders get
# a bench, so render again until the last task is a waiting one.
Type "4a"
Wait+Screen /async tasks/
Sleep 2s
Type "jjj"
Sleep 1s
# Off camera until the program's own frame: the path of Tokio's source shows a home directory.
Hide
Enter
Wait+Screen /3 Stack.* task/
Type "u"
Wait+Screen /#1 dispatch::ship/
Type "3"
Sleep 400ms
Show
Sleep 4s

Hide
Type "q"
Sleep 500ms
Type "y"
Sleep 500ms
