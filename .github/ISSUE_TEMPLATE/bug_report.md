---
name: Bug report
about: Report a bug or permission/environment problem in Ferros
title: ""
labels: bug
assignees: ""
---

## What happened

Describe what went wrong and what you expected instead.

## Steps to reproduce

1. ...
2. ...

## Diagnostics (`ferros report`)

Run `ferros report` (add `--target <binary>` if the issue happens with a specific executable, or pass the error code such as `ferros report permission_denied`) and paste the output below. Home-directory paths are redacted as `~` and no environment variables are printed.

```text
<!-- Paste `ferros report` output here -->
```

## Logs (optional)

If the issue happened during a debugging session, run `ferros find-logs` to locate the session log (`YYYY-MM-DD-ferros-<pid>.log`) and attach or paste the relevant lines.
