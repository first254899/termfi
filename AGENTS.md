# Implementing TermFi

## Goal and scope

TermFi is a single Rust 2024 binary. Start with `git status --short --branch`, identify staged and unstaged work, and preserve existing changes. Stay within the requested files and actions.

For product work, take one ready ID from [TASKS](docs/TASKS.md). Check its prerequisites, [progress](docs/PROGRESS.md), subsystem contract and phase exit gate. Verify planned paths against the checkout and trace affected callers and tests. For documentation or tooling, follow the requested scope.

## Product constraints

- Build and test on native Windows x64 MSVC with stable Rust. Add dependencies when their consumer lands and commit the binary's `Cargo.lock`. If evidence invalidates a dependency or feature, record the failing fixture, version, alternative and consequence in [DECISIONS](docs/DECISIONS.md) before expanding scope.
- Keep blocking work on its owning worker. Keep render helpers under `src/audio/render.rs` or `src/audio/render/`. The render callback may copy frames, fill silence and update bounded counters only. Prohibit allocations, final heap drops, blocking locks, synchronous logging and DB, file, UI or scan calls in the callback and its transitive callees, including destructors.
- Treat tags, images, configuration, paths and notifications as fallible inputs. Preserve original file names losslessly. Never write music files or drop user history to repair an index.

## Dual-agent sessions

Follow [DUAL_AGENT](docs/DUAL_AGENT.md) and [termfi-delegate](.agents/skills/termfi-delegate/SKILL.md) for model assignments and contract risk classification. Codex owns planning, architecture, review, acceptance and high-risk implementation, debugging and repair. Give Pi only isolated low-risk proposals. For a high-risk contract, limit Pi to a simple unit-test proposal via `--tests-only`. Review each proposal before applying it, verify the integrated diff locally and preserve Git state until a separately authorized handoff.

## Verification and handoff

- Exercise the normal application entry point and at least one failure case from the task. Test both builds when adding a feature flag. Hardware claims require the endpoint, driver, format and measurement procedure. Follow the hardware gates and limits of synthetic evidence in [TESTING](docs/TESTING.md).
- Before product handoff, run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`. Report the task ID, changed behavior, test output, remaining hardware gates and the exact compiler, SDK and crate features tested.
- Build with `cargo build --locked --release`. Use `python -B tools/termfi.py full` for manual full verification and `python -B tools/termfi.py release` for portable verification. See [HARNESS](docs/HARNESS.md) for the hook lifecycle and Stop gates. Trust only reviewed project hooks through `/hooks` and use it to disable individual hooks when troubleshooting. Keep sandbox and approval policy intact. Record decisions, blockers and next steps for PreCompact in project docs or ignored `.termfi-harness/notes.md`.

## Git

- Base new task branches on `main` and use `codex/<task-id>-<summary>` unless the user specifies otherwise.
- For product tasks and separately authorized dual-agent handoffs, stage the task's source, tests, documentation and lockfile changes by path after the required gates pass. Keep unrelated edits, local catalogs, private media, credentials, build output and harness state out of the commit.
- Review with `git diff --cached --check` and `git diff --cached`. Commit locally with the task ID and a short description. Report the branch, commit hash and remaining changes.
- Use the public [first254899/termfi](https://github.com/first254899/termfi) repository as `origin`. Push or open a pull request only when the user requests publishing. Open pull requests as drafts unless asked otherwise.

## If blocked

Try another approach within scope and keep the required gates in place. Report a blocker when no in-scope approach can advance the task. Follow the harness Stop repair limit and report any unresolved failure.
