---
name: termfi-release
description: Qualify TermFi’s offline Windows x64 portable executable and assess distribution readiness.
---

Read TF-12.2 in docs/TASKS.md and the distribution criteria in docs/TESTING.md. Run python tools/termfi.py release. Inspect imports with dumpbin /dependents in a native tools shell. Record binary hash, lock revision, SDK and features.

Repeat from a Thai path with spaces on a clean disconnected Windows 11 VM as a standard user without developer tools. Check writable and read-only portable paths, no profile fallback and lock release before eject. Separate startup smoke from playback and clean-machine evidence. Check redistribution notices for codecs linked into the release.
