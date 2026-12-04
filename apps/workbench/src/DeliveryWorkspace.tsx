import { AgentLabel } from './AgentLabel';
import { useAgentIdentity } from './agent-identity';
import { Fragment, useEffect, useRef, useState, type ReactNode } from 'react';
import { api } from './api';
import { Markdown } from './Markdown';
import { ReportDownload } from './ReportDownload';
import { NodeResultContent } from './NodeResultContent';
import { metricDisplayName } from './domain-metric-labels';
import type { Snapshot } from './types';

interface Version { seriesId?: string; seriesCurrentId?: string; number?: number; id: string; title: string; form: string; status: string; createdAt: string; artifactVersionId: string | null }
interface Section { index: number; key: string; title: string; status: string; accepted: boolean; conclusion: string; requirement?: string; owners: string[]; contributors?: { name: string; role: string }[]; limitationCount: number; findingCount: number; change?: string }
interface Overview {
  cursor: number; goal: string; currentId?: string; versions: Version[];
  selected: null | Version & { number: number; reviewState: string; confirmedBy?: { name: string; at: string }; reviewReason?: string; summary?: string; limitedReasons?: string[]; text?: string; data?: unknown; checks?: unknown[]; explanations?: string[]; receiptState?: string; requirementVersion?: number; scenarioName?: string; scenarioVersion?: number; scenarioCreatedAt?: string; basisAvailable: boolean };
  sections: Section[]; requests: Array<{ id: string; title: string; body: string }>;
  changes?: Array<{ title: string; kind: string; before?: string; after?: string }>; previousNumber?: number;
}
interface Claim { metric?: string; value?: number; unit?: string; entity?: string; period?: string; scope?: string; derivation?: { expression?: string; inputs?: Record<string, Claim> } }
interface Basis {
  title: string; notices: string[];
  modules: Array<{ id: string; owner: string; ownerRole?: string; requirement: string; limitations: string[]; revisionReason?: string; producedAt?: string; checks?: Array<{ requirement: string; detail: string; status?: string }>; review?: { feedback: string; reviewer: string; reviewerRole?: string; at: string } }>;
  findings: Array<{ id: string; statement: string; claims?: Claim[]; evidence: Array<{ id: string; name: string; quote?: string; locator?: Record<string, unknown>; authority?: string; sourceUrl?: string; materialVersionId?: string; unavailable?: boolean; reason?: string }> }>;
  rules: Array<{ id: string; title: string; check?: string; metric?: string; op?: string; value?: number; expr?: string; inputs?: Record<string, {metric?:string}>; unit?: string; sourceTitle?: string; sourceText?: string; sourceRef?: string; authority?: string; status?: string }>;
  authority?: { primaryHosts?: string[]; nonEvidenceHosts?: string[]; primaryDocTypes?: string[]; materialDefault?: string };
}
const changeLabels: Record<string,string> = { added: '新增', content: '内容更新', basis: '依据或验收记录更新', removed: '已移除' };
const formLabels: Record<string,string> = { report: '报告', document: '文档', answer: '答复', calculation: '计算结果', checklist: '检查清单', material_check: '材料检查', operation: '操作结果' };
const when = (value?: string) => value ? new Date(value).toLocaleString('zh-CN', { hour12: false }) : '未记录时间';
const excerpt = (value: string, length = 140) => value.length > length ? value.slice(0,length) + '…' : value;
/** Older snapshots store limitations as {nodeId, reason}; new ones as text. */
const reasonText = (value: unknown): string => {
  if (typeof value === 'string') return value;
  if (value && typeof value === 'object' && typeof (value as { reason?: unknown }).reason === 'string') return (value as { reason: string }).reason;
  return '';
};

/** Resources are scoped to this mounted task and discarded on account/task change. */
function useRead<T>(url: string, active: boolean, revision: number) {
  const [result,setResult] = useState<{ url: string; revision: number; data: T } | null>(null);
  const [error,setError] = useState('');
  const [retry,setRetry] = useState(0);
  const [pending,setPending] = useState(false);
  const cache = useRef(new Map<string,T>());
  const key = `${url}|${revision}|${retry}`;
  useEffect(() => {
    if (!active) return;
    const controller = new AbortController();
    setError('');
    const cached = cache.current.get(key);
    if (cached) { setResult({url,revision,data:cached}); setPending(false); return; }
    setPending(true);
    api<T>(url,{signal:controller.signal}).then(data => {
      if (!controller.signal.aborted) {
        cache.current.set(key,data);
        if (cache.current.size > 12) cache.current.delete(cache.current.keys().next().value!);
        setResult({url,revision,data});
      }
    }).catch(e => { if (!controller.signal.aborted) setError(e.message || '读取失败'); })
      .finally(() => { if (!controller.signal.aborted) setPending(false); });
    return () => controller.abort();
  },[url,active,revision,retry]);
  return {data:result?.url === url ? result.data : null, error, pending:pending || (active && (result?.url !== url || result.revision !== revision)), retry:()=>setRetry(v=>v+1)};
}
function Disclosure({ title, children, className = '' }: {title: ReactNode; children: ReactNode; className?: string}) {
  const [open,setOpen]=useState(false);
  return <details className={className} onToggle={e=>setOpen(e.currentTarget.open)}><summary>{title}</summary>{open && children}</details>;
}
function ReadError({ retry }: {retry:()=>void}) { return <p className="delivery-error" role="alert">内容暂未读取成功。<button className="link" onClick={retry}>重新加载</button></p>; }

export function DeliveryWorkspace({focus,snap,active,canOperate,busy,confirming,canConfirm,onConfirm,onRevise,onQuestions,onAudit,onMaterials,onExecution}: {
  focus?:{version:string;section?:number;token:number}; snap: Pick<Snapshot,'task'|'cursor'|'reportReview'>; active: boolean; canOperate: boolean; busy: boolean; confirming?: boolean; canConfirm: boolean;
  onConfirm:()=>void; onRevise:(context?:string)=>void; onQuestions:()=>void; onAudit:()=>void; onMaterials:()=>void; onExecution:()=>void;
}) {
  const [chosen,setChosen]=useState(focus?.version||'');
  const [section,setSection]=useState<number | null>(focus?.section??null);
  const base=`/api/tasks/${encodeURIComponent(snap.task.id)}`;
  const resource=useRead<Overview>(`${base}/deliveries/overview${chosen ? `?version=${encodeURIComponent(chosen)}`:''}`,active,snap.cursor);
  const data=resource.data;
  const selected=data?.selected;
  const delivery=selected && selected.artifactVersionId && selected.artifactVersionId===snap.reportReview?.versionId && snap.reportReview?.state==='confirmed'
    ? {...selected,reviewState:'confirmed'} : selected;
  const historical=Boolean(delivery && delivery.id!==(delivery.seriesCurrentId||data?.currentId));
  const series = new Map<string,Version[]>();
  for(const version of data?.versions||[]){const key=version.seriesId||'legacy';series.set(key,[...(series.get(key)||[]),version]);}
  const selectDelivery=(id:string)=>{setChosen(id);setSection(null);setFull(false);};
  const [full,setFull]=useState(false);
  if (!active) return null;
  return <div className="tab-scroll"><div className="tab-inner delivery-workspace">
    <header className="delivery-page-head"><div><h2>交付与依据</h2><p>汇总整个任务的交付成果；每份成果分别保留修订版本与采用的依据。</p></div><div className="option-row"><button className="link" onClick={onMaterials}>全部材料</button><button className="link" onClick={onAudit}>审计记录</button></div></header>
    {resource.error && <ReadError retry={resource.retry} />}
    {!data && !resource.error && <div className="delivery-loading" role="status">正在读取交付概览…</div>}
    {data && <>
      {series.size>0&&<section className="task-delivery-catalog" aria-label="本任务全部成果"><div className="panel-head"><h3>本任务全部成果</h3><span className="hint">{series.size} 份成果 · {data.versions.length} 次交付</span></div><div className="task-delivery-items">
        {[...series.entries()].reverse().map(([id,versions])=>{const latest=versions.at(-1)!;return <button key={id} type="button" aria-pressed={(delivery?.seriesId||'legacy')===id} className={`task-delivery-item ${(delivery?.seriesId||'legacy')===id?'selected':''}`} onClick={()=>selectDelivery(latest.id)}><strong>{latest.title}</strong><span>{formLabels[latest.form]||'成果'} · {versions.length} 个版本</span><small>{when(latest.createdAt)}</small></button>;})}
      </div></section>}

      <section className="delivery-hero" aria-label="本次交付">
        <div className="delivery-hero-top"><span className="delivery-eyebrow">{historical ? '本成果的历史版本' : '所选成果'}</span>
          {data.versions.length>0 && <label className="delivery-version-label">交付版本<select aria-label="交付版本" value={chosen || data.currentId || ''} onChange={e=>{setChosen(e.target.value===data.currentId?'':e.target.value);setSection(null);setFull(false);}}>
            {[...(series.get(delivery?.seriesId||'legacy')||[])].reverse().map((v,i,vs)=><option key={v.id} value={v.id}>第 {v.number||vs.length-i} 版{v.id===(delivery?.seriesCurrentId||data.currentId)?' · 最新':''} · {when(v.createdAt)}</option>)}
          </select></label>}
        </div>
        {delivery ? <>
          <h3>{delivery.title}</h3>
          <div className="delivery-meta"><span>{formLabels[delivery.form] || '成果'} · 第 {delivery.number} 版</span><span>{when(delivery.createdAt)}</span>
            <span className={`pill tone-${delivery.reviewState==='confirmed'?'ok':'neutral'}`}>{delivery.reviewState==='confirmed'?'用户已确认':delivery.status==='NEEDS_REVIEW'?'需要重新复核':historical?'历史版本':delivery.reviewState==='pending'?'已生成 · 待用户复核':delivery.status==='DELIVERED'?'已交付':'已生成'}</span>
            {resource.pending && <span role="status">正在更新…</span>}
          </div>
          {historical && <p className="delivery-notice">正在查看第 {delivery.number} 版，以下结论与依据均对应这一版。<button className="link" onClick={()=>{setChosen(delivery.seriesCurrentId||'');setSection(null);setFull(false);}}>返回本成果最新版</button></p>}
          {delivery.summary && <DeliverySummary key={delivery.id} text={delivery.summary}/>}
          <div className="delivery-actions">
            {delivery.artifactVersionId && <><button className="btn primary" onClick={()=>setFull(!full)} aria-expanded={full}>{full?'收起全文':'阅读成果'}</button><ReportDownload taskId={snap.task.id} versionId={delivery.artifactVersionId} label="下载成果" /></>}
            {!historical && <button className="btn" disabled={!canOperate || busy || resource.pending} onClick={()=>onRevise(`「${delivery.title}」第 ${delivery.number} 版`)}>提出修改</button>}
            {!historical && delivery.reviewState==='pending' && !['NEEDS_REVIEW','SUPERSEDED'].includes(delivery.status) && delivery.artifactVersionId===snap.reportReview?.versionId && <button className="btn" disabled={!canOperate || !canConfirm || busy || resource.pending} onClick={onConfirm}>{confirming ? '正在保存确认…' : '确认交付无误'}</button>}
          </div>
          {delivery.confirmedBy && <p className="hint">确认人：{delivery.confirmedBy.name} · {when(delivery.confirmedBy.at)}</p>}
          {delivery.text && <Markdown text={delivery.text} />}
          {delivery.data != null && <StructuredContent value={delivery.data} />}
          {!!delivery.checks?.length&&<div className="delivery-checks"><h4>材料检查结果</h4><StructuredContent value={delivery.checks}/></div>}
          {!!delivery.explanations?.length&&<Disclosure title="计算与核验说明">{delivery.explanations.map((explanation,i)=><Markdown key={i} text={explanation}/>)}</Disclosure>}
          {delivery.receiptState&&<p>操作回执：{({SUCCEEDED:'执行成功',COMPLETED:'执行完成',FAILED:'执行失败',PENDING:'等待处理'} as Record<string,string>)[delivery.receiptState]||delivery.receiptState}</p>}
          {delivery.reviewReason && <div className="delivery-notice"><strong>本版复核说明</strong><Markdown text={delivery.reviewReason}/></div>}
          {!!delivery.limitedReasons?.length && <div className="delivery-notice"><strong>使用范围与限制</strong>{delivery.limitedReasons.map((reason,i)=><Markdown key={i} text={reasonText(reason)}/>)}</div>}
          <div className="delivery-coverage"><strong>{data.sections.length ? `${data.sections.length} 项交付内容`:'请结合成果原文核对交付范围'}</strong>{data.sections.length>0 && <span>{data.sections.filter(s=>s.accepted).length} 项有 Agent 验收记录{data.sections.some(s=>s.status!=='done')?' · 部分内容需进一步核对':''} · 用户确认另行记录</span>}</div>
          {data.sections.some(s=>s.limitationCount>0)&&<p className="delivery-scope-note">本版保留了适用限制与待补材料，验收通过不代表所有事实已核实。下方各章标明具体事项，可展开核对后决定是否使用。</p>}
          <Disclosure title="本版任务要求与业务场景" className="delivery-context">
            <p className="hint">任务初始要求</p><Markdown text={data.goal}/>
            <p>{delivery.requirementVersion ? `本版采用需求第 ${delivery.requirementVersion} 版。`: '本版未记录需求版本。'} 各章节的具体要求可在下方展开核对。</p>
            <p>{delivery.basisAvailable ? `${delivery.scenarioName || '业务场景'} · 第 ${delivery.scenarioVersion} 版 · 保存于 ${when(delivery.scenarioCreatedAt)}`:'本版未记录完整业务场景快照，无法可靠还原当时的全部规则。'}</p>
          </Disclosure>
          {data.previousNumber && <Disclosure title={`相对第 ${data.previousNumber} 版的变化 · ${data.changes?.length || 0} 项`} className="delivery-context">
            {data.changes?.length ? data.changes.map((change,i)=><article className="delivery-diff" key={i}><strong>{change.title}</strong><span className="pill tone-warn">{changeLabels[change.kind]}</span>{change.before && <div><small>上一版</small><Markdown text={change.before}/></div>}{change.after && <div><small>本版</small><Markdown text={change.after}/></div>}</article>) : <p>已记录的章节内容与依据未发生变化。</p>}
          </Disclosure>}
          {full && delivery.artifactVersionId && <ReportBody key={delivery.id} base={base} versionId={delivery.artifactVersionId}/>}
        </> : <><h3>成果尚未生成</h3><p>生成后可在这里阅读成果、核对结论依据并确认交付。</p><button className="btn" onClick={onExecution}>查看执行进展</button><Disclosure title="查看本次任务要求"><Markdown text={data.goal}/></Disclosure></>}
      </section>
      {data.requests.length>0 && <section className="delivery-todos" aria-label="需要你处理"><div className="panel-head"><h3>需要你处理</h3><span className="hint">当前任务待答复 · {data.requests.length} 项</span></div>{data.requests.map(request=><article key={request.id}><strong>{request.title}</strong><Markdown text={request.body}/><button className="btn" disabled={!canOperate} onClick={onQuestions}>前往答复</button></article>)}</section>}
      {delivery && <section className="delivery-conclusions" aria-label="关键结论与依据"><div className="panel-head"><div><h3>关键结论与依据</h3><p className="hint">按交付内容核对。展开后查看具体要求、结论原文、适用规则和材料依据。</p></div></div>
        {data.sections.length===0 && <p className="empty">本版没有保存章节依据索引，可先阅读成果原文，或查看审计记录。</p>}
        {data.sections.map(item => <DeliverySection key={`${delivery.id}:${item.key}`} item={item} open={section===item.index} onToggle={()=>setSection(section===item.index?null:item.index)}>
          {section===item.index && <div id={`delivery-basis-${item.index}`}><SectionBasis key={`${delivery.id}:${item.index}`} base={base} taskId={snap.task.id} versionId={delivery.id} revision={snap.cursor} section={item} canRevise={!historical&&canOperate&&!busy&&!resource.pending} onRevise={()=>onRevise(`「${delivery.title}」第 ${delivery.number} 版的「${item.title}」`)}/></div>}
        </DeliverySection>)}
      </section>}
    </>}
  </div></div>;
}

function DeliverySection({ item, open, onToggle, children }: { item: Section; open: boolean; onToggle: () => void; children: ReactNode }) {
  const contributors = item.contributors;
  const style = useAgentIdentity()(contributors?.length === 1 ? contributors[0].role : undefined);
  return (
    <article className={`delivery-section${open ? ' is-open' : ''}${style ? ' agent-output' : ''}`} style={style}>
      <button className="delivery-section-toggle" aria-expanded={open} aria-controls={`delivery-basis-${item.index}`} onClick={onToggle}>
        <span className="delivery-section-number">{String(item.index + 1).padStart(2, '0')}</span>
        <span className="delivery-section-main">
          <strong>{item.title}</strong>
          {(contributors?.length || item.owners.length) > 0 && <small>
            产出：{contributors?.length ? contributors.map(({ name, role }, index) => (
              <Fragment key={`${role}:${name}`}>{index > 0 && '、'}<AgentLabel role={role}>{name}</AgentLabel></Fragment>
            )) : item.owners.join('、')}
          </small>}
          <span>{item.conclusion ? excerpt(item.conclusion) : '本版没有单独的结论摘要，请展开核对或阅读成果原文。'}</span>
          {item.limitationCount > 0 && <small>{item.limitationCount} 项适用限制，展开查看</small>}
        </span>
        <span className="delivery-section-status">
          {item.change && <span className="pill tone-warn">{changeLabels[item.change]}</span>}
          <span className={`pill tone-${item.accepted ? 'ok' : 'neutral'}`}>{item.accepted ? 'Agent 已验收' : item.status === 'pending' ? '待补充' : '验收记录待核对'}</span>
          <span>{open ? '收起 −' : '查看依据 ＋'}</span>
        </span>
      </button>
      {children}
    </article>
  );
}

function DeliverySummary({text}:{text:string}) {
  const [expanded,setExpanded]=useState(false);
  return <div className="delivery-summary">
    <Markdown text={expanded ? text : excerpt(text,240)}/>
    {text.length>240&&<button className="link" type="button" aria-expanded={expanded} onClick={()=>setExpanded(value=>!value)}>{expanded?'收起交付说明':'展开完整交付说明'}</button>}
  </div>;
}

function ReportBody({base,versionId}: {base:string; versionId:string}) {
  const [text,setText]=useState<string|null>(null);const [error,setError]=useState(false);const [retry,setRetry]=useState(0);
  useEffect(()=>{const controller=new AbortController();setError(false);
    fetch(`${base}/artifacts/${encodeURIComponent(versionId)}?inline=1`,{signal:controller.signal}).then(async res=>{if(!res.ok)throw new Error();return res.text();}).then(t=>{if(!controller.signal.aborted)setText(t);}).catch(()=>{if(!controller.signal.aborted)setError(true);});
    return()=>controller.abort();
  },[base,versionId,retry]);
  return <div className="delivery-report">{error?<ReadError retry={()=>setRetry(v=>v+1)}/>:text===null?<p role="status">正在读取这一版成果…</p>:<Markdown text={text}/>}</div>;
}
function SectionBasis({base,taskId,versionId,revision,section,canRevise,onRevise}:{base:string;taskId:string;versionId:string;revision:number;section:Section;canRevise:boolean;onRevise:()=>void}) {
  const resource=useRead<Basis>(`${base}/deliveries/basis?version=${encodeURIComponent(versionId)}&section=${section.index}`,true,revision);
  const data=resource.data;
  return <div className="delivery-basis">{resource.error?<ReadError retry={resource.retry}/>:!data?<p role="status">正在读取本章采用的依据…</p>:<>
    {data.notices.map((notice,i)=><p className="delivery-notice" key={i}>{notice}</p>)}
    <div className="delivery-basis-intro"><div><h4>交付要求</h4><Markdown text={section.requirement || data.modules[0]?.requirement || '本版未单独记录章节要求，请结合任务要求与成果原文核对。'}/></div>{canRevise&&<button className="btn" onClick={onRevise}>对本章提出修改</button>}</div>
    {data.modules.some(m=>m.limitations.length>0)&&<div className="delivery-limitations"><h4>本章适用限制与缺口</h4><p className="hint">以下为本版保留事项，请结合涉及的结论判断使用范围；需要补充或修改时，可对本章提出要求。</p>{data.modules.flatMap(m=>m.limitations).slice(0,3).map((item,i)=><div key={i}><Markdown text={item}/></div>)}{data.modules.flatMap(m=>m.limitations).length>3&&<Disclosure title={`查看其余 ${data.modules.flatMap(m=>m.limitations).length-3} 项具体限制`}>{data.modules.flatMap(m=>m.limitations).slice(3).map((item,i)=><div key={i}><Markdown text={item}/></div>)}</Disclosure>}</div>}
    <h4>结论及事实依据</h4>
    {data.findings.length===0&&<p className="hint">本章未保存可展开的结论记录。</p>}
    {data.findings.map((finding,i)=><Disclosure key={finding.id} className="delivery-finding" title={<><span>{String(i+1).padStart(2,'0')}</span><span>{excerpt(finding.statement,110)}</span></>}>
      <Markdown text={finding.statement}/>
      {!!finding.claims?.length&&<div className="delivery-table-wrap"><table><thead><tr><th>事实 / 指标</th><th>数值</th><th>期间与口径</th><th>核对</th></tr></thead><tbody>{finding.claims.map((claim,j)=><tr key={j}><td>{metricDisplayName(claim.metric||'')||`事实取值 ${j+1}`}</td><td>{claim.value} {claim.unit==='times'?'倍':claim.unit}</td><td>{[claim.entity,claim.period,claim.scope].filter(Boolean).join(' · ')}</td><td><ClaimTrace claim={claim}/></td></tr>)}</tbody></table></div>}
      <div className="delivery-evidence-list">{finding.evidence.map(e=><article key={e.id} className="delivery-evidence"><div className="panel-head"><strong>{e.name}</strong>{e.authority&&<span className="pill tone-neutral">{e.authority} 级来源</span>}</div>{e.unavailable?<p className="delivery-notice">{e.reason}</p>:<><blockquote>{e.quote}</blockquote><p className="hint">原文位置：{locator(e.locator)}</p><div className="option-row">{e.sourceUrl&&/^https?:\/\//i.test(e.sourceUrl)&&<a href={e.sourceUrl} target="_blank" rel="noreferrer">打开发布来源</a>}{e.materialVersionId&&<a href={`${base}/artifacts/${encodeURIComponent(e.materialVersionId)}?inline=1`} target="_blank" rel="noreferrer">查看留存原文</a>}</div></>}</article>)}</div>
    </Disclosure>)}
    {data.rules.length>0&&<Disclosure className="delivery-context" title={`本章记录的业务规则 · ${data.rules.length} 条`}>{data.rules.map(rule=><article className="delivery-rule" key={rule.id}><strong>{rule.title || '本版业务规则'}</strong>{rule.check==='compare'&&<p>{metricDisplayName(rule.metric||'')||'本项指标'} {({'>':'大于','>=':'不低于','<':'小于','<=':'不高于','==':'等于','!=':'不等于'} as Record<string,string>)[rule.op||'']||rule.op} {rule.value} {rule.unit}</p>}{rule.expr&&<><p>计算公式：{rule.expr}</p>{Object.entries(rule.inputs||{}).map(([variable,input])=><p key={variable}>{variable}：{metricDisplayName(input.metric||'')||input.metric||'本版公式输入'}</p>)}</>}{rule.sourceTitle&&<p>规则出处：{rule.sourceTitle}</p>}{rule.sourceText&&<Disclosure title="查看规则原文"><Markdown text={rule.sourceText}/>{rule.sourceRef&&<p>{rule.sourceRef}</p>}</Disclosure>}</article>)}</Disclosure>}
    <SourcePolicy policy={data.authority}/>
    {data.modules.map(module=><Disclosure className="delivery-context" key={module.id} title={<>产出与验收记录 · <AgentLabel role={module.ownerRole}>{module.owner}</AgentLabel></>}>
      <p>产出：<AgentLabel role={module.ownerRole}>{module.owner}</AgentLabel>{module.producedAt ? ` · ${when(module.producedAt)}`:''}</p>{module.revisionReason&&<><strong>本次修订原因</strong><Markdown text={module.revisionReason}/></>}{module.review?<><p>验收：<AgentLabel role={module.review.reviewerRole}>{module.review.reviewer}</AgentLabel> · {when(module.review.at)}</p><Markdown text={module.review.feedback}/></>:<p>本版未记录独立验收意见；请结合成果与审计记录核对。</p>}
      {!!module.checks?.length&&<Disclosure title="查看具体检查要求">{module.checks.map((check,i)=><div className="delivery-check" key={i}><strong>{check.requirement}</strong><Markdown text={check.detail||''}/></div>)}</Disclosure>}
      <NodeResultContent taskId={taskId} resultId={module.id}/>
    </Disclosure>)}
  </>}</div>;
}
function locator(value?:Record<string,unknown>) {
  if(!value)return '本版未记录页码或段落';
  const labels:Record<string,string>={page:'页码',pageNumber:'页码',line:'行',startLine:'起始行',endLine:'结束行',section:'章节',table:'表格',sheet:'工作表',cell:'单元格',start:'起始位置',end:'结束位置'};
  const items=Object.entries(value).filter(([k,v])=>labels[k]&&(typeof v==='string'||typeof v==='number')).map(([k,v])=>`${labels[k]} ${v}`);
  return items.join(' · ')||'请按上方摘录在留存原文中定位';
}
function ClaimTrace({claim}:{claim:Claim}) {
  return <Disclosure title={claim.derivation?'计算过程':'指标说明'}>
    <p>{metricDisplayName(claim.metric||'')||'本版记录的取值'}：{claim.value} {claim.unit}</p>
    {claim.derivation&&<><p>公式：{claim.derivation.expression}</p>{Object.entries(claim.derivation.inputs||{}).map(([variable,input])=><div key={variable}><p>{variable} · {metricDisplayName(input.metric||'')||'输入项'} = {input.value} {input.unit} · {input.period} · {input.scope}</p>{input.derivation&&<ClaimTrace claim={input}/>}</div>)}</>}
    {claim.metric&&!metricDisplayName(claim.metric)&&<p className="hint">原始指标名称：{claim.metric}</p>}
  </Disclosure>;
}
function SourcePolicy({policy}:{policy?:Basis['authority']}) {
  return <Disclosure title="如何理解 A / B / C 级来源" className="delivery-context">
    <p>等级说明来源类型。材料是否足以支撑某个结论，还需要结合原文、适用期间与口径核对。</p>
    <dl className="delivery-source-policy"><dt>A 级 · 一手来源</dt><dd>原始发布机构、监管方或官方登记渠道发布的一手资料。以下是本版业务场景记录的一手来源域名及其子域名。</dd><dt>B 级 · 整理来源</dt><dd>机构整理、媒体转述等资料，需要结合原始出处核验；具体适用范围以本版规则为准。</dd><dt>C 级 · 线索或待核实来源</dt><dd>用于查找原文或说明假设，不能单独作为已核实事实。试算结果应保留假设和适用限制。</dd></dl>
    {policy?<><strong>A 级来源域名</strong><div className="delivery-hosts">{policy.primaryHosts?.map(host=><span key={host}>{host}</span>)}</div><strong>C 级线索域名</strong><div className="delivery-hosts">{policy.nonEvidenceHosts?.map(host=><span key={host}>{host}</span>)}</div><p>上传材料优先采用已登记来源和原始发布链接。仅凭文件名不能认定为一手来源；普通材料默认等级为 {policy.materialDefault || '未记录'}。</p>{!!policy.primaryDocTypes?.length&&<p>需核验原始出处的文件类型：{policy.primaryDocTypes.join('、')}。</p>}</>:<p>本版未保存来源分级政策，无法还原当时的域名清单。</p>}
  </Disclosure>;
}
function StructuredContent({value}:{value:unknown}) {
  if(value===null||value===undefined)return null;
  if(typeof value==='string')return <Markdown text={value}/>;
  if(typeof value==='number'||typeof value==='boolean')return <span>{String(value)}</span>;
  if(Array.isArray(value))return <div>{value.map((item,i)=><div key={i}><StructuredContent value={item}/></div>)}</div>;
  if(typeof value==='object')return <dl className="delivery-structured">{Object.entries(value).map(([key,item])=><div key={key}><dt>{({metrics:'指标',value:'取值',unit:'单位',period:'期间',scope:'口径',entity:'主体',title:'事项',status:'状态',summary:'结论',note:'说明',items:'检查事项',item:'检查项',name:'名称',result:'结果',detail:'说明',conclusion:'结论',metric:'指标'} as Record<string,string>)[key]||metricDisplayName(key)||key}</dt><dd><StructuredContent value={item}/></dd></div>)}</dl>;
  return null;
}
