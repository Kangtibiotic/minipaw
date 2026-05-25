---
name: cargo-test
description: Run the Rust test suite. Executes all unit tests and integration tests in the project via cargo test. Use when asked to run tests, run the tests, run cargo test, check tests pass, or verify behavior.
exec: cargo test
---

Runs `cargo test` in the project root. After making changes that could
affect runtime behavior, run this before `DONE:` and only report success
once it actually passes.
