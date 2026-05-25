---
name: git-diff
description: Show unstaged changes as a unified diff. Use when asked for git diff, see the diff, show what changed, see the actual changes, or inspect uncommitted modifications line by line.
exec: git --no-pager diff
---

Runs `git --no-pager diff` so the output streams straight back as an EXEC
result without invoking a pager. Use after `git-status` when the file list
is not enough — you actually need to see the lines.
