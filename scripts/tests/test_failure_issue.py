"""`scripts/failure-issue.sh`, run against a `gh` that records what it is asked."""

import json
import os
import re
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

from _scripts import ROOT, SCRIPTS

TITLE = "Scheduled run failing: Advisories"

GH = """#!/usr/bin/env bash
case "$*" in
  *state=open*) [ -n "$FAKE_ISSUES" ] || exit 1; printf '%s' "$FAKE_ISSUES" ;;
  *) printf '%s\\n' "$*" | tr '\\n' ' ' >>"$FAKE_LOG"; echo >>"$FAKE_LOG" ;;
esac
"""


class FailureIssue(unittest.TestCase):
    def report(self, result, issues):
        """The exit status and the writes sent to GitHub, one per line."""
        with tempfile.TemporaryDirectory() as folder:
            gh = Path(folder, "gh")
            gh.write_text(GH)
            gh.chmod(gh.stat().st_mode | stat.S_IXUSR)
            log = Path(folder, "log")
            log.touch()
            ran = subprocess.run(
                ["bash", str(SCRIPTS / "failure-issue.sh"), result],
                env={
                    **os.environ,
                    "PATH": f"{folder}:{os.environ['PATH']}",
                    "FAKE_ISSUES": "" if issues is None else json.dumps(issues),
                    "FAKE_LOG": str(log),
                    "GITHUB_WORKFLOW": "Advisories",
                    "GITHUB_SERVER_URL": "https://github.com",
                    "GITHUB_REPOSITORY": "o/r",
                    "GITHUB_RUN_ID": "7",
                },
                capture_output=True, text=True, check=False,
            )
            return ran.returncode, log.read_text().splitlines()

    def test_a_first_failure_opens_an_issue_naming_the_run(self):
        status, writes = self.report("failure", [{"number": 3, "title": "Another"}])
        self.assertEqual((status, len(writes)), (0, 1))
        self.assertTrue(writes[0].startswith(f"api repos/o/r/issues -f title={TITLE} "))
        self.assertIn("https://github.com/o/r/actions/runs/7", writes[0])

    def test_a_failure_while_the_issue_is_open_comments_on_it(self):
        status, writes = self.report("failure", [{"number": 4, "title": TITLE}])
        self.assertEqual((status, len(writes)), (0, 1))
        self.assertTrue(writes[0].startswith("api repos/o/r/issues/4/comments "))

    def test_a_pass_closes_the_open_issue(self):
        status, writes = self.report("success", [{"number": 4, "title": TITLE}])
        self.assertEqual((status, len(writes)), (0, 2))
        self.assertTrue(writes[1].startswith("api -X PATCH repos/o/r/issues/4 -f state=closed"))

    def test_a_pass_with_no_issue_open_writes_nothing(self):
        self.assertEqual(self.report("success", []), (0, []))

    def test_an_unreadable_list_fails_rather_than_open_a_second_issue(self):
        status, writes = self.report("failure", None)
        self.assertNotEqual(status, 0)
        self.assertEqual(writes, [])

    def test_every_scheduled_workflow_reports_every_one_of_its_jobs(self):
        scheduled = 0
        for path in sorted((ROOT / ".github" / "workflows").glob("*.yml")):
            text = path.read_text()
            if not re.search(r"^  schedule:", text, re.MULTILINE):
                continue
            scheduled += 1
            with self.subTest(workflow=path.name):
                jobs = re.findall(r"^  ([a-z0-9-]+):\s*$", text.split("\njobs:\n", 1)[1], re.MULTILINE)
                self.assertIn("report", jobs)
                report = text.split("\n  report:\n", 1)[1]
                self.assertIn("uses: ./.github/workflows/report.yml", report)
                self.assertIn("\n    if: always()\n", report)
                needs = re.search(r"^    needs: (.+)$", report, re.MULTILINE).group(1)
                self.assertEqual(set(re.findall(r"[a-z0-9-]+", needs)), set(jobs) - {"report"})
        self.assertTrue(scheduled)


if __name__ == "__main__":
    unittest.main()
