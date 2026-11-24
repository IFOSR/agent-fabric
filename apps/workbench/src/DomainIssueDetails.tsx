import { Markdown } from './Markdown';
import { metricDisplayName } from './domain-metric-labels';
import type { DomainBuild, DomainReviewDraft, ScenarioPreview } from './types';

type Editable = DomainReviewDraft['editable'];
type Issue = DomainBuild['plan']['issues'][number];
type Threshold = NonNullable<DomainReviewDraft['thresholdQuestions']>[number];
type Diagnostic = ScenarioPreview['validation']['issues'][number];
const fields: Record<string,string> = { business:'业务场景', knowledge:'知识', rules:'规则', delivery:'交付', obligations:'验收要求', build:'构建', modules:'章节', roles:'角色', tools:'可用工具', checkpoints:'检查点', sections:'章节', sourceRef:'来源', inputs:'输入', status:'确认状态', authority:'来源等级', instructions:'交付指引', prompt:'工作指令', text:'正文', name:'名称', expr:'公式', unit:'单位', metric:'指标', op:'比较条件', value:'阈值', question:'待确认问题', params:'参数', completionTarget:'交付目标', key:'标识', goal:'业务目标', description:'职责', whenToUse:'适用范围' };
function metric(e:Editable, id:string) { return e.domainMetrics?.[id]?.description || metricDisplayName(id) || id; }
function related(e:Editable,id:string) {
  const k=e.knowledge.find(k=>k.id===id);
  if(k) return {title:k.title, content:k.text, source:k.sourceRef, status:k.status, authority:k.authority};
  const r=e.rules.find(r=>r.id===id);
  if(r) {
    const text = r.check==='threshold' ? [metric(e,r.metric),r.op,r.value,r.unit].join(' ') :
      r.check==='formula' ? [r.businessMeaning, '计算公式：'+r.expr,
        ...Object.entries(r.inputs??{}).map(([alias,input])=>alias+' = '+metric(e,input.metric)),
        ...(r.constraints??[]).map(c=>'适用条件：'+c)].join('\n\n') : r.businessMeaning;
    return {title:r.businessMeaning,content:text,source:r.sourceRef,status:r.status,authority:r.authority};
  }
  const o=e.delivery.obligations?.find(o=>o.id===id);
  return o && {title:o.title,content:o.instruction,source:o.sourceRef,status:'',authority:''};
}
function excerpt(content:string, message:string) {
  // Prefer a source sentence describing the gap over the document's introduction.
  const parts=content.split(/(?<=[。！？])|\n/).map(s=>s.trim()).filter(s=>s && !s.startsWith('#') && !/^\|?[- :|]+$/.test(s));
  const terms=message.match(/[A-Za-z]+(?:\/[A-Za-z]+)?|[\u4e00-\u9fff]{2}/g)??[];
  const score=(s:string)=>terms.reduce((n,t)=>n+(s.includes(t)?2:0),0)+(/缺少|未定义|未明确|未确认|待确认|不一致|冲突|需确认|歧义/.test(s)?1:0);
  const best=parts.reduce((a,b)=>score(b)>score(a)?b:a,parts[0]??'');
  return best.length>240 ? best.slice(0,240)+'…' : best;
}
function ask(issue:Issue|Threshold) {
  if('ruleIds' in issue) return '这些规则对同一事项使用了不同阈值。请比较下面各来源的条件，选择应采用的比较符和数值。';
  if(/授权|待确认|未确认|尚无.*确认|参考/.test(issue.message) && !/冲突|不一致/.test(issue.message))
    return '哪些条目可用于本场景、适用条件是什么？如只可参考或试算，请明确限制；需要正式采用时请指出授权依据。';
  if(/单位|端点|阈值|分段/.test(issue.message)) return '请明确涉及的指标、单位和分界条件；等于分界值时应按哪一档处理？';
  if(/缺|未定义|不足/.test(issue.message)) return '请明确缺少的条件或资料、补充后的取值或判断方法，以及资料未齐时如何处理。';
  return '针对上述差异，哪份依据适用于当前场景？如果都不适用，请给出正确规则和适用条件。';
}

export function DomainIssueDetails({issue,e}:{issue:Issue|Threshold;e:Editable}) {
  const refs='assetRefs' in issue?issue.assetRefs:issue.ruleIds;
  const rows=refs.map(id=>({id, item:related(e,id)}));
  const findings='findings' in issue ? issue.findings : undefined;
  const sources='sources' in issue ? issue.sources : [];
  const modules='modules' in issue ? e.buildReport?.retainedModules.filter(m=>issue.modules.includes(m.id)).map(m=>m.title) : [];
  const render=(r:typeof rows[number])=>r.item ? <article key={r.id}><h5>{r.item.title||'未命名条目'}</h5>
    {(r.item.status || r.item.authority) && <small>{[r.item.authority && r.item.authority+' 级来源',r.item.status==='pending'?'来源待确认':r.item.status==='confirmed'?'来源已确认':r.item.status].filter(Boolean).join(' · ')}</small>}
    <p>{excerpt(r.item.content,issue.message) || '当前条目未填写正文。'}</p>
    <small>出处：{r.item.source || '未登记，请补充原始资料或条款位置。'}</small>
    {r.item.content && <details><summary>查看完整依据</summary><Markdown text={r.item.content}/></details>}
  </article> : <p key={r.id}>草稿中未找到所引用的条目（{r.id}），请核对引用或补充原件。</p>;
  return <section className="score-gap-guide" aria-label="问题依据"><h4>具体问题与依据</h4>
    {modules?.length ? <small>涉及章节：{modules.join('、')}</small> : null}
    {findings?.map((f,i)=><article key={i}><h5>{f.subject}</h5><p>{f.observation}</p><small>出处：{f.source}</small><p><strong>需要明确：</strong>{f.question}</p></article>)}
    {rows.slice(0,3).map(render)}
    {rows.length>3 && <details><summary>查看其余 {rows.length-3} 项相关内容</summary>{rows.slice(3).map(render)}</details>}
    {!rows.some(r=>r.item) && !findings?.length && <p>这条问题没有可核对的正文或数值，请先补充对应条款及位置。</p>}
    {sources.length>0 && <details open={!rows.some(r=>r.item)}><summary>问题引用的来源（{sources.length}）</summary><ul>{sources.map((s,i)=><li key={i}>{s}</li>)}</ul></details>}
    {!findings?.length && <p><strong>需要明确：</strong>{ask(issue)}</p>}
  </section>;
}

function locate(e:Editable,path:string) {
  let node:unknown=e, assetKey='';
  const labels:string[]=[];
  const parts=path.split('/').slice(1).map(s=>s.replace(/~1/g,'/').replace(/~0/g,'~'));
  for (const [i,key] of parts.entries()) {
    const value:unknown=Array.isArray(node)? (node.find(row=>row?.id===key||row?.key===key) ?? (/^\d+$/.test(key)?node[Number(key)]:undefined)) :
      node && typeof node==='object' && Object.hasOwn(node,key)? (node as Record<string,unknown>)[key] : undefined;
    node=value;
    const obj=node && typeof node==='object'?node as Record<string,unknown>:undefined;
    labels.push(String(obj?.title||obj?.businessMeaning||obj?.name||fields[key]||key));
    if(i===1 && obj?.id && ['rules','knowledge'].includes(parts[0])) assetKey=parts[0]+':'+obj.id;
  }
  const ref=parts[0]==='build' ? related(e,parts[1]) : undefined;
  const record=parts.length===2 && assetKey ? related(e,assetKey.slice(assetKey.indexOf(':')+1)) : ref;
  const issue=parts[0]==='build' ? e.buildReport?.plan.issues.find(x=>x.id===parts.at(-1)) : undefined;
  return {label:ref?.title||issue?.message||labels.join(' › '), value:record ? excerpt(record.content,'') : typeof node==='string'||typeof node==='number'||typeof node==='boolean'?String(node):undefined, assetKey};
}
export function ValidationDetails({errors,e,onEdit}:{errors:Diagnostic[];e:Editable;onEdit:(asset:string)=>void}) {
  return <ul className="domain-review-errors">{errors.map((d,i)=>{
    const target=locate(e,d.pointer);
    return <li key={i}><strong>{target.label || '场景校验'}</strong><p>{d.message}</p>
      {target.value!==undefined && <p>当前值：{target.value || '未填写'}</p>}
      {target.assetKey && <button type="button" className="btn" onClick={()=>onEdit(target.assetKey)}>打开相关条目</button>}
    </li>;
  })}</ul>;
}
