---
name: termfi-ui
description: Change TermFi Ratatui routes, focus, key handling, Unicode layout or console restoration.
---

Trace a key through src/ui/input.rs, app::events::reduce and src/ui/screens.rs. Use displayed row identity after sort or drill-down. Keep help and footer consistent with context-specific bindings.

Use docs/UI_DESIGN.md for width tiers. Reproduce with TestBackend and the mock event source in src/ui/mod.rs, including resize while a modal is open. Check focus after Back. For Thai edits, check grapheme boundaries and cell width separately.

Run native restoration alone in an attached terminal. Verify GetConsoleMode ran and compare both modes after partial setup, errors and unwind.
