---
name: cargo-clippy
description: Run the clippy linter to find idiomatic Rust improvements, common bugs, and style issues. Use when asked to run clippy, lint the code, check for warnings, or audit Rust idioms.
exec: cargo clippy --no-deps
---

Runs `cargo clippy --no-deps` so the linter focuses on the project itself
rather than third-party crates. Read the output carefully: a clippy warning
is a real signal worth understanding, not just suppressing.
