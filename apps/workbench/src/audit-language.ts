import { metricDisplayName } from './domain-metric-labels';

export type AuditTerms = Record<string, string | { submittedAt: string }>;
const vocabulary: Record<string, string> = {
  CONFIRMED: '已确认', REJECTED: '未获认可', ACCEPTED: '已验收', SUBMITTED: '已提交',
  pre_acceptance: '上次提交后，按验收意见修订。', post_acceptance: '前一版已通过验收，此后又进行了修订。', replanned: '按调整后的计划重新提交。',
  VERIFIED: '已核验', PENDING: '待处理', STALE: '需重新核对', BLOCKED: '受阻',
  not_evaluable: '无法判定', not_applicable: '不适用', not_met: '未满足', met: '已满足',
  pass: '通过', fail: '未通过', checks: '核对项', caption: '图注', series: '图表数据',
  charts: '图表', metric: '指标', claim: '指标结论', claims: '指标结论', finding: '分析结论',
  findings: '分析结论', findingId: '结论编号', findingRefs: '引用的结论', evidenceId: '证据编号',
  evidenceRefs: '引用的证据', dependencyRefs: '引用的前序成果', standardResponses: '逐项回应',
  allowedLiterals: '允许直接引用的数值', standardReviews: '分项验收意见', resultIds: '成果编号',
  resultId: '成果编号', moduleId: '章节编号', CFO: '经营活动现金流', pct: '个百分点',
  bar: '柱状图', ratio: '比例', percent: '百分数', cny: '人民币元', unit: '单位', report: '报告',
  document: '文档', sections: '章节', answer: '答复', scope:'口径', period:'期间', type:'类型',
  title:'标题', label:'标签', data:'数据', column:'列', state:'状态', value:'数值', identifier:'编号',
  requirementVersion:'任务要求版本', planVersion:'计划版本', supersededByFindingId:'替代该结论的新结论',
  claimSelector:'指标选择条件', reworkItems:'需要修改的事项', 'claim.metric':'结论所用指标',
  ROE:'净资产收益率', EBITDA:'息税折旧摊销前利润', FCF:'自由现金流', DPO:'应付账款周转天数',
  af_deliver:'提交交付成果', af_finding_commit:'提交分析结论', af_review_result:'验收成果',
  DELIVERY_MODULES_INCOMPLETE:'报告所需章节尚未全部通过交付检查',
};
const references: Record<string,string> = {
  res: '成果版本', review: '验收记录', find: '分析结论', ev: '证据', exec: '执行记录',
  artv: '文件版本', art: '文件', ct: '工作要求', req: '请求', dlv: '交付版本',
};
const timestamp = (iso:string) => new Date(iso).toLocaleString('zh-CN', {hour12:false});
const word = /https?:\/\/[^\s）)，；、。]+|[A-Za-z][\w]*(?:[.-][A-Za-z0-9_]+)*/g;

// Never expand a name from a different task, translate a URL, or change a financial value.
export function auditText(source:string, terms:AuditTerms = {}):string {
  const parts = source.split(/(https?:\/\/[^\s），；、。]+)/g);
  return parts.map(part => /^https?:\/\//.test(part) ? part : translate(part, terms)).join('');
}

function translate(source:string, terms:AuditTerms) {
  const text = source
    .replace(/authorized recovery by user/g,'用户已授权恢复任务')
    .replace(/supervisor detected idle main with open plan nodes/g,'系统发现仍有计划步骤待处理，已提醒主 Agent 继续')
    .replace(/metric@(\d{4})/g,'$1 年的同一指标')
    .replace(/period=(\d{4})/g,'$1 年').replace(/unit=cny/gi,'单位为人民币元').replace(/type=bar/g,'柱状图')
    .replace(/state=CONFIRMED/g,'状态为已确认')
    .replace(/无独立\s*CONFIRMED\s*(?:claim|结论)/g,'没有单独确认的结论')
    .replace(/(\d)\s*pct\b/g,'$1 个百分点')
    .replace(/\bstandardResponses\.findingRefs\b/g,'逐项回应中引用的结论');
  return text.replace(word, token => {
    if (/^https?:\/\//.test(token)) return token;
    const name = Object.hasOwn(terms,token) ? terms[token] : undefined;
    if (typeof name === 'object') return timestamp(name.submittedAt)+' 提交的版本';
    if (name) return '「'+name.replace(/[。；]$/,'')+'」';
    if (Object.hasOwn(vocabulary,token)) return vocabulary[token];
    const ref = /^([a-z]+)_[a-f0-9]{8,}$/.exec(token);
    if (ref && references[ref[1]]) return references[ref[1]];
    const metric = metricDisplayName(token);
    if (metric) return metric;
    if (/^(OB|STD|K)-[A-Z0-9-]+$/.test(token)) return token.startsWith('K-')?'所引用的业务规则':'该项验收要求';
    return token;
  });
}

// Summarize only distinctions the author explicitly made. Everything else uses
// the recorded wording, with a complete readable account available below it.
export function submissionHighlights(source:string, terms:AuditTerms) {
  if (/低档位/.test(source) && /(?:无独立确认结论|无独立\s*CONFIRMED\s*结论)/.test(source)
      && /仅作量级参考/.test(source) && /最高档位/.test(source) && /不作结论依据/.test(source)) {
    const lines = ['提交人补充说明了不同情景的测算结果可以怎样使用。只有最高档位有已确认的结论。较低档位的金额按同一公式计算，只能用来估计影响大小，不能单独作为结论依据。'];
    // Keep each amount attached to its own condition. Only quote complete pairs.
    const changes = [...source.matchAll(/(毛利|CFO|经营现金流|账期)\s*([+\-－][\d.]+\s*(?:pct|%|天))\s+([\d,.]+\s*亿元)/g)];
    const examples = changes.slice(0,2).map(([,subject,delta,value])=>{
      const direction = /^[－-]/.test(delta) ? '减少' : '增加';
      return (subject==='毛利' && delta.includes('pct')?'毛利率':auditText(subject,terms))+direction+auditText(delta.slice(1),terms)+'时，测算金额为 '+value;
    });
    if (examples.length) lines.push(examples.join('。')+'。');
    if (/金额[^。]*结论均未改动/.test(source)) lines.push('本次只补充说明，原有金额和结论保持不变。');
    return lines;
  }
  const aligned = /(?:只做编号对齐|唯一改动(?:为|是)把?前序(?:结果)?(?:引用|编号)|本轮唯一改动为前序结果编号对齐)/.test(source);
  if (aligned && /不重算/.test(source)) {
    return ['这次更新了本章引用的前序成果版本。提交人沿用了原有业务内容，没有重新计算数值。'];
  }
  return [];
}

export function auditParagraphs(source:string) {
  return source.split(/\n\s*\n|(?<=[。！？])(?=[^」”）\n])|(?<=[；])(?=[^」”）\n])/).map(s=>s.trim()).filter(Boolean);
}
