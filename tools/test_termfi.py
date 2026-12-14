"""Protocol and failure cases. No user files, endpoint or network required."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import termfi as h


def event(kind, **extra):
    return dict(hook_event_name=kind, session_id="test", turn_id="turn", cwd=str(h.ROOT), **extra)


class Policy(unittest.TestCase):
    def test_denials_and_read_only_commands(self):
        for cmd in [r"Remove-Item 'D:\Music\a.flac'", "git reset --hard",
                    "git -C . clean -fdx", "git restore .", "git checkout -- src/main.rs",
                    "git stash -u", "Set-Content .env X", "echo x > src/main.rs",
                    "python -c \"open('user.db', 'wb')\"", "sqlite3 library.sqlite3 'VACUUM'",
                    "termfi --portable --restore a --confirm-replace"]:
            with self.subTest(cmd=cmd):
                result = h.dispatch(event("PreToolUse", tool_name="Bash", tool_input={"command": cmd}))
                self.assertEqual(result["hookSpecificOutput"]["permissionDecision"], "deny")
        for cmd in ["git diff -- src", "cargo test --locked", "Get-Content src/main.rs"]:
            self.assertEqual(h.dispatch(event("PreToolUse", tool_name="Bash", tool_input={"command": cmd})), {})

    def test_patch_headers_only(self):
        def check(header):
            return h.dispatch(event("PreToolUse", tool_name="apply_patch", tool_input={
                "command": "*** Begin Patch\n*** " + header + "\n+// git reset --hard\n*** End Patch"}))
        for header in ["Delete File: README.md", "Add File: Cargo.toml",
                       "Update File: src/main.rs\n*** Move to: new.rs",
                       "Update File: library.sqlite3-wal", "Add File: .env.local",
                       "Update File: ../outside", "Update File: Music/a.wav"]:
            self.assertIn("hookSpecificOutput", check(header))
        self.assertEqual(check("Update File: src/main.rs"), {})

    def test_recursion_guard(self):
        p = subprocess.run([sys.executable, "-B", h.__file__], input=b'{"hook_event_name":"Stop"}',
                           env=dict(os.environ, TERMFI_HOOK_RUNNING="1"), timeout=6,
                           capture_output=True, check=True)
        self.assertEqual(json.loads(p.stdout), {})


class Lifecycle(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name).resolve()
        self.enterContext(patch.multiple(h, ROOT=root, STATE=root / "cache", EXE=root / "test.exe"))
        for folder in ("src/audio", "docs", "tests"):
            (root / folder).mkdir(parents=True)
        for name in ("ARCHITECTURE", "PROGRESS", "DECISIONS", "ROADMAP"):
            (root / f"docs/{name}.md").write_text(name)
        self.src = root / "src/main.rs"
        self.src.write_text("initial")
        self.run_cmd = self.enterContext(patch.object(h, "run", return_value="ok"))
        self.smoke = self.enterContext(patch.object(h, "smoke"))
        h.EXE.write_bytes(b"fixture")
        h.dispatch(event("SessionStart"))

    def commands(self):
        return [c.args[0] for c in self.run_cmd.call_args_list
                if c.args[0][1] not in ("-Vv", "-V")]

    def test_changes_during_validation_are_rejected(self):
        def race(args, seconds):
            if args[1] == "fmt":
                self.src.write_text("edited concurrently")
            return "ok"
        self.run_cmd.side_effect = race
        self.assertIn("Inputs changed", h.dispatch(event("Stop"))["reason"])
        self.assertNotIn("fmt", h.read(h.STATE / "passed.json"))

    def test_fast_gate_failure_and_fingerprint_recovery(self):
        self.src.write_text("first change")
        self.run_cmd.side_effect = RuntimeError("bad Rust")
        self.assertIn("bad Rust", str(h.dispatch(event("PostToolUse"))))
        self.run_cmd.side_effect = None
        self.src.write_text("fixed")
        self.assertIn("check passed", str(h.dispatch(event("PostToolUse"))))
        h.dispatch(event("Stop"))
        self.src.unlink()
        self.assertIn("check passed", str(h.dispatch(event("PostToolUse"))))

    def test_cache_release_selection_and_compaction(self):
        (h.ROOT / "docs/PROGRESS.md").write_text("pending")
        self.assertEqual(h.dispatch(event("PostToolUse")), {})
        h.dispatch(event("Stop"))
        self.smoke.assert_not_called()
        self.run_cmd.reset_mock()
        self.src.write_text("changed")
        self.assertIn("check passed", h.dispatch(event("PostToolUse"))["hookSpecificOutput"]["additionalContext"])
        self.assertEqual(len(self.commands()), 2)
        h.dispatch(event("PostToolUse"))
        h.dispatch(event("Stop"))
        self.assertEqual(len(self.commands()), len(h.STEPS))
        self.smoke.assert_called_once()
        h.dispatch(event("Stop"))
        self.assertEqual(len(self.commands()), len(h.STEPS))
        (h.STATE / "notes.md").write_text("blocked on review")
        h.dispatch(event("PreCompact"))
        self.assertIn("blocked on review", h.dispatch(event("SessionStart"))["hookSpecificOutput"]["additionalContext"])

    def test_failures_never_cached_and_continuations_bounded(self):
        self.run_cmd.side_effect = RuntimeError("compile failure")
        for n in range(5):
            result = h.dispatch(event("Stop", stop_hook_active=n > 0) | {"turn_id": str(n)})
            self.assertEqual(result.get("decision"), "block" if n < 3 else None)
            self.assertIn("compile failure", str(result))
        self.assertEqual(h.dispatch(event("Stop"))["decision"], "block")
        self.run_cmd.side_effect = None
        self.assertEqual(h.dispatch(event("Stop")), {})

    def test_callback_gate(self):
        path = h.ROOT / "src/audio/render.rs"
        for bad in ["String::new()", "v.lock()", "std::fs::read(path)", "log::info!()",
                    "rusqlite::Connection", "crate::ui::draw()", "sender.send(frame)"]:
            path.write_text(bad)
            with self.assertRaisesRegex(RuntimeError, "render.rs:1"):
                h.check_audio()
        path.unlink()
        self.src.write_text("changed")
        self.smoke.side_effect = RuntimeError("bad portable startup")
        self.assertIn("bad portable", h.dispatch(event("Stop"))["reason"])
        self.smoke.side_effect = None
        h.dispatch(event("Stop"))
        self.assertEqual(self.smoke.call_count, 2)


if __name__ == "__main__":
    unittest.main()
