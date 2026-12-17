# Implementing TermFi

Take one ready product ID from [TASKS](docs/TASKS.md) at a time. Read its subsystem contract, prerequisites, [progress](docs/PROGRESS.md) and phase exit gate. The repository is a single Rust 2024 binary. Module paths in the plan can describe future work.

- Build and test on native Windows x64 MSVC with stable Rust. Introduce dependencies when their consumer lands. Commit the binary's Cargo.lock and record the exact compiler, SDK and crate features tested.
- Keep blocking work on its owning worker. The render callback may copy frames, fill silence and update bounded counters only. Review all callback callees, including destructors.
- Treat tags, images, configuration, paths and notifications as fallible inputs. Keep original file names lossless. Never write music files. Never drop user history to repair an index.
- Make changes through the normal application entry point. Exercise at least one failure case from the task. Hardware claims need the endpoint, driver, format and measurement procedure.
- Before handoff run `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`. Include the task ID, changed behavior, test output and remaining hardware gates. When adding a feature flag test its enabled and disabled builds.
- If evidence invalidates a dependency or feature, record the failing fixture, version, alternative and consequence in [DECISIONS](docs/DECISIONS.md) before expanding scope.

## Local Codex workflow

- Review the [Windows harness](docs/HARNESS.md) and trust only reviewed project hooks through `/hooks`. SessionStart loads the phase context. PreToolUse guards destructive operations. PostToolUse runs fast checks on source changes. Record decisions, blockers and next steps for PreCompact in the project docs or ignored `.termfi-harness/notes.md`.
- Stop runs full checks and adds portable verification for product changes. After three failed repair prompts report the unresolved failure. For manual verification use `python -B tools/termfi.py full` or `release`. Keep sandbox and approval policy intact. Disable individual hooks via `/hooks` if troubleshooting.
- Keep render helpers under `audio/render.rs` or `audio/render/`. No allocation, final heap drops, blocking locks, synchronous logging, DB, file, UI or scan calls on the callback. Review transitive callees. See [TESTING](docs/TESTING.md) for hardware gates and the limits of synthetic evidence.

## Git workflow

- Start with `git status --short --branch`. Preserve existing changes and identify which files belong to the task. Use `main` as the base and `codex/<task-id>-<summary>` for new task branches unless the user specifies another branch.
- After the required gates pass, stage the task's source, tests, documentation and lockfile changes by path. Keep unrelated edits, local catalogs, private media, credentials, build output and harness state out of the commit.
- Review with `git diff --cached --check` and `git diff --cached`. Make a local commit with the task ID and a short description. Report the branch, commit hash and any remaining changes at handoff.
- Use [first254899/termfi](https://github.com/first254899/termfi) as `origin`. The repository is public. Push or open a pull request when the user requests publishing. Open pull requests as drafts unless the user asks otherwise.
