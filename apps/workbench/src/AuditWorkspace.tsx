import { AgentLabel } from './AgentLabel';
import { useEffect, useRef, useState } from 'react';
import { api, exportAudit } from './api';
import { auditText, auditParagraphs, submissionHighlights, type AuditTerms } from './audit-language';
import { Markdown } from './Markdown';
import type { Snapshot } from './types';

type Overview = {
  cursor:number; historical:boolean; at:string; startedAt:string; taskTitle:string;
  delivery: null | {id:string;number:number;title:string;form:string;createdAt:string;reviewState:string;confirmedBy?:{actorId:string;name:string;at:string};artifactVersionId?:string};
  outcomeCount?:number; deliveryCount?:number; versions:Array<{id:string;title:string;createdAt:string;form:string;number?:number}>; sectionCount:number; reviewedCount:number; limitedSections:number; missingCount:number;
  attention:Array<{id:string;kind:string;title:string;state:string;detail:string;owner:string[];section?:number;action:string}>;
  eventCount:number;keyCount:number;actors:Array<{id:string;name:string}>;recordNote:string;
};
type EventRow={id:string;seq:number;at:string;actor:string;actorRole?:string|null;title:string;subject:string;summary:string;status:string;followup?:{id:string;at:string}};
type Page={terms?:AuditTerms;items:EventRow[];total:number;offset:number;pageSize:number;cursor:number};
type Detail={event:EventRow;terms?:AuditTerms;fields:Array<{label:string;text:string;group?:string}>;related:EventRow[];relatedMayHaveMore:boolean;raw:unknown;type:string;deliveryVersion?:string;causationId?:string;note:string};
const categories=[['key','关键操作'],['review','成果验收'],['decision','答复与授权'],['change','要求与计划变更'],['delivery','报告与交付'],['access','权限记录'],['incident','中断与处置'],['all','全部记录']];
const when=(s:string)=>new Date(s).toLocaleString('zh-CN',{hour12:false});
function useAuditRead<T>(url:string,enabled:boolean,refresh:number){
 const [data,setData]=useState<{key:string;value:T}|null>(null),[error,setError]=useState(''),[retry,setRetry]=useState(0);
 const cache=useRef(new Map<string,T>()); const key=`${url}|${refresh}|${retry}`;
 useEffect(()=>{if(!enabled)return;const c=new AbortController();setError('');const cached=cache.current.get(key);if(cached){setData({key,value:cached});return;}
 api<T>(url,{signal:c.signal}).then(value=>{if(!c.signal.aborted){cache.current.set(key,value);if(cache.current.size>16)cache.current.delete(cache.current.keys().next().value!);setData({key,value});}}).catch(e=>{if(!c.signal.aborted)setError(e.message||'读取失败');});return()=>c.abort();},[key,enabled]);
 return {data:data?.key===key?data.value:null,error,retry:()=>setRetry(x=>x+1)};
}
function AuditRecordDetail({detail,onDelivery}:{detail:Detail;onDelivery:(version?:string)=>void}) {
  const {event,raw,terms = {},type} = detail;
  const payload = raw && typeof raw === 'object' ? raw as Record<string,unknown> : {};
  const format = (s:string) => auditText(s,terms);
  const fields = detail.fields.filter(f=>typeof f.text === 'string' && f.text.trim());
  const groups = new Map<string,Detail['fields']>();
  const primary:Detail['fields'] = [];
  for (const field of fields) {
    if (field.label === '被审查的成果版本') continue;
    // These enums describe the version chain, not the business reason for a return.
    if (['修订原因','本次成果修订原因'].includes(field.label) && ['pre_acceptance','post_acceptance','replanned'].includes(field.text)) continue;
    if (!field.group) primary.push(field);
    else groups.set(field.group,[...(groups.get(field.group)||[]),field]);
  }
  const count = (key:string) => Array.isArray(payload[key]) ? payload[key].length : 0;
  const reviewed = type==='result.reviewed',returned=reviewed && payload.decision==='rework';
  const submitted = type==='result.submitted';
  const title = event.subject ? '《'+format(event.subject)+'》' : '这份成果';
  const highlights = submitted && typeof payload.summary==='string' ? submissionHighlights(payload.summary,terms) : [];
  let decision = '';
  if (submitted) decision = event.actor+' 提交了'+title+'，等待验收。';
  else if (returned) decision = event.actor+' 退回了'+title+'。'+(count('reworkItems')?'本次要求修改 '+count('reworkItems')+' 项。':'');
  else if (reviewed && payload.decision==='accept') decision = event.actor+' 验收通过了'+title+'。';
  else if (type==='permission.granted' || type==='permission.revoked') decision = (type==='permission.granted'?'已授予权限。':'已撤销权限。')+format(event.summary);
  else if (!primary.length) decision = format(event.summary || event.title);

  const shown = new Set<string>();
  const fieldView = (field:Detail['fields'][number],i:number) => {
    const source = field.text.trim();
    const full = format(source);
    const lead = field.label==='提交人说明' || field.label==='提交说明';
    const chunks = auditParagraphs(full);
    // Preserve original Markdown structure for tables and lists.
    const body = /(^|\n)\s*(?:[|#*-]|\d+[.)] )/.test(full) ? full : chunks.join('\n\n');
    const isLong = source.length>260 && (lead || field.label==='验收或退回意见' ||field.label==='原因'||field.label==='修改要求'||field.label==='本次成果修订原因');
    let short = lead ? highlights : [];
    if (!short.length && isLong) {
      // Take complete sentences, preserving conditions and negations.
      const sentences = full.match(/[^。！？\n]+[。！？]?/g)||[];
      short = sentences.slice(0,2).filter(s=>s.trim() && s.length<=200 && !/图表数据|.*提交的版本.*提交的版本|逐项回应中引用/.test(s));
      if (!short.length && lead && count('standardResponses')) {
        short = ['提交人按 '+count('standardResponses')+' 项要求说明了本次工作。'+(count('unresolved')?'提交时还列出了 '+count('unresolved')+' 项需要注意的限制。':'')];
      }
      if (!short.length && reviewed && count('standardReviews')) {
        short = ['验收人记录了 '+count('standardReviews')+' 项检查的依据。可展开分项验收依据，查看每一项的判断。'];
      }
    }
    const label = lead?'这次提交了什么':field.label==='验收或退回意见'?(returned?'退回原因':'验收意见'):format(field.label);
    if(shown.has(label+'|'+source)) return null;
    shown.add(label+'|'+source);
    return <div className="audit-detail-field" key={i}><strong>{label}</strong>
      {isLong || short.length>0 ? <>
        {short.map((s,j)=><Markdown key={j} text={s.trim()}/>)}
        <details className="audit-reading"><summary>{short.length?'阅读完整说明':'阅读具体说明'}</summary><Markdown text={body}/></details>
      </>:<Markdown text={body}/>}
    </div>;
  };
  const related = detail.related.filter(r=>r.id!==event.id);
  return <>
    {decision&&<p className="audit-decision">{decision}</p>}
    {primary.map(fieldView)}
    {[...groups].map(([group,items])=><details className="audit-reading audit-field-group" key={group} open={group==='逐项修改要求' && items.length===1}><summary>{group}（{items.length} 项）</summary>{items.map(fieldView)}</details>)}
    {detail.deliveryVersion&&<button className="link" onClick={()=>onDelivery(detail.deliveryVersion)}>查看这版交付与依据</button>}
    {related.length>0&&<details className="audit-reading"><summary>此前与后续的处理（{related.length} 条）</summary><div className="audit-related">{related.map(r=><div key={r.id}><span>{when(r.at)}</span><strong>{r.title}</strong><span><AgentLabel role={r.actorRole}>{r.actor}</AgentLabel> · {r.status}</span></div>)}</div>{detail.relatedMayHaveMore&&<p>仅列最早的关联记录。</p>}</details>}
    <details className="audit-raw"><summary>查看原始记录数据</summary><pre>{JSON.stringify(raw,null,2)}</pre><small>记录类型：{type}{detail.causationId?' · 关联编号：'+detail.causationId:''}</small></details>
  </>;
}

function AuditMatters({items, historical, onItem}: {
  items: Overview['attention'];
  historical: boolean;
  onItem: (item: Overview['attention'][number]) => void;
}) {
  const limits = items.filter(item => item.kind === 'limitation');
  const actions = items.filter(item => item.kind !== 'limitation');
  return <>
    {actions.length > 0 && <section className="audit-attention">
      <h3>{historical ? '交付时待答复或待核实的事项' : '需要答复或核实的事项'}（{actions.length} 项）</h3>
      {actions.map(item => <article className="audit-attention-row" key={item.id}>
        <div><strong>{item.kind === 'missing' ? '缺少审计依据' : item.title}</strong>
          <Markdown text={item.detail}/>
        </div>
        {!(historical && item.kind === 'request') &&
          <button className="link" onClick={() => onItem(item)}>{item.action}</button>}
      </article>)}
    </section>}
    {limits.length > 0 && <details className="audit-attention">
      <summary className="audit-section-heading"><div>
        <h3>使用报告时要注意什么（{limits.length} 个章节）</h3>
        <p>按章节查看哪些结论有条件、哪些数据仅供参考。这里的说明无需逐条确认。</p>
      </div><span className="link">查看章节</span></summary>
      {limits.map(item => <details className="audit-attention-disclosure" key={item.id}>
        <summary><span><strong>{item.title}</strong><small>{item.detail.split('\n')[0].slice(0,100)}{item.detail.split('\n')[0].length>100?'…':''}</small></span></summary>
        <article className="audit-attention-row"><div><Markdown text={item.detail}/></div>
          <button className="link" onClick={() => onItem(item)}>{item.action}</button>
        </article>
      </details>)}
    </details>}
  </>;
}

export function AuditWorkspace({snap,active,onDelivery,onExecution,onQuestions}:{snap:Pick<Snapshot,'task'|'cursor'|'access'>;active:boolean;onDelivery:(version?:string,section?:number)=>void;onExecution:()=>void;onQuestions:()=>void}){
 const base=`/api/tasks/${encodeURIComponent(snap.task.id)}/audit`;const allowed=snap.access.permissions.includes('audit'),canExport=allowed&&snap.access.permissions.includes('export');
 const [version,setVersion]=useState(''),[category,setCategory]=useState('key'),[search,setSearch]=useState(''),[actor,setActor]=useState(''),[from,setFrom]=useState(''),[to,setTo]=useState(''),[offset,setOffset]=useState(0),[expanded,setExpanded]=useState(''),[exporting,setExporting]=useState(false),[exportData,setExportData]=useState<any>(null),[exportError,setExportError]=useState('');
 const [searchQuery,setSearchQuery]=useState('');useEffect(()=>{const timer=window.setTimeout(()=>setSearchQuery(search),250);return()=>window.clearTimeout(timer);},[search]);
 const params=new URLSearchParams();if(version)params.set('version',version);
 const overviewUrl=`${base}/overview${params.size?`?${params}`:''}`;const overview=useAuditRead<Overview>(overviewUrl,active&&allowed,snap.cursor);
 const filter=new URLSearchParams(params);if(overview.data)filter.set('through',String(overview.data.cursor));filter.set('category',category);if(searchQuery)filter.set('search',searchQuery);if(actor)filter.set('actor',actor);if(from)filter.set('from',new Date(from).toISOString());if(to)filter.set('to',new Date(to).toISOString());filter.set('offset',String(offset));
 const records=useAuditRead<Page>(`${base}/records?${filter}`,active&&allowed&&Boolean(overview.data),snap.cursor);
 if(overview.data)params.set('through',String(overview.data.cursor));
 const details=useAuditRead<Detail>(`${base}/records/${encodeURIComponent(expanded)}?${params}`,Boolean(active&&allowed&&overview.data&&expanded),snap.cursor);
 const data=overview.data,page=records.data; const lastOverview=useRef<Overview|null>(null);if(data)lastOverview.current=data;const scopeData=data||lastOverview.current;
 const historical=Boolean(version);
 const requestExport=async()=>{setExporting(true);setExportError('');try{setExportData(await exportAudit(snap.task.id));}catch(e:any){setExportError(e.message||'导出失败');}finally{setExporting(false);}};
 if(!active)return null;
 return <div className="tab-scroll"><div className="tab-inner audit-workspace">
  <header className="audit-page-head"><div><h2>审计</h2><p>汇总整个任务的决定、验收、变更及处置；可按时间、操作人或成果生成时点追溯。</p></div>{canExport&&<button className="btn" onClick={()=>void requestExport()} disabled={exporting}>{exporting?'正在整理全任务记录…':'导出完整任务审计包'}</button>}</header>
  {!allowed?<section className="audit-access-note"><h3>当前账号没有审计权限</h3><p>任务进度与交付依据仍可在对应页面查看。审计记录仅向获准查看审计的协作者开放。</p></section>:<>
   {overview.error&&<p className="audit-error" role="alert">概览暂时无法读取。<button className="link" onClick={overview.retry}>重新加载</button></p>}
   {!data&&!overview.error&&<p className="audit-loading" role="status">正在读取审计概览…</p>}
    <section className="audit-scope"><div><strong>审计范围</strong><span>{snap.task.title}</span><small>{historical&&data?.delivery?`截至第 ${data.delivery.number} 版交付生成时点 · ${when(data.at)}`:data?`当前记录 · 截至 ${when(data.at)}`:'正在读取所选范围…'}</small></div><label>交付版本<select aria-label="审计版本" value={version} onChange={e=>{setVersion(e.target.value);setActor('');setOffset(0);setExpanded('');}}><option value="">当前任务 · 全部已记录时间</option>{[...(scopeData?.versions||[])].reverse().map((v,i)=><option key={v.id} value={v.id}>{v.title} · 第 {v.number||(scopeData?.versions.length||0)-i} 版 · {when(v.createdAt)}</option>)}</select></label></section>
   {data&&<>

    <section className="audit-overview" aria-label="审计范围概览"><article><strong>{!historical&&data.outcomeCount!==undefined?data.outcomeCount:data.sectionCount?`${data.reviewedCount} / ${data.sectionCount}`:'—'}</strong><span>{!historical&&data.outcomeCount!==undefined?'任务成果总数':'交付模块有验收记录'}</span><small>{!historical&&data.deliveryCount!==undefined?`包含 ${data.deliveryCount} 次交付，修订版分别留存`:'Agent 验收与用户确认分开记录'}</small></article><article><strong>{data.delivery?.reviewState==='confirmed'?'已确认':data.delivery?.reviewState==='pending'?'待用户复核':'未记录'}</strong><span>{historical?'用户对本版交付的确认':'最近交付的确认状态'}</span><small>{data.delivery?.reviewState==='confirmed'&&data.delivery.confirmedBy?.name?`${data.delivery.confirmedBy.name} · ${when(data.delivery.confirmedBy.at)}`:'不影响查看成果与验收意见'}</small></article><article><strong>{data.limitedSections}</strong><span>{historical?'有使用条件的章节':'最近交付中有使用条件的章节'}</span><small>按章节查看结论的适用范围</small></article><article><strong>{data.keyCount.toLocaleString()} 条</strong><span>关键操作记录</span><small>包括成果提交、验收和用户答复等</small></article></section>
    <AuditMatters items={data.attention} historical={historical} onItem={item => {
      if (item.kind === 'request') onQuestions();
      else if (item.kind === 'execution') onExecution();
      else onDelivery(data.delivery?.id, item.section);
    }}/>
   </>}
   <section className="audit-records"><div className="audit-section-heading"><div><h3>决定与处置记录</h3><p>默认显示关键业务操作。可按时间、操作人及事项查找；展开可查看处理理由、影响和后续进展。</p></div></div>
    <div className="audit-filters"><label>记录类型<select aria-label="记录类型" value={category} onChange={e=>{setCategory(e.target.value);setOffset(0);setExpanded('');}}>{categories.map(([v,l])=><option key={v} value={v}>{l}</option>)}</select></label><label>操作人<select aria-label="操作人" value={actor} onChange={e=>{setActor(e.target.value);setExpanded('');setOffset(0);}}><option value="">所有操作人</option>{data?.actors.map(a=><option key={a.id} value={a.id}>{a.name}</option>)}</select></label><label>开始时间<input type="datetime-local" value={from} onChange={e=>{setFrom(e.target.value);setOffset(0);}}/></label><label>结束时间<input type="datetime-local" value={to} onChange={e=>{setTo(e.target.value);setOffset(0);}}/></label><label className="audit-search">关键词<input value={search} placeholder="搜索原始记录内容" onChange={e=>{setSearch(e.target.value);setOffset(0);}}/></label></div>
    {records.error&&<p className="audit-error" role="alert">记录暂时无法读取。<button className="link" onClick={records.retry}>重新加载</button></p>}{!page&&!records.error&&<p className="audit-loading" role="status">正在读取关键记录…</p>}{page&&page.items.length===0&&<p className="audit-empty">当前筛选条件下没有记录。</p>}
    {page?.items.map(item=><article className={`audit-record ${expanded===item.id?'is-open':''}`} key={item.id}><button className="audit-record-head" aria-expanded={expanded===item.id} onClick={()=>setExpanded(expanded===item.id?'':item.id)}><span className="audit-record-date">{when(item.at)}</span><span className="audit-record-body"><strong>{item.title}</strong><small>{item.subject&&`${auditText(item.subject,page.terms)} · `}<AgentLabel role={item.actorRole}>{item.actor}</AgentLabel></small>{item.summary&&<span>{auditText(item.summary,page.terms)}</span>}</span><span className="audit-record-state">{item.status}</span><span>{expanded===item.id?'收起':'查看详情'}</span></button>{expanded===item.id&&<div className="audit-record-detail">{details.error?<p role="alert">详情暂时无法读取。<button className="link" onClick={details.retry}>重试</button></p>:!details.data?<p role="status">正在读取记录详情…</p>:<AuditRecordDetail detail={details.data} onDelivery={onDelivery}/>}</div>}</article>)}
    {page&&page.total>page.pageSize&&<nav className="audit-pagination" aria-label="审计记录分页"><button className="btn" disabled={offset===0} onClick={()=>{setOffset(Math.max(0,offset-page.pageSize));setExpanded('');}}>上一页</button><span>第 {Math.floor(offset/page.pageSize)+1} / {Math.ceil(page.total/page.pageSize)} 页 · 共 {page.total.toLocaleString()} 条</span><button className="btn" disabled={offset+page.pageSize>=page.total} onClick={()=>{setOffset(offset+page.pageSize);setExpanded('');}}>下一页</button></nav>}
   </section>
   {exportError&&<p className="audit-error" role="alert">{exportError}<button className="link" onClick={()=>void requestExport()}>重试导出</button></p>}
   {exportData&&<section className="audit-export-result"><h3>完整任务审计包已生成</h3><p>覆盖整个任务的全部版本，包含 {exportData.files.length} 个文件。文件校验完整性：{exportData.completeness.filesComplete?'未发现缺失或摘要不一致':'发现留存文件缺失或摘要不一致，请查看清单'}。</p><a href={exportData.manifestUrl}>查看导出清单与文件校验结果</a><div>{exportData.files.map((f:any)=><a key={f.path} href={f.url} download>{f.path}</a>)}</div></section>}
  </>}</div></div>;
}
