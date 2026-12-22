# Step 3 of the walkthrough page: stepped into `add_one`.
Set Columns 100
Set Rows 30
Hide
Type `cd {{WORK}}/walkthrough && clear && ferros launch --tui target/debug/ferros_walkthrough`
Enter
Wait+Screen /STOPPED/
Type ":break ferros_walkthrough::main"
Enter
Sleep 300ms
Type "c"
Wait+Screen /STOPPED +breakpoint 1/
Type "n"
Wait+Screen /STOPPED +step/
Sleep 300ms
Type "s"
Wait+Screen /STOPPED +step .*::add/
Sleep 500ms
Show
Sleep 200ms
Screenshot {{OUT}}
Hide
Type "qy"
