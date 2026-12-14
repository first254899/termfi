---
name: termfi-test
description: Debug TermFi Rust failures in the reducer, catalog, recovery and portable CLI with deterministic fixtures.
---

Narrow failures with cargo test --locked --bin termfi <filter> -- --nocapture or select --test data_dir_cli / --test audio_contract. Use a barrier or completion notification instead of sleeps. Check worker shutdown closes the notification channel.

For recovery, reproduce in an owned temporary portable directory. Keep WAL and SHM beside the DB, assert user rows and both FTS indexes after reopen, and compare bytes on schema rejection. Exercise startup via tests/data_dir_cli.rs.

Read docs/TESTING.md for the failure matrix. Finish with unfiltered gates and identify hardware tests that returned early.
