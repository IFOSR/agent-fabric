#!/usr/bin/env python3
"""Preflight saved drafts, or latest published sources, on an isolated task copy.

No model calls, publication or changes to the source data directory. Requires
Cargo and the same repository checkout as the server under review.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--data', type=Path, default=ROOT / 'var-rust')
    parser.add_argument('--task', required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    source = args.data.resolve()
    out = args.out.resolve()
    if out == source or source in out.parents:
        parser.error('--out must be outside the source data directory')
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='af-frozen-review-') as folder:
        isolated = Path(folder)
        (isolated / 'db').mkdir()
        with sqlite3.connect((source / 'db/af.sqlite').as_uri() + '?mode=ro', uri=True) as live:
            if not live.execute('SELECT 1 FROM tasks WHERE id=?', (args.task,)).fetchone():
                parser.error('task not found')
            with sqlite3.connect(isolated / 'db/af.sqlite') as copy:
                live.backup(copy)
        shutil.copytree(source / 'blobs', isolated / 'blobs')
        (isolated / 'ISOLATED_REPORT_VALIDATION').touch()
        env = dict(os.environ, AF_FROZEN_REVIEW_DATA=str(isolated),
                   AF_FROZEN_REVIEW_TASK=args.task,
                   AF_FROZEN_REVIEW_OUT=str(out / 'diagnostics.json'))
        with (out / 'validation.log').open('w') as log:
            subprocess.run(['cargo', 'test', '--manifest-path', str(ROOT / 'rust/Cargo.toml'),
                            '--bin', 'af-server', '--no-default-features',
                            'diagnose_frozen_report_drafts', '--', '--ignored', '--nocapture'],
                           cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    result = json.loads((out / 'diagnostics.json').read_text())
    details = result['diagnostics']
    print(json.dumps({'taskId': args.task, 'canPublish': details['canPublish'],
                      'issueCount': len(details.get('issues', [])),
                      'publishedLanguageIssueCount': len(result.get('publishedLanguageIssues', [])),
                      'publishedCoveragePass': (result.get('publishedAssuranceRecheck') or {}).get('canPublish'),
                      'scope': result.get('reviewScope', 'saved_drafts') + '; full gates and language replay, not full business acceptance',
                      'diagnostics': str(out / 'diagnostics.json'),
                      'modelInvoked': False, 'reportCreated': False}, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
