# The terminal UI at the shipyard panic, with the bad quantity open in Variables.
Set Columns 112
Set Rows 32
Hide
Type `cd {{DEMO}} && clear && ferros launch --tui -c 'catch panic' target/debug/shipyard -- orders.csv`
Enter
Wait+Screen /STOPPED/
Type "c"
Wait+Screen /STOPPED +panic/
Type ":expand order.items[2].qty"
Enter
Wait+Screen /qty +-3/
Type "3"
Sleep 500ms
Show
Sleep 200ms
Screenshot {{OUT}}
Hide
Type "qy"
