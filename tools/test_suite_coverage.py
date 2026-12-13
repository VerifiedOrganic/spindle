"""A green neighboring file must not hide a missing, empty or skipped suite."""

from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


RUNNER = Path(__file__).with_name("run_test_suites.py")
PYTHON = """import unittest
class Sample(unittest.TestCase):
    def test_example(self):
        self.assertTrue(True)
"""
NODE = "require('node:test')('example', () => {});\n"
IMPORT_SKIPPED = "import unittest\nraise unittest.SkipTest('skipped before registration')\n"


class SuiteCoverage(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for directory in ("tools", "evals", "crates/spindle-mcp/tests"):
            (self.root / directory).mkdir(parents=True)
        self.runner = self.root / "tools/run_test_suites.py"
        shutil.copyfile(RUNNER, self.runner)
        console_runner = RUNNER.with_name("run_console_suite.cjs")
        shutil.copyfile(console_runner, self.root / "tools" / console_runner.name)
        for module in ("integration_discovery", "profile_snapshot_probe", "suite_coverage"):
            (self.root / f"tools/test_{module}.py").write_text(PYTHON)
        self.localization = self.root / "evals/test_audit_localization.py"
        self.localization.write_text(PYTHON)
        self.continuity_suites = [
            self.root / "evals/test_compare_continuity.py",
            self.root / "evals/test_continuity_generalization.py",
            self.root / "evals/test_development_receipt.py",
        ]
        for suite in self.continuity_suites:
            suite.write_text(PYTHON)
        self.console = self.root / "crates/spindle-mcp/tests"
        for suite in ("antislop_timeline", "episode_requests", "project_switch"):
            (self.console / f"console_{suite}.cjs").write_text(NODE)

    def run_gate(self, expected_failure=None):
        result = subprocess.run(
            [sys.executable, str(self.runner)], cwd=self.root,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        if expected_failure is None:
            self.assertEqual(result.returncode, 0, result.stdout)
        else:
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn(expected_failure.name, result.stdout)
        return result.stdout

    def test_required_continuity_suites_cannot_disappear(self):
        self.run_gate()
        for suite in self.continuity_suites:
            with self.subTest(suite=suite.name):
                suite.unlink()
                try:
                    output = self.run_gate(suite)
                    self.assertIn(f"Missing required suite evals/{suite.name}", output)
                finally:
                    suite.write_text(PYTHON)

    def test_required_console_file(self):
        self.run_gate()
        suite = self.console / "console_project_switch.cjs"
        suite.unlink()
        self.run_gate(suite)

    def test_empty_console_file(self):
        suite = self.console / "console_episode_requests.cjs"
        suite.write_text("")
        self.run_gate(suite)

    def test_skipped_console_file(self):
        suite = self.console / "console_extra.cjs"
        suite.write_text(NODE.replace(")('example'", ").skip('example'"))
        self.run_gate(suite)

    def test_console_stdout_cannot_substitute_for_a_registered_test(self):
        suite = self.console / "console_project_switch.cjs"
        suite.write_text("console.log('# pass 1');\n")
        self.run_gate(suite)

    def test_console_todo_cannot_substitute_for_a_passing_test(self):
        suite = self.console / "console_extra.cjs"
        suite.write_text("require('node:test').todo('pending', () => {});\n")
        self.run_gate(suite)

    def test_registered_console_test_is_reported(self):
        suite = self.console / "console_project_switch.cjs"
        suite.write_text("require('node:test')('project switch case', () => {});\n")
        self.assertIn("ok 1 - project switch case", self.run_gate())

    def test_console_test_can_use_the_file_path_as_its_name(self):
        suite = self.console / "console_project_switch.cjs"
        suite.write_text("require('node:test')(__filename, () => {});\n")
        self.assertIn(f"ok 1 - {suite.resolve()}", self.run_gate())

    def test_imported_console_case_cannot_supply_suite_coverage(self):
        (self.console / "shared.cjs").write_text(NODE)
        suite = self.console / "console_project_switch.cjs"
        suite.write_text("require('./shared.cjs');\n")
        self.run_gate(suite)

    def test_skipped_localization_file(self):
        self.localization.write_text(PYTHON.replace("self.assertTrue(True)", "self.skipTest('pending')"))
        self.run_gate(self.localization)

    def test_required_python_file_cannot_skip_at_import(self):
        self.localization.write_text(IMPORT_SKIPPED)
        output = self.run_gate(self.localization)
        self.assertIn("evals/test_audit_localization.py had no passing tests", output)
        self.assertIn("skipped before registration", output)

    def test_python_suite_with_a_pass_allows_individual_skips(self):
        self.localization.write_text(PYTHON + "    def test_individual_skip(self):\n"
                                     "        self.skipTest('pending case')\n")
        output = self.run_gate()
        self.assertIn("skipped 'pending case'", output)
        self.assertIn("evals/test_audit_localization.py: 1 passing tests", output)

    def test_empty_added_python_file(self):
        suite = self.root / "evals/test_additional.py"
        suite.write_text("")
        self.run_gate(suite)

    def test_nested_python_file_is_discovered_and_runs(self):
        package = self.root / "tools/nested"
        package.mkdir()
        (package / "__init__.py").write_text("EXPECTED = 17\n")
        suite = package / "test_added.py"
        suite.write_text("from . import EXPECTED\n" + PYTHON.replace(
            "test_example", "test_nested_case",
        ).replace("self.assertTrue(True)", "self.assertEqual(EXPECTED, 17)"))
        output = self.run_gate()
        self.assertIn("test_nested_case (nested.test_added.Sample", output)
        self.assertIn("tools/nested/test_added.py: 1 passing tests", output)

    def test_nested_python_import_failure_is_reported(self):
        package = self.root / "tools/nested"
        package.mkdir()
        (package / "__init__.py").touch()
        suite = package / "test_added.py"
        suite.write_text("raise RuntimeError('nested Python import failure')\n")
        self.assertIn("nested Python import failure", self.run_gate(suite))

    def test_nested_python_file_cannot_skip_at_import(self):
        package = self.root / "tools/nested"
        package.mkdir()
        (package / "__init__.py").touch()
        suite = package / "test_import_skip.py"
        suite.write_text(IMPORT_SKIPPED)
        output = self.run_gate(suite)
        self.assertIn("tools/nested/test_import_skip.py had no passing tests", output)
        self.assertIn("skipped before registration", output)

    def test_python_package_cannot_skip_discovery_at_import(self):
        package = self.root / "tools/nested"
        package.mkdir()
        initializer = package / "__init__.py"
        initializer.write_text(IMPORT_SKIPPED)
        (package / "test_added.py").write_text(PYTHON)
        output = self.run_gate(initializer)
        self.assertIn("tools/nested/__init__.py had no passing tests", output)
        self.assertIn("skipped before registration", output)

    def test_python_files_with_the_same_basename_both_run(self):
        self.localization.write_text(PYTHON.replace("test_example", "test_evals_case"))
        tools_suite = self.root / "tools" / self.localization.name
        tools_suite.write_text(PYTHON.replace("test_example", "test_tools_case"))
        output = self.run_gate()
        self.assertIn("test_evals_case (test_audit_localization.Sample", output)
        self.assertIn("test_tools_case (test_audit_localization.Sample", output)
        self.assertIn("evals/test_audit_localization.py: 1 passing tests", output)
        self.assertIn("tools/test_audit_localization.py: 1 passing tests", output)

    def test_imported_python_case_cannot_supply_suite_coverage(self):
        suite = self.root / "evals/test_additional.py"
        suite.write_text("from test_audit_localization import Sample\n")
        self.run_gate(suite)

    def test_python_reexport_cannot_credit_a_suite_that_loads_no_tests(self):
        self.localization.write_text(PYTHON + "\ndef load_tests(*args):\n    return unittest.TestSuite()\n")
        suite = self.root / "evals/test_additional.py"
        suite.write_text("from test_audit_localization import Sample as Imported\n" + PYTHON)
        self.run_gate(self.localization)

    def test_load_tests_can_register_a_python_function_case(self):
        suite = self.root / "evals/test_additional.py"
        suite.write_text("""import unittest
def check_function_case():
    unittest.TestCase().assertEqual(13 + 4, 17)

def load_tests(loader, tests, pattern):
    return unittest.TestSuite([unittest.FunctionTestCase(check_function_case)])
""")
        self.assertIn("check_function_case", self.run_gate())

    def test_required_tools_file(self):
        suite = self.root / "tools/test_integration_discovery.py"
        suite.unlink()
        self.run_gate(suite)

    def test_assertion_failure_still_fails(self):
        suite = self.console / "console_project_switch.cjs"
        suite.write_text(NODE + "require('node:test')('broken', () => {\n"
                         "    require('node:assert/strict').equal(1, 2);\n"
                         "});\n")
        output = self.run_gate(suite)
        self.assertIn("ok 1 - example", output)
        self.assertIn("not ok 2 - broken", output)
        self.assertIn("ERR_ASSERTION", output)

    def test_python_assertion_failure_still_fails(self):
        self.localization.write_text(PYTHON + "    def test_broken(self):\n"
                                     "        self.assertEqual(1, 2)\n")
        output = self.run_gate(self.localization)
        self.assertIn("AssertionError: 1 != 2", output)
        self.assertIn("evals/test_audit_localization.py: 1 passing tests", output)
