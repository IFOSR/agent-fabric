#!/usr/bin/env python3
"""Check dependency direction without loading business data or starting services."""
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
errors = []
for path in (ROOT / 'rust/src').rglob('*.rs'):
    rel = path.relative_to(ROOT).as_posix()
    text = path.read_text()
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
