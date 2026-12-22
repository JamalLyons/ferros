# The panic as a script or an agent reads it: `--json`, narrowed with jq.
Set Columns 100
Set Rows 13
Hide
Type `cd {{DEMO}} && export PS1='$ ' && clear`
Enter
Sleep 300ms
Show
Type `ferros launch --json -c 'catch panic' -c continue -c 'print order.items[2]' -c quit \`
Enter
Type `  target/debug/shipyard -- orders.csv | jq 'select(.type == "stop" or .type == "print") | .data`
Enter
Type `  | {reason, detail, line: .location.line, value: .variable.value} | with_entries(select(.value))'`
Enter
Wait+Screen /qty: -3/
Sleep 500ms
Screenshot {{OUT}}
Sleep 200ms
