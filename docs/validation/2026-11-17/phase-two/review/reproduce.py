"""Run review regressions against the phase_two_tests helpers, then restore real.rs.
Only temporary test wiring is added. No production server or database is used.
"""
from pathlib import Path
import subprocess
import sys

here = Path(__file__).resolve().parent
root = next(p for p in here.parents if (p / 'rust/src/real.rs').exists())
source = root / 'rust/src/real.rs'
original = source.read_bytes()
text = original.decode()
assert 'mod phase_two_tests {' in text
assert text.rstrip().endswith('}')
marker = '\n    include!(r#"' + str(here / 'probes.rs') + '"#);\n'
assert marker not in text
position = text.rfind('\n}')
modified = (text[:position] + marker + text[position:]).encode()
try:
    source.write_bytes(modified)
    result = subprocess.run([
        'cargo', 'test', '--manifest-path', 'rust/Cargo.toml', '--bin',
        'af-server', 'review_probe_', '--', '--nocapture'
    ], cwd=root)
finally:
    # Avoid silently discarding concurrent edits to the shared workspace.
    current = source.read_bytes()
    if current == modified:
        source.write_bytes(original)
    else:
        current_text = current.decode()
        if marker in current_text:
            source.write_text(current_text.replace(marker, '', 1))
        print('Concurrent edits detected; removed only review test wiring.', file=sys.stderr)
sys.exit(result.returncode)
