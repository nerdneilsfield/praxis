"""Run via runpy inside Praxis. Read only explicit child IDs or this worker."""
import asyncio
from contextlib import aclosing
from statistics import median


def total(rows, field):
    values = [row.get(field) for row in rows]
    if values and None not in values:
        return sum(values)
    return None


def summarize(turn, samples, tools, status):
    inputs = total(samples, 'input_tokens')
    cached = total(samples, 'cached_input_tokens')
    latency = [s['first_token_ms'] for s in samples if s.get('first_token_ms') is not None]
    times = [s['at'] for s in samples if s.get('at') is not None]
    return dict(turn=turn, status=status, requests=len(samples), input=inputs, cached=cached,
                uncached=inputs - cached if None not in (inputs, cached) else None,
                output=total(samples, 'output_tokens'), usd=total(samples, 'cost_usd'),
                first_input=samples[0].get('input_tokens') if samples else None,
                first_cached=samples[0].get('cached_input_tokens') if samples else None,
                ttft_n=len(latency), ttft_median_ms=median(latency) if latency else None,
                span_ms=times[-1] - times[0] if len(times) == len(samples) > 1 else None,
                tools=len(tools), tool_ms=total(tools, 'duration_ms'))


async def measure(praxis, turns, *, through, child_id=None):
    """through is an inclusive committed event sequence, fixed for repeatability."""
    agent = praxis.self
    if child_id is not None:
        children = {a.id: a for a in await praxis.agents()}
        agent = children[child_id]
    samples = {t: [] for t in turns}
    tools = {t: [] for t in turns}
    states = {}
    async with asyncio.timeout(30), aclosing(agent.events()) as events:
        async for event in events:
            if event.seq > through:
                raise ValueError('missing cutoff event')
            t = event.turn_id
            if t in samples:
                if event.kind == 'turn_started':
                    states[t] = 'partial'
                elif event.kind in ('turn_finished', 'turn_failed', 'turn_cancelled'):
                    states[t] = event.kind
                elif event.kind == 'model_usage':
                    samples[t].append(event.payload)
                elif event.kind == 'execution_finished':
                    tools[t].append({'duration_ms': event.payload.get('duration_ms')})
            if event.seq == through:
                return [summarize(t, samples[t], tools[t], states[t]) for t in samples]
    raise ValueError('stream ended before cutoff')


def paired(runs, checks):
    """Join independent checks by run_id. Each task has one fresh and one reuse run.

    elapsed_ms is measured end to end by the caller, never inferred from span_ms.
    Deltas are reuse minus fresh. Per-pass totals include failed attempts.
    """
    from math import isfinite

    verdicts = {}
    for check in checks:
        key = check['run_id']
        if key in verdicts or not all(isinstance(check[k], bool) for k in ('tests_passed', 'regression')):
            raise ValueError(f'invalid or duplicate independent check: {key}')
        verdicts[key] = check['tests_passed'] and not check['regression']

    arms = ('fresh', 'reuse')
    metrics = ('usd', 'elapsed_ms', 'input', 'cached', 'output')
    tasks = {}
    for row in runs:
        task, arm, key = row['task'], row['arm'], row['run_id']
        pair = tasks.setdefault(task, {})
        if not task or not key or arm not in arms or arm in pair or key not in verdicts:
            raise ValueError(f'invalid, duplicate or unchecked run: {key}')
        if row['status'] not in ('turn_finished', 'turn_failed', 'turn_cancelled'):
            raise ValueError(f'incomplete run: {key}')
        for field in metrics:
            value = row[field]
            if type(value) not in (int, float) or not isfinite(value) or value < 0:
                raise ValueError(f'invalid {field}: {key}')
        if row['cached'] > row['input']:
            raise ValueError(f'cached input exceeds input: {key}')
        passed = verdicts.pop(key) and row['status'] == 'turn_finished'
        pair[arm] = dict(row, passed=passed)
    if verdicts or not tasks:
        raise ValueError('unmatched checks or empty sample')

    outcomes = dict(both=0, fresh_only=0, reuse_only=0, neither=0)
    differences = []
    for task, pair in tasks.items():
        if pair.keys() != set(arms):
            raise ValueError(f'unpaired task: {task}')
        fresh, reuse = pair['fresh'], pair['reuse']
        for field in ('baseline', 'model', 'effort', 'toolset', 'permissions', 'budget'):
            if fresh[field] in (None, '') or fresh[field] != reuse[field]:
                raise ValueError(f'unmatched {field}: {task}')
        if fresh['passed'] and reuse['passed']:
            outcomes['both'] += 1
            differences.append({k: reuse[k] - fresh[k] for k in metrics})
        elif fresh['passed']:
            outcomes['fresh_only'] += 1
        elif reuse['passed']:
            outcomes['reuse_only'] += 1
        else:
            outcomes['neither'] += 1

    result = {'pairs': len(tasks), 'outcomes': outcomes}
    for arm in arms:
        rows = [pair[arm] for pair in tasks.values()]
        passed = sum(r['passed'] for r in rows)
        stats = {'passed': passed}
        for k in metrics:
            stats[k] = total(rows, k)
            stats[k + '_per_pass'] = stats[k] / passed if passed else None
        stats['uncached'] = stats['input'] - stats['cached']
        stats['cache_share'] = stats['cached'] / stats['input'] if stats['input'] else None
        result[arm] = stats
    result['both_pass_mean_delta'] = {
        k: total(differences, k) / len(differences) if differences else None for k in metrics
    }
    return result


def dry_sample():
    runs, checks = [], []
    for task, arm, usd, ms in [('A', 'fresh', 2, 80), ('A', 'reuse', 1, 60),
                               ('B', 'fresh', 3, 90), ('B', 'reuse', 1, 50)]:
        key = task + arm
        runs.append(dict(task=task, arm=arm, run_id=key, baseline='fixture', model='fake',
                         toolset=['offline'], effort='low', permissions='read-only',
                         input=100, cached=80 if arm == 'reuse' else 30, output=10,
                         tools=1 if arm == 'reuse' else 2, budget=10, status='turn_finished', usd=usd, elapsed_ms=ms))
        checks.append(dict(run_id=key, tests_passed=True, regression=key == 'Breuse'))
    return dict(runs=runs, checks=checks)


if __name__ == '__main__':
    import argparse
    import json
    from pathlib import Path

    parser = argparse.ArgumentParser(description='Offline paired evaluation. Deltas = reuse minus fresh.')
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--input', type=Path, help='JSON with runs and checks as in --dry-run')
    source.add_argument('--dry-run', action='store_true', help='emit synthetic input and statistics')
    args = parser.parse_args()
    data = dry_sample() if args.dry_run else json.loads(args.input.read_text(encoding='utf-8'))
    try:
        report = paired(**data)
    except (KeyError, ValueError, TypeError) as error:
        parser.error(str(error))
    if args.dry_run:
        report = dict(synthetic=True, actual_spend_usd=0, example=data, statistics=report)
    print(json.dumps(report, indent=2, allow_nan=False))
