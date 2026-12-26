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
