---
name: cargo-check
description: Compile the Rust project without running it. Fast type-check and borrow-check pass to verify the build compiles. Use when asked to check the build, verify compilation, see if it compiles, or run cargo check.
exec: cargo check
---

Runs `cargo check` in the project root. This is the fastest way to confirm
that Rust source changes still typecheck without paying the cost of code
generation. Prefer this over `cargo build` for verification after small
edits.
