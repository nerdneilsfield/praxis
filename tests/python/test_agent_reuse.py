"""Offline checks for paired fresh/reuse accounting."""
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / 'scripts' / 'agent-reuse.py'
api = runpy.run_path(str(SCRIPT))


class PairedCosts(unittest.TestCase):
    def test_dry_run_round_trip(self):
        cmd = [sys.executable, '-B', str(SCRIPT)]
        dry = json.loads(subprocess.check_output(cmd + ['--dry-run']))
        self.assertEqual(dry['actual_spend_usd'], 0)
        data = dry['example']
        data['checks'].reverse()
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'pairs.json'
            path.write_text(json.dumps(data), encoding='utf-8')
            result = json.loads(subprocess.check_output(cmd + ['--input', str(path)]))
        self.assertEqual(result, dry['statistics'])
        self.assertEqual(result['outcomes']['fresh_only'], 1)
        self.assertEqual(result['reuse']['usd_per_pass'], 2)
        self.assertEqual(result['reuse']['elapsed_ms_per_pass'], 110)
        self.assertEqual(result['both_pass_mean_delta'], {'usd': -1, 'elapsed_ms': -20,
                                                           'input': 0, 'cached': 50, 'output': 0})

        self.assertEqual(result['reuse']['cache_share'], .8)
        self.assertEqual(result['fresh']['uncached'], 140)

    def test_no_passes(self):
        data = api['dry_sample']()
        data['checks'][1]['tests_passed'] = False
        data['runs'][0]['status'] = 'turn_failed'
        result = api['paired'](**data)
        self.assertEqual(result['outcomes']['neither'], 1)
        self.assertIsNone(result['reuse']['usd_per_pass'])
        self.assertIsNone(result['both_pass_mean_delta']['usd'])

    def test_reject_unmatched_or_incomplete_evidence(self):
        for field, value in [('baseline', 'other'), ('toolset', []), ('effort', 'high'), ('cached', 110), ('permissions', 'full'), ('budget', 0), ('model', 'other'),
                             ('task', 'C'), ('arm', 'fresh'), ('run_id', 'Afresh'), ('usd', None),
                             ('elapsed_ms', -1), ('status', 'partial')]:
            with self.subTest(field=field):
                data = api['dry_sample']()
                data['runs'][1][field] = value
                with self.assertRaises(ValueError):
                    api['paired'](**data)
        data = api['dry_sample']()
        data['checks'].pop()
        with self.assertRaises(ValueError):
            api['paired'](**data)
