#!/usr/bin/env python3
"""Export the local revision incident read-only, then run the Rust patch replay.
No model calls and no writes to the task database. Requires this incident DB.
"""
import sqlite3,json,copy
from pathlib import Path
c=sqlite3.connect('file:var-rust/db/af.sqlite?mode=ro',uri=True);c.row_factory=sqlite3.Row
ids=['res_c12c0622d304','res_e122fa2f52c0','res_8a52bfe4f492']
rows=[c.execute('select content,frozen from execution_results where id=?',(r,)).fetchone() for r in ids]
content=json.loads(rows[0]['content']);final=json.loads(rows[2]['content'])
items=json.loads(c.execute("select rework_items from result_reviews where result_id=? and decision='rework' order by created_at desc,rowid desc limit 1",(ids[0],)).fetchone()[0]);changes=json.loads(rows[1]['frozen'])['candidate']['revision']['changes']
def ptr(v,path):
 for p in path.strip('/').split('/'): v=v[int(p)] if isinstance(v,list) else v[p]
 return v
def anchored(t):
 p=t['path'].split('/')
 if len(p)==6 and p[1]=='tables':
  table=content['tables'][int(p[2])];row=table['rows'][int(p[4])]
  t.update(rowLabelColumn=1,rowLabel=row[1],columnLabel=table['columns'][int(p[5])])
for i in items:
 for t in i['editTargets']:anchored(t)
wrong=copy.deepcopy(items);wrong[5]['editTargets'][0]['rowLabel']=content['tables'][5]['rows'][7][1]
# Correct the original off-by-one target, then supplement the three omitted locations.
items[5]['editTargets'][0]['path']='/tables/5/rows/7/3';anchored(items[5]['editTargets'][0])
for item_idx,path in [(1,'/tables/1/rows/0/4'),(2,'/tables/6/rows/8/3'),(5,'/tables/5/rows/8/3')]:
 t={'path':path,'before':ptr(content,path)};anchored(t)
 j=len(items[item_idx]['editTargets']);items[item_idx]['editTargets'].append(t)
 changes.append({'item':item_idx,'target':j,'value':ptr(final,path)})
 items[item_idx].setdefault('checks',[]).append({'path':path,'kind':'equals','value':ptr(final,path)})
fixture={'sourceResultIds':ids,'content':content,'wrongItems':wrong,'items':items,'changes':changes,'expected':final}
Path('/tmp/af-revision-incident-replay.json').write_text(json.dumps(fixture,ensure_ascii=False))
print('Read-only replay exported: two historical revisions consolidated into one patch; production task unchanged.')

import os,subprocess
subprocess.run(['cargo','test','--manifest-path','rust/Cargo.toml','replay_incident','--','--ignored','--nocapture'],env={**os.environ,'AF_REVISION_REPLAY_JSON':'/tmp/af-revision-incident-replay.json'},check=True)
