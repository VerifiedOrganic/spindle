"""Probe tests use fake stdio servers; no user database or model routes."""
import json
import os
import subprocess
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from profile_snapshot_probe import (
    ROOT, SNAPSHOTS, check_budget, check_unknown_profile_rejected, compact, measure, probe,
)


class ProbeTests(unittest.TestCase):
    def server(self, directory, body):
        path = Path(directory) / 'fake-server'
        path.write_text('#!/usr/bin/env python3\n' + body)
        path.chmod(0o700)
        return path

    def test_measure_uses_utf8_and_excludes_output_only_from_input(self):
        tool = dict(name='é', description='meaning', inputSchema={}, outputSchema={'description': 'x' * 5000})
        count, inputs, full = measure([tool])
        self.assertEqual(count, 1)
        self.assertEqual(inputs, len(compact([{k: tool[k] for k in ('name', 'description', 'inputSchema')}])))
        self.assertGreater(full - inputs, 5000)

    def test_readme_profile_counts_match_shipped_tools(self):
        profiles = json.loads((ROOT / 'tools/generated-profiles.json').read_text(encoding='utf-8'))
        readme = (ROOT / 'README.md').read_text(encoding='utf-8')
        section = readme.partition('| Profile | Tools | For |')[2].split('\n\n', 1)[0]
        rows = []
        for line in section.strip().splitlines()[1:]:
            name, count, _ = (cell.strip() for cell in line.strip('|').split('|'))
            rows.append((name.split('`')[1], int(count)))
        self.assertCountEqual(rows, [(p['name'], len(p['tools'])) for p in profiles])

    def test_documented_profile_measurements_match_snapshots(self):
        budgets = json.loads((ROOT / 'tools/profile-budgets.json').read_text(encoding='utf-8'))
        budget_profiles = set(budgets['compatibility']) - {'default'}
        snapshot_profiles = {
            path.stem for path in SNAPSHOTS.glob('*.json') if path.is_file()
        } - {'default', 'unknown-profile'}
        self.assertEqual(snapshot_profiles, budget_profiles, 'Named snapshot and compatibility budget inventories differ')

        documentation = (ROOT / 'docs/tool-profiles.md').read_text(encoding='utf-8')
        profile_section = documentation.partition('\n## Profiles\n')[2]
        table_lines = profile_section.strip().split('\n\n', 1)[0].splitlines()
        self.assertTrue(table_lines, 'Profiles table is missing')
        columns = [cell.strip() for cell in table_lines[0].strip().strip('|').split('|')]
        self.assertEqual(
            columns,
            ['Profile', 'Enabled work', 'Tools', 'Input bytes', 'Input tokens', 'Full bytes', 'Full tokens'],
            'Profiles table columns must match the measurement order',
        )

        rows = []
        for line in table_lines[2:]:
            profile, _, *numbers = (cell.strip() for cell in line.strip().strip('|').split('|'))
            rows.append((profile.strip('`'), tuple(int(value.replace(',', '')) for value in numbers)))

        self.assertCountEqual([profile for profile, _ in rows], snapshot_profiles)
        for profile, documented in rows:
            with self.subTest(profile=profile):
                snapshot = json.loads((SNAPSHOTS / f'{profile}.json').read_text(encoding='utf-8'))
                count, inputs, full = measure(snapshot['tools'])
                self.assertEqual(documented, (count, inputs, (inputs + 3) // 4, full, (full + 3) // 4))

    def test_budget_rejects_input_and_output_growth_independently(self):
        tool = dict(name='small', description='A useful operation.', inputSchema={})
        _, inputs, full = measure([tool])
        budget = dict(tools=1, input_bytes=inputs, full_bytes=full)
        check_budget([tool], budget)
        for field in ('description', 'outputSchema'):
            grown = dict(tool)
            grown[field] = 'x' * 5000
            with self.assertRaisesRegex(AssertionError, 'per-tool full bytes'):
                check_budget([grown], budget)
        with self.assertRaises(AssertionError):
            check_budget([tool, tool], budget)

    def test_isolated_environment_and_protocol(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = self.server(directory, '''import json, os, pathlib, sys
assert 'SPINDLE_HTTP_ADDR' not in os.environ
assert 'SPINDLE_AGENT_CONFIG' not in os.environ
assert os.environ['SPINDLE_TOOL_PROFILE'] == 'minimal'
assert pathlib.Path(os.environ['SPINDLE_CONFIG']).read_text() == ''
assert pathlib.Path(os.environ['SPINDLE_DATA_DIR']).resolve() == pathlib.Path.cwd().resolve()
for line in sys.stdin:
    msg = json.loads(line)
    if msg['method'] == 'initialize':
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': {}}), flush=True)
    elif msg['method'] == 'tools/list':
        print(json.dumps({'jsonrpc': '2.0', 'id': msg['id'], 'result': {'tools': []}}), flush=True)
''')
            with patch.dict(os.environ, {'SPINDLE_HTTP_ADDR': 'bad', 'SPINDLE_AGENT_CONFIG': 'bad'}):
                self.assertEqual(probe(binary, 'minimal'), {'tools': []})

    def test_stalled_child_is_killed_and_workspace_removed(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = self.server(directory, 'import time\ntime.sleep(60)\n')
            spawn = subprocess.Popen
            children = []
            workspaces = []

            def observe_spawn(*args, **kwargs):
                child = spawn(*args, **kwargs)
                children.append(child)
                workspaces.append(Path(kwargs['cwd']))
                return child

            with patch('profile_snapshot_probe.subprocess.Popen', side_effect=observe_spawn):
                with self.assertRaises(TimeoutError):
                    probe(binary, 'default', request_timeout=1)
            self.assertEqual(len(children), 1)
            self.assertIsNotNone(children[0].poll())
            self.assertFalse(workspaces[0].exists())

    def test_unknown_profile_guard_requires_rejection_before_data_access(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = self.server(directory, "import sys\nprint('unknown tool profile', file=sys.stderr)\nraise SystemExit(1)\n")
            check_unknown_profile_rejected(binary)
            binary = self.server(directory, 'raise SystemExit(0)\n')
            with self.assertRaises(AssertionError):
                check_unknown_profile_rejected(binary)

    def test_early_exit_fails_instead_of_hanging(self):
        with tempfile.TemporaryDirectory() as directory:
            binary = self.server(directory, 'raise SystemExit(1)\n')
            with self.assertRaises((RuntimeError, BrokenPipeError)):
                probe(binary, 'default')


if __name__ == '__main__':
    unittest.main()
