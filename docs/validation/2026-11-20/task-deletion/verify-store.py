"""Record counts and hashes only; never copy erased task content into evidence."""
from pathlib import Path
import sqlite3,json,hashlib,sys
root=Path(__file__).resolve().parents[4]
out=Path(__file__).parent
c=sqlite3.connect(f'file:{root}/var-rust/db/af.sqlite?mode=ro',uri=True)
c.row_factory=sqlite3.Row
exists=lambda t:c.execute("select 1 from sqlite_master where type='table' and name=?",(t,)).fetchone()
tables=[r[0] for r in c.execute("select name from sqlite_master where type='table'") if r[0]!='deleted_tasks' and any(col[1]=='task_id' for col in c.execute('pragma table_info("'+r[0]+'")'))]
tasks=[dict(r) for r in c.execute('select id,status from tasks order by id')]
def digest_rows(sql):
 rows=sorted(json.dumps(dict(r),ensure_ascii=False,sort_keys=True) for r in c.execute(sql))
 return {'rows':len(rows),'sha256':hashlib.sha256('\n'.join(rows).encode()).hexdigest()}
retained={t:digest_rows(f'select * from "{t}" where task_id in (select id from tasks)') for t in tables}
assets={t:digest_rows(f'select * from "{t}"') for t in ['scenario_revisions','scenario_source_versions','extension_versions','scenario_snapshots']}
orphans={t:c.execute(f'select count(*) from "{t}" where task_id glob \'task_*\' and not exists(select 1 from tasks where id=task_id)').fetchone()[0] for t in tables}
keep=set()
for sql in ['select blob_digest from artifact_versions','select blob_digest from scenario_source_versions','select extracted_digest from scenario_source_versions where extracted_digest is not null','select blob_digest from extension_versions']:
 keep.update(r[0] for r in c.execute(sql))
for r in c.execute('select editable,effective from scenario_revisions'):
 keep.update(hashlib.sha256(v.encode()).hexdigest() for v in r)
blobroot=root/'var-rust/blobs/sha256'
missing=[d for d in keep if not (blobroot/d[:2]/d[2:]).is_file()]
bad=[d for d in keep if (blobroot/d[:2]/d[2:]).is_file() and hashlib.sha256((blobroot/d[:2]/d[2:]).read_bytes()).hexdigest()!=d]
snapshot={'tasks':tasks,'retainedTaskData':retained,'domainAssets':assets,'orphans':orphans,'referencedBlobs':len(keep),'missingBlobs':missing,'corruptBlobs':bad,'blobFiles':sum(1 for p in blobroot.glob('*/*') if p.is_file())}
if exists('deleted_tasks'):
 snapshot['deletions']=[dict(r) for r in c.execute('select task_id,completed from deleted_tasks order by task_id')]
 repair=c.execute("select value from app_settings where key='task-deletion-legacy-repair'").fetchone()
 snapshot['legacyRepair']=json.loads(repair[0]) if repair else None
if sys.argv[1]=='after':
 before=json.loads((out/'before.json').read_text())
 checks={'tasksPreserved':snapshot['tasks']==before['tasks'],'existingTaskDataPreserved':retained==before['retainedTaskData'],'domainAssetsPreserved':assets==before['domainAssets'],'orphanRowsErased':sum(orphans.values())==0,'allReferencedBlobsIntact':not missing and not bad}
 snapshot['checks']=checks
 snapshot['changedTaskTables']={t:{'before':before['retainedTaskData'].get(t),'after':v} for t,v in retained.items() if v!=before['retainedTaskData'].get(t)}
 # Do not disguise restart's execution-state reconciliation as byte-for-byte
 # preservation. Keep the strict result above and record the exception below.
 snapshot['restartReconciliation']=[dict(r) for r in c.execute("select id,task_id,status,run_state,cleanup_state,updated_at from executions where updated_at>='2026-11-20T11:54:00'")]
 snapshot['acceptanceChecks']={k:v for k,v in checks.items() if k!='existingTaskDataPreserved'}
 snapshot['acceptanceChecks']['otherTaskTablesUnchanged']=all(v==before['retainedTaskData'].get(t) for t,v in retained.items() if t!='executions')
 snapshot['acceptanceChecks']['executionRowsRetained']=retained['executions']['rows']==before['retainedTaskData']['executions']['rows']
 (out/'after.json').write_text(json.dumps(snapshot,ensure_ascii=False,indent=2))
 assert all(snapshot['acceptanceChecks'].values()),snapshot['acceptanceChecks']
(out/(sys.argv[1]+'.json')).write_text(json.dumps(snapshot,ensure_ascii=False,indent=2))
print(json.dumps({k:snapshot[k] for k in ['tasks','orphans','referencedBlobs','missingBlobs','corruptBlobs','blobFiles']},ensure_ascii=False))
