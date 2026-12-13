"""Keep the Make shortcut tied to the executable Cargo test suites."""

from pathlib import Path
import shlex
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[1]
SUPERVISOR = "sqlite_integration_tests::authoring_supervisor_integration_flow: test"
BINARY = ("cargo", "test", "--locked", "-p", "spindle-mcp", "--bin", "spindle-mcp",
          "sqlite_integration_tests::")
EXTERNAL = ("cargo", "test", "--locked", "-p", "spindle-core", "-p", "spindle-adapters",
            "--test", "*")


def output(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True)


class IntegrationDiscovery(unittest.TestCase):
    def test_make_runs_both_suites_without_filters(self):
        recipe = output("make", "--no-print-directory", "-n", "test-integration")
        self.assertCountEqual(
            [tuple(shlex.split(line)) for line in recipe.splitlines() if line.strip()],
            [BINARY, EXTERNAL],
        )

    def test_supervisor_is_selected_and_enabled(self):
        self.assert_selected_and_enabled(BINARY, SUPERVISOR)

    def test_external_suites_have_enabled_sentinels(self):
        self.assert_selected_and_enabled(
            EXTERNAL,
            "restore_scene_version_can_target_middle_and_latest_snapshots: test",
            "boolean_drift::boolean_mismatch_reports_violation: test",
        )

    def assert_selected_and_enabled(self, command, *sentinels):
        listing = output(*command, "--", "--list").splitlines()
        ignored = output(*command, "--", "--ignored", "--list").splitlines()
        for sentinel in sentinels:
            with self.subTest(sentinel=sentinel):
                self.assertIn(sentinel, listing)
                self.assertNotIn(sentinel, ignored)


if __name__ == "__main__":
    unittest.main()
