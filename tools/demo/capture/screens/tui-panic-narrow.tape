# The same stop in the smallest layout, for phones.
Set Columns 60
Set Rows 25
Hide
Type `cd {{DEMO}} && clear && ferros launch --tui -c 'catch panic' target/debug/shipyard -- orders.csv`
Enter
Wait+Screen /STOPPED/
Type "c"
Wait+Screen /STOPPED +panic/
Type ":expand order.items[2].qty"
Enter
Wait+Screen /qty +-3/
Sleep 500ms
Show
Sleep 200ms
Screenshot {{OUT}}
Hide
Type "qy"
