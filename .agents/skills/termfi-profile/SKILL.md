---
name: termfi-profile
description: Profile TermFi UI latency, indexing, audio starvation, CPU and memory on Windows.
---

Use docs/TESTING.md for seeds and budgets. Pin the release artifact, endpoint, power mode, terminal size and corpus revision. Distinguish cold process start, populated paint and warm navigation. Measure query latency through paint including debounce.

Sample working set and private bytes externally. Correlate underruns and ring low-water counters with writer backlog and scan throughput. Repeat with a deliberate producer stall. Keep timing and logging away from render. Compare one change per replay and report p50, p95, worst case and missing measurements.
