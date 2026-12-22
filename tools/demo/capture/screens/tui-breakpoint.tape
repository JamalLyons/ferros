# The first stop of the getting-started guide: a conditional breakpoint in shipyard.
Set Columns 112
Set Rows 32
Hide
Type `cd {{DEMO}} && clear && ferros launch --tui target/debug/shipyard -- orders.csv`
Enter
Wait+Screen /STOPPED/
Type ":break price_order if order.id == 1042"
Enter
Sleep 300ms
Type "c"
Wait+Screen /STOPPED +breakpoint 1/
Type "nn"
Wait+Screen /STOPPED +step/
Sleep 500ms
Type ":expand order.items"
Enter
Sleep 400ms
Type "1"
Sleep 500ms
Show
Sleep 200ms
Screenshot {{OUT}}
Hide
Type "qy"
