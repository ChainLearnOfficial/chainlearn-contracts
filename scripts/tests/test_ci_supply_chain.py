#!/usr/bin/env python3
"""Unit tests verifying CI supply-chain hardening (#773)."""
import re
import unittest
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = [
    REPO_ROOT / ".github" / "workflows" / "ci.yml",
    REPO_ROOT / ".github" / "workflows" / "deploy.yml",
]


class TestCiSupplyChain(unittest.TestCase):
    def test_all_uses_pinned_to_40_char_sha_with_comment(self):
        pattern = re.compile(r"uses:\s+([^@\s]+)@([0-9a-f]{40})\s+#\s+\S+")
        for wf in WORKFLOWS:
            raw = wf.read_text(encoding="utf-8")
            uses_lines = [line.strip() for line in raw.splitlines() if re.match(r"^\s*-?\s*uses:\s+", line)]
            self.assertGreater(len(uses_lines), 0, f"{wf.name} should have at least one uses: line")
            for line in uses_lines:
                self.assertRegex(
                    line,
                    pattern,
                    f"{wf.name} has unpinned or uncommented action: {line}",
                )

    def test_explicit_least_privilege_permissions(self):
        for wf in WORKFLOWS:
            data = yaml.safe_load(wf.read_text(encoding="utf-8"))
            perms = data.get("permissions")
            self.assertIsInstance(perms, dict, f"{wf.name} must define top-level permissions")
            self.assertEqual(perms.get("contents"), "read", f"{wf.name} must restrict contents to read")

    def test_weekly_schedule_and_pinned_cargo_audit(self):
        ci_raw = WORKFLOWS[0].read_text(encoding="utf-8")
        ci = yaml.safe_load(ci_raw)
        # Note: PyYAML parses unquoted 'on' key as boolean True
        on_cfg = ci.get("on") or ci.get(True)
        self.assertIsInstance(on_cfg, dict)
        self.assertIn("schedule", on_cfg, "ci.yml must include a schedule trigger")
        self.assertGreaterEqual(len(on_cfg["schedule"]), 1)
        self.assertIn("cron", on_cfg["schedule"][0])
        self.assertIn("cargo install --locked cargo-audit --version", ci_raw)
        self.assertIn("security-audit", ci["jobs"])


if __name__ == "__main__":
    unittest.main(verbosity=2)
