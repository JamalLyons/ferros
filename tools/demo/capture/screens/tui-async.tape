# The Async Tasks view on the dispatch program: one task selected, its await chain in Stack.
Set Columns 112
Set Rows 36
Hide
Type `cd {{HERE}}/dispatch && clear && ferros launch --tui -c 'break dispatch::weigh' target/debug/dispatch`
Enter
Wait+Screen /STOPPED/
Type "c"
Wait+Screen /STOPPED +breakpoint 1/
Sleep 300ms
Type "c"
Sleep 600ms
Type "c"
Sleep 600ms
Type "c"
Sleep 600ms
Type "c"
Sleep 600ms
Type ":layout wide"
Enter
Type "4a"
Wait+Screen /async tasks/
Sleep 600ms
Type "j"
Sleep 300ms
Enter
Wait+Screen /3 Stack.* task/
# Up to the program's own frame: the library's path would show a home directory.
Type "u"
Wait+Screen /#1 dispatch::ship/
Sleep 400ms
Show
Sleep 200ms
Screenshot {{OUT}}
Hide
Type "qy"
