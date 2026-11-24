import type { DomainRule, DomainView } from './types';
import { Markdown } from './Markdown';
import { roleLabel } from './components';
import { metricDisplayName } from './domain-metric-labels';

export function domainNames(data: DomainView): Record<string, string> {
  return Object.fromEntries([
    ...data.knowledge.map(k => [k.id, k.title || '未命名知识']),
    ...data.rules.map(r => [r.id, r.businessMeaning || '未命名规则']),
    ...(data.standards ?? []).map(s => [s.id, s.title]),
    ...Object.entries(data.metrics ?? {}).filter(([id, m]) => m.description || metricDisplayName(id)).map(([id, m]) => [id, m.description || metricDisplayName(id)!]),
    ...data.sections.map(s => [s.key, s.title]),
  ]);
}

/** Translate only declared identifiers. Never infer a policy or a metric name. */
export function readableText(text: string, names: Record<string, string>): string {
  return text.replace(/[A-Za-z][A-Za-z0-9_.-]*/g, token => names[token] || ({ not_evaluable: '无法判定', confirmed: '已确认', pending: '待确认' } as Record<string, string>)[token] || token);
}

export function domainRole(data: DomainView, id: string) {
  return data.roles?.find(r => r.id === id)?.name || roleLabel(id);
}

export function ruleDescription(rule: DomainRule, data: DomainView): string {
  const names = domainNames(data);
  const units: Record<string, string> = { times: '倍', cny: '元', pct: '%', percent: '%', ratio: '', days: '天' };
  const ops: Record<string, string> = { '>': '大于', '>=': '不低于', '<': '小于', '<=': '不高于', '==': '等于', '!=': '不等于' };
  if (rule.check === 'threshold') return `${names[rule.metric ?? ''] || '所用指标（尚未登记中文名称）'} ${ops[rule.op ?? ''] || rule.op} ${rule.value} ${units[rule.unit ?? ''] ?? rule.unit ?? ''}`;
  if (rule.check === 'formula') {
    const inputNames = Object.fromEntries(Object.entries(rule.inputs ?? {}).map(([key, input]) => [key, names[input.metric] || key]));
    return readableText(rule.expr || '未登记计算公式', inputNames).replace(/\*/g, ' × ').replace(/\//g, ' ÷ ');
  }
  return rule.businessMeaning || (rule.assert === 'evidence_locator' ? '引用证据必须标明原文位置，便于核对。' : '检查证据是否满足来源要求。');
}

export function DomainBasis({ id, data, category }: { id: string; data: DomainView; category: string }) {
  const knowledge = data.knowledge.find(k => k.id === id);
  const rule = data.rules.find(r => r.id === id);
  const standard = data.standards?.find(s => s.id === id);
  const names = domainNames(data);
  const title = knowledge?.title || rule?.businessMeaning || standard?.title || `${category}内容尚未登记`;
  const status = knowledge?.status || rule?.status;
  const authority = knowledge?.authority || rule?.authority;
  const source = knowledge?.sourceRef || rule?.sourceRef || standard?.sourceRef;
  return <details className="domain-basis" data-basis-id={id}>
    <summary><span>{title}</span>{status === 'pending' && <span className="status-chip warn">来源待确认</span>}</summary>
    <div className="domain-basis-body">
      {authority && <p className="hint">来源等级：{({ A: 'A 级 · 一手来源', B: 'B 级 · 整理来源', C: 'C 级 · 线索' } as Record<string, string>)[authority] || authority}{status === 'confirmed' ? ' · 已确认' : status === 'pending' ? ' · 需要核对来源与适用范围' : ''}</p>}
      {knowledge && <Markdown text={readableText(knowledge.text, names)} />}
      {rule && <>
        <p><strong>{rule.check === 'formula' ? '计算方法：' : '检查条件：'}</strong>{ruleDescription(rule, data)}</p>
        {(rule.constraints?.length ?? 0) > 0 && <p><strong>适用条件：</strong>{rule.constraints!.map(c => readableText(c, {
          ...names, ...Object.fromEntries(Object.entries(rule.inputs ?? {}).map(([key, input]) => [key, names[input.metric] || key])),
        })).join('；')}</p>}
        <p><strong>未满足时：</strong>{rule.effectiveSeverity === 'error' ? '会阻止相关检查通过，需要修正或补齐依据。' : '显示提示，不能单独据此阻止任务通过。'}</p>
      </>}
      {standard && <>
        <Markdown text={readableText(standard.instruction, names)} />
        {standard.minPeriods > 1 && <p>至少覆盖 {standard.minPeriods} 个期间。</p>}
        {standard.rejectIf?.length > 0 && <p>退回条件：{standard.rejectIf.map(s => readableText(s, names)).join('；')}</p>}
        {standard.notApplicable?.length > 0 && <p>不适用条件：{standard.notApplicable.map(s => readableText(s, names)).join('；')}</p>}
      </>}
      {!knowledge && !rule && !standard && <p>此引用缺少可展示的内容，请在构建与校验中检查，不能仅凭编号确认。</p>}
      <details className="domain-basis-source"><summary>查看原始来源与编号</summary><p>{source || '未登记来源'}</p><code>{id}</code>
        {knowledge && <details><summary>原始文本</summary><Markdown text={knowledge.text} /></details>}
        {rule && <pre>{JSON.stringify({ metric: rule.metric, expr: rule.expr, inputs: rule.inputs, constraints: rule.constraints }, null, 2)}</pre>}
      </details>
    </div>
  </details>;
}
