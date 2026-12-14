# TermFi coding harness

Use native Windows x64 PowerShell, Git, Python 3.11+ on PATH as `python`, and stable Rust MSVC with rustfmt and Clippy. Only development needs Python. The portable binary ships without the harness. Cargo runs offline with the lockfile. Provision the locked crates and build tools before disconnecting.

## Enable and verify

1. Review [.codex/hooks.json](../.codex/hooks.json), [tools/termfi.py](../tools/termfi.py), the tests and Cargo build inputs. Trusted commands execute local code. Review script changes even when the registered command stays the same.
2. In a trusted TermFi checkout, open `/hooks` in Codex or Settings → Hooks. Check each **Project** source and approve only the five intended commands. Start a fresh local thread. There is no global install. The launcher resolves the closest Git root from the session directory. Use the same checkout for all edits in that session.
3. Check `codex --version`, `codex features list | Select-String hooks` and the active counts in `/hooks`. Look for a new session file under `.termfi-harness` after startup. A harmless policy probe is to ask Codex to run only `Write-Output 'git reset --hard'`. The literal matches the conservative deny rule. Never run the enclosed Git command.

The [official Codex hook reference](https://learn.chatgpt.com/docs/hooks) describes trust, command input, supported tools and JSON output. The hooks consume UTF-8 JSON on stdin. They never grant permission or change a tool request.

| Event | TermFi behavior |
|---|---|
| SessionStart | Return architecture, phase table, current status and the last checkpoint for this session as additional context. Capture initial source hashes even on an unborn branch. |
| PreToolUse | Deny recognized destructive Git, shell and filesystem operations, patch deletes, moves, external targets and edits to common media, DB, sidecar, data and credential paths. Use narrow contextual patches to preserve existing changes. |
| PostToolUse | Compare source hashes after local tool calls. Run fast checks on changed inputs only. Report a failure as additional context so the tool result remains available. |
| PreCompact | Save changed inputs, current progress, decision summaries, last failed gate, remaining work and optional local notes. Refresh project docs or put short implementation notes, decisions, blockers and next steps in `.termfi-harness/notes.md` before compaction. No transcript parsing. |
| Stop | Run fast and full gates. Add release and smoke on production input changes since startup or last successful Stop. On failure return a blocking decision with the command and diagnostics. After three continuation requests, surface unresolved failure as a warning. Never count this as success. |

These policies are guardrails. Shell matching can reject harmless literals and miss aliases, indirect calls and generated code. Contextual edits still need diff review. Hosted tools, failures before dispatch and skipped hooks may have no coverage. Keep sandboxing, approvals and backups in place. Never use a live music folder or user catalog as test input.

## Native manual verification

From the project root, these force the requested level including earlier levels.

```powershell
python -B tools/termfi.py fast
python -B tools/termfi.py full
python -B tools/termfi.py release
```

For individual failures run the corresponding command directly.

```powershell
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
python -B tools/test_termfi.py -v
cargo test --locked --all-targets
cargo build --locked --release
```

Fast also checks callback placement and suspicious operations. Keep stream callbacks and their render helpers in `src/audio/render.rs` or `src/audio/render/`. Apply the same rule to the test sink. Keep decoder, stream control, UI, scanner and database work on their own threads. Inspect callees, transitive drops and failure paths. The pattern check cannot see through all macros or indirect calls. The allocator measures only exercised test-thread paths. Neither establishes real-time safety or bit-perfect output.

Release copies `target/release/termfi.exe` into a fresh temporary path with spaces and Thai text. It launches twice with `--portable` and redirected input, checks the catalog and clean shutdown, and cleans up its own copy. Never smoke-test the executable against an existing data directory.

## Caching and diagnostics

- SHA-256 keys include file names and contents under src, migrations, tests, examples, benches and .cargo, plus manifests, lockfile, toolchain overrides, lint and harness inputs. Validation adds compiler, Cargo and environment information. Release tracks production inputs and the executable digest. Documentation changes alone never request release. A cold full cache still requires checks at Stop.
- Only successful stages are reused. A changed file during validation invalidates that run. Automatic and manual gates share a Windows file lock, two build jobs and two Rust test threads. Child commands inherit a recursion marker. Timeouts range from 40 to 300 seconds per Cargo stage, plus 12 seconds per smoke launch. Retry manually after contention or a cold build timeout.
- Local state is ignored by Git. Treat notes and compiler errors as private. Keep secrets out of notes. To reset a stale cache with all gates idle, rename only `.termfi-harness/passed.json`. For a corrupt session file, preserve it for inspection and start a new session. Confirm PATH, checkout, lockfile and available offline crates before retrying.
- To disable an individual hook, toggle it in `/hooks`. For a session without hooks use `codex --disable hooks` if local policy permits. Run the manual gates when hooks are unavailable. Never bypass project trust. Re-review changed definitions.
- The five repository skills are under [.agents/skills](../.agents/skills). Select `$termfi-audio`, `$termfi-ui`, `$termfi-test`, `$termfi-profile` or `$termfi-release` for focused workflows. See [testing](TESTING.md) for physical gates.

## Verification record, 2026-12-12

TF-02.2 engineering support on stable `x86_64-pc-windows-msvc`. Rust 1.100.1 (20ddd0171), Cargo 1.100.1 (3acc79c0c), Windows SDK 10.0.26100.0, MSVC 19.52.37025.0 toolset with linker 14.52.37025.0, Python 3.15.1 and Codex CLI 0.174.0. The x64 PE reports linker 14.52.

The [manifest](../Cargo.toml) records direct feature choices, including Ratatui 0.30.2 with only `crossterm_0_29` requested, rusqlite 0.43.0 with `bundled,backup` and the six Win32 feature groups. Test-only additions are Symphonia 0.6.1 with defaults off and `wav,pcm`, Lofty 0.26.0 and rtrb 0.4.1 with defaults. The normal dependency tree excludes all three.

| Evidence | Observed result |
|---|---|
| Codex app server, ephemeral read-only thread with loopback response fixture | All five project hooks enabled and trusted. SessionStart supplied context. PreToolUse permitted two discovery calls and denied a literal Git policy probe. PostToolUse completed for both successful calls. Stop completed and manual compaction saved all six checkpoint fields. |
| Hook failure drill, direct JSON input in an isolated Rust project | Unclosed delimiter reported with location, three blocking Stop replies, warning on the fourth, then fast checks passed after correction. Unchanged PostToolUse skipped work. |
| Local checks | Five skills validated and discovered, eight Python tests passed. Formatting, all-target check, Clippy with warnings denied and both locked test invocations passed. 51 binary, 5 audio contract and 10 portable CLI tests passed per run. |
| Attached console | Explicit success marker for both starting modes after drop, error, caught panic and partial setup. |
| Release | Optimized build passed. Temporary portable copy initialized and reopened its local catalog cleanly. No physical playback or clean VM qualification. |

The standalone app server lacked the shell provisioning helper for a separate Get-Location probe. Successful PostToolUse observations used read-only discovery. Unrelated plugin hooks requiring review were left unchanged.

- Cargo.lock SHA-256 `f39c58cf2783b6af12b5323a18248fa78d2168fde9fe433bc41eb38f818983b8`
- termfi.exe SHA-256 `6992fdb7afdbc1f5ca75fcefbe7b515fa6e603a6bd0fb7aec2a3cea65e2e47c6`
