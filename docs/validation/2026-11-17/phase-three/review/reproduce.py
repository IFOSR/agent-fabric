"""Run isolated review probes and restore temporary test wiring."""
from pathlib import Path
import subprocess
import sys

here = Path(__file__).resolve().parent
root = next(p for p in here.parents if (p / 'rust/src/real.rs').exists())
source = root / 'rust/src/real.rs'
original = source.read_bytes()
text = original.decode()
anchor = 'mod phase_three_delivery {\n        use super::*;'
assert text.count(anchor) == 1
marker = '\n        include!(r#"' + str(here / 'probes.rs') + '"#);\n'
assert marker not in text
modified = text.replace(anchor, anchor + marker, 1).encode()
try:
    source.write_bytes(modified)
    with (here / 'probe-results.txt').open('w') as log:
        result = subprocess.run([
            'cargo', 'test', '--manifest-path', 'rust/Cargo.toml', '--bin',
            'af-server', 'phase_three_review_probes::', '--', '--nocapture'
        ], cwd=root, stdout=log, stderr=subprocess.STDOUT)
finally:
    current = source.read_bytes()
    if current == modified:
        source.write_bytes(original)
    else:
        source.write_text(current.decode().replace(marker, '', 1))
        print('Concurrent edits preserved; removed only review include.', file=sys.stderr)
print('\n'.join((here / 'probe-results.txt').read_text().splitlines()[-120:]))
sys.exit(result.returncode)
