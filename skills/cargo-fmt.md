---
name: cargo-fmt
description: Format Rust source files in place using rustfmt. Use when asked to format the code, fix formatting, run rustfmt, run cargo fmt, or tidy the source style.
exec: cargo fmt
---

Runs `cargo fmt` on the project. Modifies files in place; prefer to run
this after substantive edits so the diff stays small and consistent.
