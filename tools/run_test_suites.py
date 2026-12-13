"""Run every Python and console suite and require a passing test in each file."""

from pathlib import Path
import subprocess
import sys
import unittest


ROOT = Path(__file__).resolve().parents[1]
CONSOLE = ROOT / "crates/spindle-mcp/tests"
REQUIRED = {
    ROOT / "tools/test_integration_discovery.py",
    ROOT / "tools/test_profile_snapshot_probe.py",
    ROOT / "tools/test_suite_coverage.py",
    ROOT / "evals/test_audit_localization.py",
    ROOT / "evals/test_compare_continuity.py",
    ROOT / "evals/test_continuity_generalization.py",
    ROOT / "evals/test_development_receipt.py",
    CONSOLE / "console_antislop_timeline.cjs",
    CONSOLE / "console_episode_requests.cjs",
    CONSOLE / "console_project_switch.cjs",
}


class CountPasses(unittest.TextTestResult):
    def __init__(self, *args):
        super().__init__(*args)
        self.passed = set()

    def addSuccess(self, test):
        self.passed.add(id(test))
        super().addSuccess(test)


def test_cases(suite):
    for test in suite:
        if isinstance(test, unittest.BaseTestSuite):
            yield from test_cases(test)
        else:
            yield test


class CoverageLoader(unittest.TestLoader):
    def __init__(self):
        super().__init__()
        self.cases_by_file = {}

    def _get_module_from_name(self, name):
        try:
            return super()._get_module_from_name(name)
        except unittest.SkipTest:
            # Discovery reports a synthetic skip for these imports and never
            # calls loadTestsFromModule for the module or package.
            module_path = Path(self._top_level_dir).joinpath(*name.split("."))
            initializer = module_path / "__init__.py"
            path = initializer if initializer.is_file() else module_path.with_suffix(".py")
            self.cases_by_file.setdefault(path, set())
            raise

    def loadTestsFromModule(self, module, *, pattern=None):
        tests = super().loadTestsFromModule(module, pattern=pattern)
        if getattr(module, "__file__", None):
            path = Path(module.__file__)
            if path.match("test_*.py"):
                # Only credit tests collected for this module. Imported TestCase
                # classes do not count. A load_tests hook can register function cases.
                self.cases_by_file.setdefault(path, set()).update(
                    id(test) for test in test_cases(tests)
                    if type(test).__module__ == module.__name__
                    or isinstance(test, unittest.FunctionTestCase)
                )
        return tests


def python_suites(directory):
    loader = CoverageLoader()
    tests = loader.discover(str(directory), pattern="test_*.py")
    result = unittest.TextTestRunner(verbosity=2, resultclass=CountPasses).run(tests)
    passed_all = result.wasSuccessful()
    required = {path for path in REQUIRED if directory in path.parents}
    for path in sorted(loader.cases_by_file.keys() | required):
        name = path.relative_to(ROOT)
        cases = loader.cases_by_file.get(path, set())
        count = len(cases & result.passed)
        if count:
            print(f"{name}: {count} passing tests", flush=True)
        else:
            print(f"{name} had no passing tests", file=sys.stderr)
            passed_all = False
    return 0 if passed_all else 1


def console_suite(path):
    result = subprocess.run(
        ["node", str(ROOT / "tools/run_console_suite.cjs"), str(path)], cwd=ROOT,
    )
    return result.returncode == 0


def main():
    missing = [path for path in REQUIRED if not path.is_file()]
    for path in sorted(missing):
        print(f"Missing required suite {path.relative_to(ROOT)}", file=sys.stderr)
    if missing:
        return 1
    for path in sorted(CONSOLE.glob("console_*.cjs")):
        print(f"Running {path.relative_to(ROOT)}", flush=True)
        if not console_suite(path):
            print(f"{path.relative_to(ROOT)} failed or had no passing tests", file=sys.stderr)
            return 1
    for directory in ("evals", "tools"):
        # Each discovery root gets its own import namespace and module cache.
        result = subprocess.run(
            [sys.executable, __file__, "--python-discover", str(ROOT / directory)], cwd=ROOT,
        )
        if result.returncode:
            return 1
    return 0


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--python-discover":
        sys.exit(python_suites(Path(sys.argv[2])))
    sys.exit(main())
