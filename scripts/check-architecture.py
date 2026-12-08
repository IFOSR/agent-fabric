#!/usr/bin/env python3
"""Check dependency direction without loading business data or starting services."""
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
errors = []


def without_test_items(text: str) -> str:
    """Drop `#[cfg(test)]` items so test fixtures cannot hide domain coupling."""
    out = []
    index = 0
    marker = '#[cfg(test)]'
    while True:
        hit = text.find(marker, index)
        if hit < 0:
            out.append(text[index:])
            break
        out.append(text[index:hit])
        cursor = hit + len(marker)
        brace = text.find('{', cursor)
        if brace < 0:
            index = cursor
            continue
        semicolon = text.find(';', cursor)
        if semicolon >= 0 and semicolon < brace:
            index = semicolon + 1
            continue
        depth = 0
        while cursor < len(text):
            char = text[cursor]
            if char == '{':
                depth += 1
            elif char == '}':
                depth -= 1
                if depth == 0:
                    cursor += 1
                    break
            cursor += 1
        index = cursor
    return ''.join(out)
# Binary entry points and the deployment assembler are allowed to name the
# repository layout; the runtime and its services are not.
DOMAIN_FREE_EXEMPT = {
    'rust/src/main.rs',
    'rust/src/composition.rs',
    'rust/src/scaffold.rs',
    'rust/src/deployment.rs',
}
for path in (ROOT / 'rust/src').rglob('*.rs'):
    rel = path.relative_to(ROOT).as_posix()
    text = path.read_text()
    if rel.endswith('_tests.rs') or '/tests/' in rel:
        continue
    if '/verticals/' not in rel and rel not in DOMAIN_FREE_EXEMPT:
        production = without_test_items(text)
        for literal in ('"packages/', '"scenarios/', 'packages/', 'scenarios/'):
            if literal.startswith('"'):
                flagged = literal in production and 'join("packages")' not in production
            else:
                continue
        if '"packages/' in production or '"scenarios/' in production:
            errors.append(f'{rel}: core source must not embed domain asset paths outside composition')
    if '/verticals/' not in rel and not rel.endswith('/composition.rs'):
        if re.search(r'(?:crate::|super::|use\s+)verticals::', text):
            errors.append(f'{rel}: core must call the adapter contract, not a concrete vertical')
    if '/verticals/' in rel:
        if re.search(r'crate::(?:db|runtime|real|auth|store)::', text):
            errors.append(f'{rel}: adapter must not access runtime state or persistence directly')
for path in (ROOT / 'apps/workbench/src').rglob('*'):
    if path.suffix not in ('.ts', '.tsx'):
        continue
    rel = path.relative_to(ROOT).as_posix()
    if '/verticals/' not in rel and re.search(r"(?:from|import)\s*['\"][^'\"]*verticals/", path.read_text()):
        errors.append(f'{rel}: shared UI must use @af/domain-adapter')
if errors:
    raise SystemExit('\n'.join(errors))
print('Architecture boundaries passed: core → contract ← adapter; composition selects implementation.')
