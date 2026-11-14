#!/usr/bin/env python3
# Isolated database copy; all pre-existing tasks are stopped in the copy only.
import sqlite3, pathlib, json, tempfile, argparse
parser=argparse.ArgumentParser()
parser.add_argument('--source-db',required=True,type=pathlib.Path)
parser.add_argument('--port',type=int,default=8956)
args=parser.parse_args()
root=pathlib.Path(tempfile.mkdtemp(prefix='af-stream-browser-')); root.mkdir(exist_ok=True)
(root/'data/db').mkdir(parents=True,exist_ok=True)
src=sqlite3.connect(f'file:{args.source_db.resolve()}?mode=ro',uri=True); dst=sqlite3.connect(root/'data/db/af.sqlite'); src.backup(dst)
dst.execute("UPDATE tasks SET status='STOPPED'"); dst.execute("UPDATE executions SET status='STOPPED', run_state='IDLE'"); dst.commit(); dst.close(); src.close()
fake=root/'fake-pi'
fake.write_text('''#!/usr/bin/env python3
import sys,json,time,os,pathlib
if '--version' in sys.argv: print('controlled-pi 1.0'); sys.exit()
root=pathlib.Path(__file__).resolve().parent
def emit(v): print(json.dumps(v,ensure_ascii=False),flush=True)
def wait(stage):
 while not (root/(os.environ['AF_TASK_ID']+'.'+stage)).exists(): time.sleep(.05)
for line in sys.stdin:
 if json.loads(line).get('type')!='prompt': continue
 emit({'type':'agent_start'})
 emit({'type':'message_start','message':{'role':'assistant','id':'controlled'}})
 emit({'type':'message_update','assistantMessageEvent':{'type':'thinking_delta','contentIndex':0,'delta':'读取领域规范，核对出处。'}})
 emit({'type':'message_update','assistantMessageEvent':{'type':'text_delta','contentIndex':1,'delta':'第一段正文：已保存。'}})
 wait('next')
 emit({'type':'message_update','assistantMessageEvent':{'type':'thinking_delta','contentIndex':2,'delta':'第二段思考：保留证据版本。'}})
 emit({'type':'message_update','assistantMessageEvent':{'type':'text_delta','contentIndex':3,'delta':'第二段正文：继续执行。'}})
 wait('finish')
 emit({'type':'message_end','message':{'role':'assistant','content':[{'type':'thinking','thinking':'读取领域规范，核对出处。'},{'type':'text','text':'第一段正文：已保存。'},{'type':'thinking','thinking':'第二段思考：保留证据版本。'},{'type':'text','text':'第二段正文：继续执行。'}]}})
 emit({'type':'agent_settled'})
'''); fake.chmod(0o755)
(root/'af.yaml').write_text(json.dumps({'projectId':'af-stream-browser','dataDir':str(root/'data'),'http':{'host':'127.0.0.1','port':args.port},'scenario':{'dir':str(pathlib.Path('scenarios/bank-credit-research').resolve())},'policies':{'grantCreatorPermissions':['view','operate','answer','approve','stop','audit','export']},'pi':{'mode':'real','command':str(fake),'extensionPath':'rust/pi-extension/af-extension.cjs'}}))
print(root)
