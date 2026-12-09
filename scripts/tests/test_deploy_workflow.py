#!/usr/bin/env python3
"""Unit tests verifying deploy.yml concurrency and deployment record persistence (#774)."""
import re
import unittest
from pathlib import Path

import yaml

REPO_ROOT = Path(__file__).resolve().parents[2]
DEPLOY_YML = REPO_ROOT / ".github" / "workflows" / "deploy.yml"


class TestDeployWorkflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.raw = DEPLOY_YML.read_text(encoding="utf-8")
        cls.data = yaml.safe_load(cls.raw)

    def test_valid_yaml_structure(self):
        self.assertIsInstance(self.data, dict)
        self.assertIn("jobs", self.data)
        self.assertIn("deploy", self.data["jobs"])

    def test_concurrency_serializes_tag_deployments(self):
        conc = self.data.get("concurrency")
        self.assertIsInstance(conc, dict, "deploy.yml must define a top-level concurrency block")
        self.assertEqual(conc.get("group"), "deploy-${{ github.ref }}")
        self.assertIs(conc.get("cancel-in-progress"), False)

    def test_uploads_deployment_record_artifact_with_pinned_sha(self):
        steps = self.data["jobs"]["deploy"]["steps"]
        upload_steps = [
            s for s in steps if isinstance(s.get("uses"), str) and s["uses"].startswith("actions/upload-artifact@")
        ]
        self.assertEqual(len(upload_steps), 1, "expected exactly one actions/upload-artifact step")
        step = upload_steps[0]
        sha = step["uses"].split("@", 1)[1]
        self.assertRegex(sha, r"^[0-9a-f]{40}$", "upload-artifact must be pinned to a 40-char commit SHA")
        with_cfg = step.get("with", {})
        self.assertIn("deployments-", with_cfg.get("path", ""))
        self.assertEqual(with_cfg.get("if-no-files-found"), "error")

    def test_writes_addresses_to_github_step_summary(self):
        self.assertIn("GITHUB_STEP_SUMMARY", self.raw)
        self.assertIn("LEARN_TOKEN_ID", self.raw)
        self.assertIn("CREDENTIAL_NFT_ID", self.raw)
        self.assertIn("PROGRESS_TRACKER_ID", self.raw)


if __name__ == "__main__":
    unittest.main(verbosity=2)
