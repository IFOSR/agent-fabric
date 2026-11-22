"""Exercise real HTTP deletion using disposable tasks; never start an agent."""
from pathlib import Path
import hashlib, json, re, sqlite3, time, urllib.error, urllib.request, uuid

ROOT = Path(__file__).resolve().parents[4]
OUT = Path(__file__).parent
BASE = 'http://127.0.0.1:8901'
with sqlite3.connect(f'file:{ROOT}/var-rust/db/af.sqlite?mode=ro', uri=True) as conn:
    owner = conn.execute("select owner_id from tasks where id='task_8fe71675e9c5'").fetchone()[0]
secret = re.search(r'sessionSecret:\s*(.+)', (ROOT / 'deploy/af.config.yaml').read_text())[1].strip()
payload = owner + '.' + str(int(time.time()) + 3600)
SESSION_TOKEN = payload + '.' + hashlib.sha256((secret + ':' + payload).encode()).hexdigest()

def request(method, path, body=None, extra=None):
    headers = {'Cookie': 'af_session=' + SESSION_TOKEN, 'Origin': BASE}
    if isinstance(body, dict):
        body = json.dumps(body).encode()
        headers['Content-Type'] = 'application/json'
    headers.update(extra or {})
    req = urllib.request.Request(BASE + path, data=body, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=60) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()

def expect(method, path, status, body=None, extra=None):
    code, data = request(method, path, body, extra)
    assert code == status, (method, path, code, data[:400])
    return json.loads(data) if data else None

def db():
    return sqlite3.connect(f'file:{ROOT}/var-rust/db/af.sqlite?mode=ro', uri=True)

def erased(task_id):
    with db() as conn:
        tables = [r[0] for r in conn.execute("select name from sqlite_master where type='table'")
                  if r[0] != 'deleted_tasks' and any(col[1] == 'task_id' for col in conn.execute('pragma table_info("' + r[0] + '")'))]
        counts = {t: conn.execute(f'select count(*) from "{t}" where task_id=?', (task_id,)).fetchone()[0] for t in tables}
        counts['tasks'] = conn.execute('select count(*) from tasks where id=?', (task_id,)).fetchone()[0]
        counts['cachedSnapshots'] = conn.execute("select count(*) from idempotency_keys where json_valid(response) and json_extract(response,'$.task.id')=?", (task_id,)).fetchone()[0]
    assert not any(counts.values()), counts
    assert not (ROOT / 'var-rust/tasks' / task_id).exists()
    return counts

def run():
    key = 'delete-validation-' + uuid.uuid4().hex
    payload = {'title': '删除生命周期临时验证', 'goal': '仅验证创建、材料、导出与永久删除，不启动业务分析。'}
    created = []
    evidence = {'checks': {}, 'taskIds': created}
    try:
        snap = expect('POST', '/api/tasks', 201, payload, {'Idempotency-Key': key})
        task = snap['task']['id']
        created.append(task)
        assert expect('POST', '/api/tasks', 201, payload, {'Idempotency-Key': key})['task']['id'] == task
        content = ('Task deletion unique fixture ' + uuid.uuid4().hex).encode()
        digest = hashlib.sha256(content).hexdigest()
        blob = ROOT / 'var-rust/blobs/sha256' / digest[:2] / digest[2:]
        assert not blob.exists()
        boundary = 'af-' + uuid.uuid4().hex
        multipart = (f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="deletion-fixture.txt"\r\nContent-Type: text/plain\r\n\r\n'.encode()
                     + content + f'\r\n--{boundary}--\r\n'.encode())
        upload = expect('POST', f'/api/tasks/{task}/materials', 200, multipart,
                        {'Content-Type': 'multipart/form-data; boundary=' + boundary})
        assert upload['digest'] == digest and blob.is_file(), upload
        export = expect('POST', f'/api/tasks/{task}/audit-exports', 200)
        assert any((ROOT / 'var-rust/tasks' / task / 'exports').iterdir()), export
        expect('DELETE', f'/api/tasks/{task}', 200)
        expect('DELETE', f'/api/tasks/{task}', 200)
        for method, suffix in [('GET', ''), ('POST', '/recover'), ('GET', '/audit'),
                               ('GET', '/artifacts/' + upload['materialVersionId']),
                               ('POST', '/audit-exports')]:
            expect(method, '/api/tasks/' + task + suffix, 404)
        assert task not in {t['id'] for t in expect('GET', '/api/session?includeHidden=1', 200)['tasks']}
        evidence['erasedRows'] = erased(task)
        assert not blob.exists()
        evidence['checks'].update(permanentDelete=True, repeatedDeleteIsIdempotent=True,
                                  allTaskRowsErased=True, taskDirectoryErased=True,
                                  exclusiveBlobErased=True, readAndRecoveryReturn404=True,
                                  absentFromSessionIncludingHidden=True)
        second = expect('POST', '/api/tasks', 201, payload, {'Idempotency-Key': key})['task']['id']
        created.append(second)
        assert second != task
        expect('DELETE', f'/api/tasks/{second}', 200)
        erased(second)
        evidence['checks']['idempotencyCacheErased'] = True
        with db() as conn:
            delivery = conn.execute("select status from deliverables where id='dlv_5ae2dc7384e3'").fetchone()
            assert delivery and delivery[0] == 'READY', delivery
        code, report = request('GET', '/api/tasks/task_dc70e68e407b/artifacts/artv_6240b1e20bcd')
        assert code == 200 and len(report) > 1000, (code, len(report))
        evidence['checks']['currentPhotovoltaicReportStillReadyAndDownloadable'] = True
        evidence['reportBytes'] = len(report)
        return evidence
    finally:
        for task in created:
            expect('DELETE', f'/api/tasks/{task}', 200)

if __name__ == '__main__':
    result = run()
    (OUT / 'api-verification.json').write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print(json.dumps(result, ensure_ascii=False))
