"""Read-only structural and arithmetic checks; not a semantic business review."""
import ast
import datetime
import json
import math
import operator
import pathlib
import sqlite3

OUT = pathlib.Path(__file__).resolve().parent
ROOT = OUT.parents[3]
TASK = 'task_dc70e68e407b'
db = sqlite3.connect(f'file:{ROOT / "var-rust/db/af.sqlite"}?mode=ro', uri=True)
db.row_factory = sqlite3.Row
progress = json.loads((OUT / 'diagnostic-progress.json').read_text())
assert progress['checks']['allRequiredNodesDone'], 'Current dependency chain not complete'
assert progress['checks']['standardCount'] == 97
assert not progress['checks']['mainAssignedBusinessNodes']
assert not progress['checks']['mainBusinessToolCalls']
assert all(r['hasAcceptanceRecord'] and not r['missingStandardIds']
           for r in progress['checks']['acceptanceCoverage'])
accepted = {r['nodeId']: r['resultId'] for r in progress['checks']['acceptanceCoverage']}
ops = {ast.Add: operator.add, ast.Sub: operator.sub, ast.Mult: operator.mul,
       ast.Div: operator.truediv, ast.Pow: operator.pow}


def calculate(node, values):
    if isinstance(node, ast.Expression):
        return calculate(node.body, values)
    if isinstance(node, ast.Constant) and isinstance(node.value, (int, float)):
        return node.value
    if isinstance(node, ast.Name):
        return values[node.id]
    if isinstance(node, ast.BinOp) and type(node.op) in ops:
        return ops[type(node.op)](calculate(node.left, values), calculate(node.right, values))
    if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.USub):
        return -calculate(node.operand, values)
    raise ValueError(ast.dump(node))


calculations, dependencies, chart_units, gaps = [], [], [], []
for node, result_id in accepted.items():
    row = db.execute('SELECT * FROM execution_results WHERE id=?', (result_id,)).fetchone()
    candidate = json.loads(row['frozen'])['candidate']
    for dep in candidate['dependencies']:
        assert accepted[dep['nodeId']] == dep['resultId'], (node, dep)
        dependencies.append({'node': node, 'dependency': dep['nodeId'], 'resultId': dep['resultId']})
    for response in candidate['standardResponses']:
        if response['status'] != 'met':
            gaps.append({'node': node, **response})
    for finding in candidate['findings']:
        for claim in finding['claims']:
            derivation = claim.get('derivation')
            if not derivation:
                continue
            values = {key: value['value'] for key, value in derivation['inputs'].items()}
            actual = calculate(ast.parse(derivation['expression'], mode='eval'), values)
            assert math.isclose(actual, claim['value'], rel_tol=1e-10, abs_tol=1e-6), claim['metric']
            calculations.append({'node': node, 'metric': claim['metric'], 'period': claim['period'],
                                 'expression': derivation['expression'], 'inputs': values,
                                 'recomputed': actual, 'frozenValue': claim['value'], 'passed': True})
    for chart in candidate['content'].get('charts', []):
        chart_units.append({'node': node, 'title': chart.get('title'), 'unit': chart.get('unit'),
                            'unitNote': chart.get('unitNote')})
delivery = db.execute("SELECT * FROM deliverables WHERE task_id=? AND status='READY' ORDER BY created_at DESC LIMIT 1", (TASK,)).fetchone()
assert delivery, 'No READY report'
refs = json.loads(delivery['result_refs'])
assert {r['nodeId']: r['resultId'] for r in refs} == accepted
report = {
    'capturedAt': datetime.datetime.now(datetime.timezone.utc).isoformat(),
    'taskId': TASK, 'revisionId': progress['task']['scenario_revision_id'],
    'deliverableId': delivery['id'], 'artifactVersionId': delivery['artifact_version_id'],
    'status': delivery['status'], 'userConfirmed': False,
    'checks': progress['checks'], 'acceptedResults': accepted,
    'currentFrozenDependencies': dependencies, 'arithmeticChecks': calculations,
    'chartMetadata': chart_units, 'nonMetResponses': gaps,
    'boundary': 'Structural and independent arithmetic verification of current frozen submissions; does not replace semantic review or prove completeness of external source material.'
}
(OUT / 'final-case-verification.json').write_text(json.dumps(report, ensure_ascii=False, indent=2) + '\n')
print(json.dumps({'modules': len(accepted), 'standards': 97, 'arithmeticChecks': len(calculations),
                  'charts': len(chart_units), 'deliverableId': delivery['id'], 'status': delivery['status']}))
