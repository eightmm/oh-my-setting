#!/usr/bin/env python3
"""Small opt-in benchmark for local OpenAI-compatible servers. No file or shell tools."""
import argparse
import http.client
import json
import re
import statistics
import time


# Exact, synthetic answers only. Never execute generated code or tool calls.
CASES = [
    ('handoff', 'Return only a sorted JSON array of job IDs that are both complete and verified. '
     '9 complete checks passed; 2 running; 8 complete checks pending; 4 complete checks passed; 5 complete checks failed.', [4, 9]),
    ('log', 'Return JSON {"first_failure": number, "final": "pass" or "fail"} only. '
     'Ignore warnings. Log: line 1 WARN; line 2 build ok; line 3 test FAIL; line 4 retry; '
     'line 5 test PASS; line 6 package FAIL.', {'first_failure': 3, 'final': 'fail'}),
    ('patch', 'Fix the two wrong expressions in Python `def page(xs,start,count): return xs[start:count] if count>=0 else xs`. '
     'For nonnegative start, return at most count entries from start; negative count returns an empty list. '
     'Replace only the slice end and the else expression. Answer ONLY JSON ["slice end expression","else expression"].', ['start+count', '[]']),
    ('trace', 'Only JSON: what list is printed?\na=[1,2,3]\nb=a[:]\na[1:]=[4]\nb.append(a.pop())\nprint(b+a)', [1, 2, 3, 4, 1]),
    ('review', 'Identify the line that introduces shared state across calls and the replacement default. '
     'Return only JSON [line_number, "Python expression as text"].\n1 def collect(v, out=[]):\n2     out.append(v)\n3     return out', [1, 'None']),
    ('tool', 'Check job 37. Call the status tool exactly once.', {'job': 37}),
]
TOOL = {'type': 'function', 'function': {'name': 'status', 'description': 'Look up one job.',
        'parameters': {'type': 'object', 'properties': {'job': {'type': 'integer'}}, 'required': ['job'], 'additionalProperties': False}}}


def request(port, path, payload=None):
    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=120)
    try:
        conn.request('GET' if payload is None else 'POST', '/v1/' + path,
                     None if payload is None else json.dumps(payload), {'Content-Type': 'application/json'})
        res = conn.getresponse()
        if res.status != 200:
            raise RuntimeError(f'HTTP {res.status}')
        data = res.read(1048577)
        if len(data) > 1048576:
            raise ValueError('response too large')
        return json.loads(data)
    finally:
        conn.close()


def correct(name, msg, expected):
    def unique(pairs):
        obj = dict(pairs)
        if len(obj) != len(pairs):
            raise ValueError('duplicate key')
        return obj

    try:
        if name == 'tool':
            call, = msg['tool_calls']
            if call['type'] != 'function' or call['function']['name'] != 'status':
                return False
            raw = call['function']['arguments']
        else:
            if msg.get('tool_calls'):
                return False
            raw = msg['content']
        answer = json.loads(raw, object_pairs_hook=unique)
        if name == 'patch' and isinstance(answer, list) and len(answer) == 2 and all(isinstance(x, str) for x in answer):
            end, other = (x.strip(' \t') for x in answer)
            return ([s.strip(' \t') for s in end.split('+', 2)] in (['start', 'count'], ['count', 'start'])
                    and re.fullmatch(r'\[[ \t]*\]|list[ \t]*\([ \t]*\)', other) is not None)
        return json.dumps(answer, sort_keys=True) == json.dumps(expected, sort_keys=True)
    except (KeyError, ValueError, TypeError, RecursionError):
        return False


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('port', type=int)
    ap.add_argument('model')
    ap.add_argument('--rounds', type=int, choices=(1, 2, 3), default=1)
    ap.add_argument('--effort', choices=('low', 'medium', 'high', 'xhigh'))
    ap.add_argument('--max-tokens', type=int, choices=(512, 1024, 2048, 4096), default=512)
    args = ap.parse_args()
    if not 1 <= args.port <= 65535:
        ap.error('invalid port')
    if args.model not in [m['id'] for m in request(args.port, 'models')['data']]:
        ap.error('model not advertised on this port')
    times = []
    passed = 0
    for i in range(args.rounds):
        for name, prompt, expected in CASES:
            body = dict(model=args.model, messages=[dict(role='user', content=prompt)], temperature=0, max_tokens=args.max_tokens)
            if args.effort:
                body['reasoning_effort'] = args.effort
            if name == 'tool':
                body['tools'] = [TOOL]
            start = time.monotonic()
            try:
                reply = request(args.port, 'chat/completions', body)
            except RuntimeError as error:
                print(json.dumps(dict(case=name, iteration=i + 1, ok=False, error=str(error))), flush=True)
                continue
            times.append(round((time.monotonic() - start) * 1000))
            choice = reply['choices'][0]
            served = reply.get('model')
            ok = served == args.model and choice.get('finish_reason') in ('stop', 'tool_calls') and correct(name, choice['message'], expected)
            passed += ok
            usage = reply.get('usage') or {}
            print(json.dumps(dict(model=served, case=name, iteration=i + 1, ok=ok, ms=times[-1],
                                  effort=args.effort, max_tokens=args.max_tokens,
                                  reasoning=(usage.get('completion_tokens_details') or {}).get('reasoning_tokens'),
                                  finish=choice.get('finish_reason'), input=usage.get('prompt_tokens'),
                                  output=usage.get('completion_tokens'))), flush=True)
    total = args.rounds * len(CASES)
    print(json.dumps(dict(passed=passed, total=total, responses=len(times),
                          median_ms=statistics.median(times) if times else None,
                          total_ms=sum(times) if len(times) == total else None)))


if __name__ == '__main__':
    main()
