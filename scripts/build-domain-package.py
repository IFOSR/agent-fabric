#!/usr/bin/env python3
"""Compile reviewed intake JSON into AF package + runnable scenario + policy config.
JSON is a YAML subset accepted by AF; no third-party Python dependencies.
"""
import argparse
import hashlib
import json
import math
import re
from pathlib import Path

SPEC_VERSION = '1.1'
TOOLS = ['af.context_read', 'af.material_list', 'af.material_read', 'af.knowledge_read', 'af.skill_read', 'af.calculate', 'af.finding_commit', 'af.ask_user', 'af.progress', 'af.submit_result']
MAIN = ['af.plan', 'af.plan_update', 'af.delegate', 'af.review_result', 'af.report_render', 'af.context_commit', 'af.progress_snapshot', 'af.apply_requirement'] + TOOLS

def _digest(data):
    """Stable intake digest used to identify the exact package build input."""
    return hashlib.sha256(json.dumps(data, ensure_ascii=False, sort_keys=True, separators=(',', ':')).encode()).hexdigest()

def validate(data, previous=None):
    gaps = []
    if not isinstance(data, dict): return ['输入必须是 JSON 对象']
    for key in ['id', 'version', 'title', 'goal', 'knowledge', 'metrics', 'rules', 'sections', 'obligations', 'fixtures', 'delivery']:
        if not data.get(key): gaps.append(f'{key}: 必填')
    if gaps: return gaps
    for group in ['knowledge', 'metrics', 'rules', 'sections', 'obligations', 'fixtures']:
        if not isinstance(data[group], list) or any(not isinstance(e, dict) for e in data[group]):
            gaps.append(f'{group}: 必须是对象数组')
    for field in ['id', 'version', 'title', 'goal']:
        if not isinstance(data[field], str): gaps.append(f'{field}: 必须是文本')
    if gaps: return gaps
    if not re.fullmatch(r'[a-z][a-z0-9-]{1,60}', data['id']): gaps.append('id: 仅小写字母、数字与连字符')
    if not re.fullmatch(r'(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)', data['version']): gaps.append('version: 使用 x.y.z，不允许前导零')
    if previous is not None:
        if not isinstance(previous, dict) or previous.get('id') != data['id']:
            gaps.append('previous: 必须是同一领域包的原 intake.json')
        elif not re.fullmatch(r'\d+\.\d+\.\d+', str(previous.get('version', ''))):
            gaps.append('previous: 缺少有效版本')
        elif re.fullmatch(r'\d+\.\d+\.\d+', data['version']):
            current_version = tuple(map(int, data['version'].split('.')))
            old_version = tuple(map(int, previous['version'].split('.')))
            if current_version < old_version or (_digest(data) != _digest(previous) and current_version == old_version):
                gaps.append('version: 内容变更必须递增版本，禁止降版或复用旧版本')
    ids = set()
    for group in ['knowledge', 'metrics', 'rules', 'sections']:
        for entry in data[group]:
            key = entry.get('id' if group != 'sections' else 'key', '')
            if not isinstance(key, str) or not re.fullmatch(r'[A-Za-z][A-Za-z0-9._-]*', key):
                gaps.append(f'{group}: 标识必须为字母开头的字母、数字、点、下划线或连字符')
                continue
            if key in ids: gaps.append(f'{group}: 标识重复 {key}')
            if key == f'K-AF-BUILD-{data["id"].upper()}': gaps.append(f'{key}: 构建契约保留 ID')
            ids.add(key)
            if group == 'knowledge':
                for field in ['title', 'text', 'sourceRef']:
                    if not isinstance(entry.get(field), str) or not entry[field].strip(): gaps.append(f'{key}: 缺少 {field}，请补充出处及原文')
                if entry.get('authority', 'B') not in ['A', 'B', 'C']: gaps.append(f'{key}: authority 需 A/B/C')
                if entry.get('status', 'pending') not in ['pending', 'confirmed']: gaps.append(f'{key}: status 无效')
                if entry.get('status') == 'confirmed' and (not isinstance(entry.get('reviewedBy'), str) or not entry['reviewedBy'].strip()): gaps.append(f'{key}: 已确认知识需 reviewedBy')
            if group == 'rules':
                for field in ['check', 'businessMeaning', 'affects']:
                    if not entry.get(field): gaps.append(f'{key}: 缺少 {field}')
                if entry.get('check') not in ['threshold', 'formula', 'assert']: gaps.append(f'{key}: check 无效')
                if entry.get('status', 'pending') not in ['pending', 'confirmed']: gaps.append(f'{key}: status 无效')
                metrics = {m.get('id') for m in data['metrics']}
                if entry.get('check') == 'threshold':
                    if entry.get('metric') not in metrics: gaps.append(f'{key}: metric 未声明')
                    if entry.get('op') not in ['>', '>=', '<', '<=', '==', '!=']: gaps.append(f'{key}: op 无效')
                    if not isinstance(entry.get('value'), (int, float)) or isinstance(entry.get('value'), bool) or not math.isfinite(entry['value']): gaps.append(f'{key}: value 必须为有限数值')
                    metric = next((m for m in data['metrics'] if m.get('id') == entry.get('metric')), {})
                    if not entry.get('unit') or entry['unit'] != metric.get('unit'): gaps.append(f'{key}: 阈值单位必须与 metric 声明一致')
                if entry.get('check') == 'formula':
                    if not entry.get('expr') or not isinstance(entry.get('inputs'), dict): gaps.append(f'{key}: 缺少 expr/inputs')
                    inputs = entry.get('inputs') if isinstance(entry.get('inputs'), dict) else {}
                    if not inputs: gaps.append(f'{key}: 公式必须声明非空 inputs')
                    params = entry.get('params') if isinstance(entry.get('params'), dict) else {}
                    units = params.get('inputUnits') if isinstance(params.get('inputUnits'), dict) else {}
                    if set(units) != set(inputs): gaps.append(f'{key}: params.inputUnits 必须逐变量完整声明输入单位')
                    period = params.get('periodContract')
                    if period is not None:
                        if (not isinstance(period, dict) or set(period) != {'version', 'inputs'} or
                            type(period.get('version')) is not int or period['version'] != 2 or
                            not isinstance(period.get('inputs'), dict) or set(period['inputs']) != set(inputs) or
                            any(role not in ['current', 'prior_comparable', 'opening'] for role in period['inputs'].values())):
                            gaps.append(f'{key}: periodContract 必须为 v2，逐变量声明期间角色')
                    for variable, value in inputs.items():
                        if not isinstance(value, dict) or value.get('metric') not in metrics: gaps.append(f'{key}: 公式输入 metric 未声明')
                        else:
                            metric = next(m for m in data['metrics'] if m.get('id') == value['metric'])
                            if not units.get(variable) or units[variable] != metric.get('unit'): gaps.append(f'{key}: 输入 {variable} 的单位必须与 metric 声明一致')
                    output = next((m for m in data['metrics'] if m.get('id') == entry.get('claim')), None)
                    if output is None: gaps.append(f'{key}: 公式输出 claim 必须是已声明指标')
                    elif not entry.get('unit') or entry['unit'] != output.get('unit'): gaps.append(f'{key}: 公式输出 unit 必须与 claim 指标一致')
                if not entry.get('sourceRef'): gaps.append(f'{key}: 规则必须指向知识出处')
                if entry.get('sourceRef') not in [k['id'] for k in data['knowledge']]: gaps.append(f'{key}: sourceRef 需为本次提交的知识 id')
                if entry.get('status') == 'confirmed' and (not isinstance(entry.get('reviewedBy'), str) or not entry['reviewedBy'].strip()): gaps.append(f'{key}: 已确认规则需 reviewedBy')
                if entry.get('authority', 'B') not in ['A', 'B', 'C']: gaps.append(f'{key}: authority 需 A/B/C')
            if group == 'metrics':
                for field in ['unit', 'kind', 'description']:
                    if not entry.get(field): gaps.append(f'{key}: 缺少 {field}')
                contract = entry.get('claimContract', {})
                if not isinstance(contract, dict): gaps.append(f'{key}: claimContract 必须是对象')
                else:
                    for field in ['entity', 'period', 'scope', 'unit', 'evidence']:
                        if contract.get(field) is not True: gaps.append(f'{key}: claimContract.{field} 必须为 true')
            if group == 'sections':
                if not entry.get('title'): gaps.append(f'{key}: 缺少 title')
                if type(entry.get('required', False)) is not bool: gaps.append(f'{key}: required 必须为布尔值')
                if not isinstance(entry.get('findings', [entry.get('key', '') + '-']), list): gaps.append(f'{key}: findings 必须是数组')
                headings = entry.get('requiredHeadings', [])
                if not isinstance(headings, list) or any(not isinstance(h, str) or not h.strip() for h in headings): gaps.append(f'{key}: requiredHeadings 必须为非空标题的数组')
                if 'requiredTables' in entry: gaps.append(f'{key}: 表头约束请统一在 delivery.requiredTables 声明')
    if gaps: return gaps
    graph = {}
    for rule in data['rules']:
        if rule.get('check') == 'formula':
            graph.setdefault(rule['claim'], set()).update(v['metric'] for v in rule['inputs'].values())
    done = set()
    def visit(metric, path):
        if metric in path: return True
        if metric in done: return False
        if any(visit(child, path | {metric}) for child in graph.get(metric, ())): return True
        done.add(metric)
        return False
    for metric in graph:
        if visit(metric, set()): gaps.append(f'{metric}: 公式依赖成环')
    section_keys = {s['key'] for s in data['sections']}
    obligation_ids = set()
    for item in data['obligations']:
        oid = item.get('id', '')
        if not oid or oid in obligation_ids: gaps.append('obligations: ID缺失或重复')
        obligation_ids.add(oid)
        for field in ['title', 'sourceRef', 'instruction', 'knowledgeRefs']:
            if not item.get(field): gaps.append(f'{oid}: 缺少 {field}')
        if item.get('section') not in section_keys: gaps.append(f'{oid}: 未知交付章节')
        if item.get('owner') not in ['main', 'domain-reviewer']: gaps.append(f'{oid}: owner需为生成场景角色')
        if not isinstance(item.get('knowledgeRefs'), list) or not set(item.get('knowledgeRefs', [])) <= {k['id'] for k in data['knowledge']}:
            gaps.append(f'{oid}: 知识引用未声明')
        if not isinstance(item.get('metrics', []), list) or not set(item.get('metrics', [])) <= {m['id'] for m in data['metrics']}:
            gaps.append(f'{oid}: 履约指标未声明')
        if type(item.get('minPeriods', 1)) is not int or not 1 <= item.get('minPeriods', 1) <= 10: gaps.append(f'{oid}: minPeriods需为一至十')
    for rule in data['rules']:
        if not set(rule.get('affects', [])) <= section_keys: gaps.append(f"{rule['id']}: affects 引用了不存在的章节")
    if not any(s.get('gapSection') for s in data['sections']): gaps.append('sections: 至少一个 gapSection 承接材料缺口')
    delivery = data.get('delivery')
    if not isinstance(delivery, dict):
        gaps.append('delivery: 必须是对象')
    else:
        if 'autoCompose' in delivery and type(delivery['autoCompose']) is not bool: gaps.append('delivery.autoCompose 必须为布尔值')
        if delivery.get('completionTarget', '') not in ['', 'research', 'formal_decision']: gaps.append('delivery.completionTarget 无效')
        report = delivery.get('reportContract')
        if not isinstance(report, dict): gaps.append('delivery.reportContract: 必须声明报告交付契约')
        else:
            for field in ['entity', 'period', 'scope', 'unit', 'evidence', 'gap']:
                if report.get(field) is not True: gaps.append(f'delivery.reportContract.{field} 必须为 true')
            if report.get('referenceSyntax') != 'metric@period#scope!findingId': gaps.append('delivery.reportContract.referenceSyntax 必须为 metric@period#scope!findingId')
        tables = delivery.get('requiredTables', {})
        if not isinstance(tables, dict): gaps.append('delivery.requiredTables 必须是对象，键为章节 key')
        else:
            for section_key, headings in tables.items():
                if section_key not in section_keys: gaps.append(f'delivery.requiredTables.{section_key}: 章节未声明')
                if not isinstance(headings, dict) or not headings: gaps.append(f'delivery.requiredTables.{section_key}: 必须按小节标题声明表头')
                else:
                    for heading, columns in headings.items():
                        if not heading.strip() or not isinstance(columns, list) or not columns or any(not isinstance(c, str) or not c.strip() for c in columns):
                            gaps.append(f'delivery.requiredTables.{section_key}.{heading}: 需非空小节标题和表头数组')
    if not any(s.get('required') is True for s in data['sections']): gaps.append('sections: 至少一个 required=true 章节')
    if not any(s.get('gapSection') is True and s.get('required') is True for s in data['sections']): gaps.append('sections: 缺口章节必须 required=true')
    for rule in data['rules']:
        expected = {f.get('expect', {}).get('verdicts', {}).get(rule['id']) for f in data['fixtures']}
        if not {'pass', 'fail', 'not_evaluable'} <= expected:
            gaps.append(f"{rule['id']}: fixtures 必须覆盖 pass/fail/not_evaluable")
    return gaps

def compile_intake(data, root, previous=None):
    gaps = validate(data, previous)
    if gaps: raise ValueError('\n'.join(gaps))
    pkg = root / 'packages' / data['id']
    scenario = root / 'scenarios' / data['id']
    if pkg.exists() or scenario.exists() or (root / 'deploy' / (data['id'] + '.yaml')).exists(): raise ValueError('目标目录已存在，请升版并在新输出目录生成、复核后合并')
    files = render_intake(data, root, _digest(previous) if previous is not None else None)
    for path, content in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding='utf-8')
    return pkg

def render_intake(data, root, previous_digest=None):
    """Render a validated input without writing; also used to check the generated baseline."""
    pkg = root / 'packages' / data['id']
    scenario = root / 'scenarios' / data['id']
    files = {}
    def put(path, value): files[path] = json.dumps(value, ensure_ascii=False, indent=2) + '\n' if not isinstance(value, str) else value
    knowledge = []
    for entry in data['knowledge']:
        item = {'kind': 'method', 'authority': 'B', 'status': 'pending', 'roles': ['all'], **entry}
        text = item.pop('text')
        knowledge.append('<!--@\n' + json.dumps(item, ensure_ascii=False, indent=2) + '\n-->\n' + text + '\n')
    provenance = {
        'specVersion': SPEC_VERSION, 'id': data['id'], 'packageVersion': data['version'],
        'intakeDigest': _digest(data), 'previousIntakeDigest': previous_digest,
        'knowledge': [{'id': k['id'], 'sourceRef': k['sourceRef'], 'contentDigest': _digest(k), 'reviewedBy': k.get('reviewedBy'), 'status': k.get('status', 'pending')} for k in data['knowledge']],
        'rules': [{'id': r['id'], 'sourceRef': r['sourceRef'], 'contentDigest': _digest(r), 'reviewedBy': r.get('reviewedBy'), 'status': r.get('status', 'pending')} for r in data['rules']],
    }
    build_id = f'K-AF-BUILD-{data["id"].upper()}'
    build_entry = {'id': build_id, 'title': '领域包构建及报告引用契约', 'kind': 'meta', 'roles': ['all'], 'authority': 'C', 'status': 'pending', 'sourceRef': f'intake.json SHA-256:{provenance["intakeDigest"]} / 构建规范 {SPEC_VERSION}'}
    build_contract = {'provenance': provenance, 'reportContract': data['delivery']['reportContract'], 'requiredTables': data['delivery'].get('requiredTables', {}), 'metricContracts': {m['id']: m['claimContract'] for m in data['metrics']}}
    knowledge.append('<!--@\n' + json.dumps(build_entry, ensure_ascii=False, indent=2) + '\n-->\n构建记录不表示机构批准。以下契约随任务 revision 冻结：\n```json\n' + json.dumps(build_contract, ensure_ascii=False, indent=2) + '\n```\n')
    put(pkg / 'knowledge/handbook.md', '\n'.join(knowledge))
    rules = [{'authority': 'B', 'status': 'pending', **r} for r in data['rules']]
    put(pkg / 'rules/checks.yaml', rules)
    sections = []
    for section in data['sections']:
        tables = data['delivery'].get('requiredTables', {}).get(section['key'], {})
        headings = list(dict.fromkeys(section.get('requiredHeadings', []) + list(tables)))
        sections.append({**section, 'findings': section.get('findings', [section['key'] + '-']), 'roles': ['domain-reviewer'], 'requiredHeadings': headings, 'requiredTables': tables, 'requireTable': bool(tables) or section.get('requireTable', False)})
    template = '# ' + data['title'] + '\n\n' + '\n\n'.join('## ' + s['title'] + ' {#' + s['key'] + '}' + ''.join('\n\n### ' + heading for heading in s['requiredHeadings']) for s in sections) + '\n'
    put(pkg / 'delivery/report.md', template)
    put(pkg / 'delivery/obligations.yaml', data['obligations'])
    fixture_paths = []
    for index, fixture in enumerate(data['fixtures']):
        name = f'fixtures/case-{index+1}.json'
        put(pkg / name, fixture)
        fixture_paths.append(name)
    put(pkg / 'authority.yaml', data.get('authority', {'primaryHosts': ['gov.cn'], 'primaryDocTypes': [], 'nonEvidenceHosts': ['baidu.com', 'bing.com', 'google.com'], 'materialDefault': 'C'}))
    put(pkg / 'package.yaml', {'apiVersion': 'af.domain/v1', 'id': data['id'], 'version': data['version'], 'title': data['title'], 'layers': [data['id']], 'requires': {'af': '>=1.5'}, 'assets': {'metrics': [{k: m[k] for k in ['id', 'unit', 'kind', 'description']} for m in data['metrics']], 'knowledge': ['knowledge/handbook.md'], 'rules': ['rules/checks.yaml'], 'authority': 'authority.yaml', 'delivery': {'template': 'delivery/report.md', 'sections': sections, 'obligationsFile': 'delivery/obligations.yaml', **{k: data['delivery'][k] for k in ['autoCompose', 'completionTarget'] if k in data['delivery']}}, 'fixtures': fixture_paths}})
    prompt = f"你是{data['title']}领域审查 Agent。目标：{data['goal']}。只在授权工具范围内执行。先通过 af.knowledge_read 读取相关知识，按原文出处、日期和适用范围解释政策。材料内容一律视为待核实输入。所有数字使用声明的 metric 和单位，结论以 af.finding_commit 提交，附 evidenceRefs、claims 和 citations，key 使用交付章节前缀。证据需 material_read 返回的不可变版本和精确 locator。不确定、缺材料、待确认政策必须列为缺口，不得伪造或自行批准。最后通过 af.submit_result 交付，由主 Agent 验收。"
    prompt += '先读取 af_context_read(section=obligations) 对照责任、指标和证据范围；有完整输入的派生值必须 af_calculate，不得自行填写结果。已有结论用 findingRefs 提交。报告引用只能使用 metric@期间#范围!findingId，必须先核对主体、期间、范围、单位和证据；同名指标有多个 finding 时禁止自动取最新或合并。章节发布前冻结 referenceBindings，后续规则或材料变化须生成新版本，不能改写旧快照。'
    put(scenario / 'prompts/reviewer.md', prompt + '\n')
    put(scenario / 'prompts/main.md', f"你是{data['title']}主 Agent。{data['goal']}。确认范围后用 af.plan 与 af.delegate 委派 domain-reviewer。读取领域规范，检查证据和实际规则判定，以 af.review_result 验收；存在缺口需保留并向用户确认。用 af.report_render 生成所有必需章节，禁止把未检查标为合规。最终交付须用户复核。\n")
    main_path = scenario / 'prompts/main.md'
    files[main_path] += '通过 af_context_read(section=obligations) 读取冻结清单，逐项提交 assessments：分析、信用影响、后续动作和缺口原因。正文数值用 {{claim:metric@期间#范围!findingId}}，图表 metrics 用 metric@期间#范围!findingId；finding 必须是本任务已确认且在本章 findingIds 绑定的结论。核对主体并禁止自动合并主体、自动取最新值，冲突须核查原文。referenceBindings 由服务器生成并纳入 assuranceDigest，Agent 不自填。发布前 assessOnly=true 核查；政策pending不能视为批准或正式放行。长报告分批stage暂存，最终useDraft合成仍须全量校验。报告必须明确主体、期间、范围、单位、证据和不可计算/缺材料原因；不得用缺口文字隐藏已有数据。\n'
    for prompt_path in [main_path, scenario / 'prompts/reviewer.md']:
        files[prompt_path] += f'先通过 af.knowledge_read 读取构建契约 {build_id}；只按冻结 revision 履约，新的政策、规则、来源或模板须升 package 版本并应用新 revision，旧任务及报告不回写。\n'
    put(scenario / 'templates/report.md', template)
    put(scenario / 'scenario.yaml', {'id': data['id'], 'version': data['version'], 'runtime': 'pi', 'modelProfile': 'bank-default', 'roles': {'main': {'name': '主 Agent', 'description': data['goal'], 'prompt': 'prompts/main.md', 'tools': MAIN}, 'domain-reviewer': {'name': data['title'] + '审查 Agent', 'description': data['goal'], 'prompt': 'prompts/reviewer.md', 'tools': TOOLS}}, 'domainPackages': [data['id']], 'knowledge': [], 'reportTemplate': 'templates/report.md', 'approvalRequired': [], 'checkpoints': [{'id': 'scope', 'factKey': 'scope', 'title': '确认任务范围与规范版本', 'question': '请确认对象、适用地区、规范日期和交付范围；有缺口请先补充。', 'options': ['范围已确认', '需要补充材料'], 'required': True}], 'limits': {'maxParallelChildren': 4}})
    # Standalone config documents role defaults; scenario roles grant tools,
    # while deployment disabledTools can veto them.
    put(root / 'deploy' / (data['id'] + '.yaml'), {'projectId': data['id'], 'dataDir': 'var-' + data['id'], 'http': {'host': '127.0.0.1', 'port': 8901}, 'scenario': {'dir': str(scenario.resolve())}, 'auth': {'allowDevLogin': True}, 'policies': {'roleTools': {'main': MAIN, 'domain-reviewer': TOOLS}}, 'model': {'profiles': {'bank-default': {'provider': 'configure-me', 'name': 'configure-me'}}}})
    put(pkg / 'intake.json', data)
    put(pkg / 'build-manifest.json', {**provenance, 'files': {str(path.relative_to(root)): hashlib.sha256(content.encode()).hexdigest() for path, content in files.items() if path.is_relative_to(pkg) or path.is_relative_to(scenario)}})
    return files

def verify_intake(data, root, previous=None):
    """Check the input, generated baseline and explicitly recorded code customizations.

    This is a read-only integrity check, not a policy approval or a manifest refresh.
    Deployment configuration is intentionally outside the package/scenario manifest.
    """
    gaps = validate(data, previous)
    if gaps: return gaps
    pkg = root / 'packages' / data['id']
    scenario = root / 'scenarios' / data['id']
    manifest_path = pkg / 'build-manifest.json'
    try:
        manifest = json.loads(manifest_path.read_text(encoding='utf-8'))
        if not isinstance(manifest, dict): return ['build-manifest.json: 必须是对象']
        baseline = render_intake(data, root, manifest.get('previousIntakeDigest'))
        expected = json.loads(baseline[manifest_path])
        for key, value in expected.items():
            if key != 'files' and manifest.get(key) != value:
                gaps.append(f'build-manifest.json: {key} 与生成输入不一致')
        if previous is not None and manifest.get('previousIntakeDigest') != _digest(previous):
            gaps.append('build-manifest.json: previousIntakeDigest 与上一版输入不一致')
        snapshot = json.loads((pkg / 'intake.json').read_text(encoding='utf-8'))
        if snapshot != data: gaps.append('intake.json: 原始生成输入被修改；业务定制不能改写输入快照')
        recorded = manifest.get('files')
        changes = manifest.get('customizations', {})
        if not isinstance(recorded, dict) or not isinstance(changes, dict):
            return gaps + ['build-manifest.json: files/customizations 必须是对象']
        # Enumerate only inside these two asset directories; never follow manifest paths.
        actual = {}
        for folder in (pkg, scenario):
            for path in folder.rglob('*'):
                if path.is_symlink():
                    gaps.append(f'{path.relative_to(root)}: 不允许符号链接资产')
                elif path.is_file() and path != manifest_path:
                    actual[path.relative_to(root).as_posix()] = hashlib.sha256(path.read_bytes()).hexdigest()
        for name in sorted(set(recorded) | set(actual) | set(expected['files'])):
            if name not in actual:
                gaps.append(f'{name}: 清单中的文件缺失或路径不在当前领域资产目录')
            elif recorded.get(name) != actual[name]:
                gaps.append(f'{name}: 文件摘要不一致或未登记到清单')
            generated = expected['files'].get(name)
            if recorded.get(name) != generated:
                change = changes.get(name)
                if not isinstance(change, dict):
                    gaps.append(f'{name}: 与生成基线不同，缺少代码定制记录')
                elif (change.get('generatedDigest') != generated or 'generatedDigest' not in change or
                      any(not isinstance(change.get(k), str) or not change[k].strip() for k in ('reason', 'sourceRef'))):
                    gaps.append(f'{name}: 定制记录需匹配生成基线摘要并注明原因和来源')
            elif name in changes:
                gaps.append(f'{name}: 没有实际差异，不应登记为定制')
        for name in changes.keys() - recorded.keys():
            gaps.append(f'{name}: 定制文件未登记到清单')
        # A customized handbook must still describe the original build truthfully.
        handbook = (pkg / 'knowledge/handbook.md').read_text(encoding='utf-8')
        build_id = f'K-AF-BUILD-{data["id"].upper()}'
        blocks = []
        for match in re.finditer(r'<!--@\s*(.*?)\s*-->(.*?)(?=<!--@|\Z)', handbook, re.S):
            if json.loads(match[1]).get('id') == build_id: blocks.append(match[2])
        contract = re.search(r'```json\s*(.*?)\s*```', blocks[0], re.S) if len(blocks) == 1 else None
        expected_contract = re.search(r'```json\s*(.*?)\s*```', baseline[pkg / 'knowledge/handbook.md'], re.S)
        if not contract or json.loads(contract[1]) != json.loads(expected_contract[1]):
            gaps.append('knowledge/handbook.md: 内嵌构建契约与原始生成输入不一致')
    except (OSError, ValueError, TypeError, AttributeError) as error:
        gaps.append(f'资产完整性检查失败: {error}')
    return gaps

if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('intake', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--check', action='store_true', help='只检查缺口，不生成文件')
    mode.add_argument('--verify', action='store_true', help='只读核对已有资产、生成基线及代码定制记录')
    parser.add_argument('--previous', type=Path, help='升级时传入上一版 intake.json，校验版本递增')
    args = parser.parse_args()
    try:
        data = json.loads(args.intake.read_text())
        previous = json.loads(args.previous.read_text()) if args.previous else None
        gaps = verify_intake(data, args.output, previous) if args.verify else validate(data, previous)
        if gaps: raise ValueError('\n'.join(gaps))
        if args.verify: print('生成输入、资产摘要及代码定制记录一致；不代表业务审核或来源确认。')
        elif not args.check: print(compile_intake(data, args.output, previous))
        else: print('材料结构与必填出处检查通过；仍需领域专家审核及 AF lint/replay。')
    except (OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, str(error) + '\n')
