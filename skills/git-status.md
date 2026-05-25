---
name: git-status
description: Show which files have been modified, staged, or are untracked in the current git repository. Use when asked for git status, what changed, which files are modified, or to see uncommitted changes.
exec: git status -s
---

Runs `git status -s` for a compact one-file-per-line summary. The short
form is easier to scan in EXEC results than the verbose default.
