---
name: termfi-audio
description: Develop TermFi decoder, transport, ring-buffer and WASAPI changes or review audio callback safety.
---

Read docs/AUDIO_ENGINE.md and docs/WASAPI_BACKEND.md for the active TF-05, TF-08 or TF-09 gate. Start with tests/audio_contract.rs. Replace mock boundaries with real consumers as they land.

Track source samples separately from endpoint frames. Invalidate generation before discarding a paused seek or staged successor. Exercise a wrapping two-slice transfer and short read with negotiated silence. Charge the cursor only for presented media.

Keep callback wiring and render helpers in src/audio/render.rs or src/audio/render/. Check every call and final drop against AGENTS.md. Move setup, tracing and teardown to control. Run the thread-local heap meter against the real callback when available. Report device evidence separately.
