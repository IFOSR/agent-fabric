import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { api, ApiError } from './api';
import { PlanGraph } from './components';
import type { Snapshot, ChatSnapshot } from './types';

type Plan = { version: number; createdAt: string; messageId?: string; question?: string; messageAt?: string; association: string; nodeCount: number; doneCount: number };
type History = { currentVersion?: number; plans: Plan[] };
type Graph = Pick<Snapshot,'plan'|'executions'|'results'|'findings'|'requests'|'artifacts'|'reportReview'> & { captured: boolean; asOf: string };
const when = (at?: string) => at ? new Date(at).toLocaleString('zh-CN', {hour12:false}) : '';
const questionTime = (at?: string) => at ? new Date(at).toLocaleString('zh-CN', {month:'long',day:'numeric',hour:'2-digit',minute:'2-digit',hour12:false}) : '';
type Conversation = { id: string; plans: Plan[]; latest: Plan };

function ConversationPicker({items,selected,currentVersion,onSelect}: {
  items:Conversation[]; selected?:Conversation; currentVersion?:number; onSelect:(version:number|null)=>void;
}) {
  const [open,setOpen]=useState(false);
  const root=useRef<HTMLDivElement>(null);
  const trigger=useRef<HTMLButtonElement>(null);
  const options=useRef<Array<HTMLButtonElement|null>>([]);
  const menuId=useId();
  const selectedIndex=Math.max(0,items.findIndex(item=>item.id===selected?.id));
  useEffect(()=>{
    if(!open)return;
    options.current[selectedIndex]?.focus();
    const close=(event:PointerEvent)=>{if(!root.current?.contains(event.target as Node))setOpen(false);};
    document.addEventListener('pointerdown',close);
    return()=>document.removeEventListener('pointerdown',close);
  },[open,selectedIndex]);
  const choose=(item:Conversation)=>{
    onSelect(item.latest.version===currentVersion?null:item.latest.version);
    setOpen(false);trigger.current?.focus();
  };
  return <div className="conversation-picker" ref={root} onBlur={event=>{if(!event.currentTarget.contains(event.relatedTarget))setOpen(false);}}>
    <button ref={trigger} className="conversation-picker-trigger" type="button" aria-label="选择提问" aria-haspopup="listbox" aria-expanded={open} aria-controls={menuId}
      onClick={()=>setOpen(value=>!value)} onKeyDown={event=>{if(['ArrowDown','ArrowUp'].includes(event.key)){event.preventDefault();setOpen(true);}}}>
      <span className="conversation-picker-value"><strong>{selected?.latest.question||'当前执行'}</strong><small>{selected?questionTime(selected.latest.messageAt||selected.latest.createdAt):'选择提问，查看对应的执行过程'}</small></span>
      {selected?.latest.version===currentVersion&&<span className="conversation-current-tag">当前</span>}
      <svg className={open?'is-open':''} viewBox="0 0 20 20" width="20" height="20" fill="none" aria-hidden="true"><path d="m5 7.5 5 5 5-5" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round"/></svg>
    </button>
    {open&&<div id={menuId} className="conversation-picker-menu" role="listbox" aria-label="任务中的提问" onKeyDown={event=>{
      const index=options.current.indexOf(document.activeElement as HTMLButtonElement);
      let next=index;
      if(event.key==='ArrowDown')next=(index+1)%items.length;
      else if(event.key==='ArrowUp')next=(index-1+items.length)%items.length;
      else if(event.key==='Home')next=0;
      else if(event.key==='End')next=items.length-1;
      else if(event.key==='Escape'){event.preventDefault();setOpen(false);trigger.current?.focus();return;}
      else return;
      event.preventDefault();options.current[next]?.focus();
    }}>
      {items.map((item,index)=><button key={item.id} ref={element=>{options.current[index]=element;}} type="button" role="option" aria-selected={item.id===selected?.id} tabIndex={-1} onClick={()=>choose(item)}>
        <span className="conversation-choice-check" aria-hidden="true">{item.id===selected?.id?'✓':''}</span>
        <span className="conversation-picker-value"><strong>{item.latest.question||'未记录关联提问的执行'}</strong><small>{questionTime(item.latest.messageAt||item.latest.createdAt)}</small></span>
        {item.latest.version===currentVersion&&<span className="conversation-current-tag">当前</span>}
      </button>)}
      {!items.length&&<p className="hint">还没有可选择的历史提问</p>}
    </div>}
  </div>;
}

export function ExecutionWorkspace({snap,active,reviewer,onQuestions,reviewPanel}: {
  snap: Snapshot | ChatSnapshot; active: boolean; reviewer: string; onQuestions:()=>void; reviewPanel:ReactNode;
}) {
  const [history,setHistory]=useState<History>({plans:[]});
  const [selected,setSelected]=useState<number|null>(null);
  const [graph,setGraph]=useState<{version:number;data:Graph}|null>(null);
  const [error,setError]=useState('');
  const [historyUnavailable,setHistoryUnavailable]=useState(false);
  const [indexError,setIndexError]=useState('');
  const [loading,setLoading]=useState(false);
  const [retry,setRetry]=useState(0);
  const cache=useRef(new Map<number,Graph>());
  const base=`/api/tasks/${encodeURIComponent(snap.task.id)}/execution-history`;
  // A new plan changes the small index. Token/tool events do not reload history.
  useEffect(()=>{
    if(!active)return;
    const controller=new AbortController();
    let retryTimer: ReturnType<typeof setTimeout> | undefined;
    api<History>(base,{signal:controller.signal}).then(data=>{
      if(!controller.signal.aborted){setHistory({plans:data.plans||[],currentVersion:data.currentVersion});setIndexError('');setHistoryUnavailable(false);}
    }).catch(e=>{
      if(controller.signal.aborted)return;
      if(e instanceof ApiError && e.status===404 && !e.code){
        setHistoryUnavailable(true);setIndexError('');setSelected(null);
        retryTimer=setTimeout(()=>setRetry(n=>n+1),15000);
      }else{setHistoryUnavailable(false);setIndexError(e.message||'历史记录读取失败');}
    });
    return()=>{controller.abort();clearTimeout(retryTimer);};
  },[active,base,snap.plan?.version,retry]);
  useEffect(()=>{
    if(!active||selected===null)return;
    const controller=new AbortController();
    setError('');
    const saved=cache.current.get(selected);
    if(saved){setGraph({version:selected,data:saved});setLoading(false);return;}
    setLoading(true);
    api<Graph>(`${base}?version=${selected}`,{signal:controller.signal}).then(data=>{
      if(!controller.signal.aborted){cache.current.set(selected,data);if(cache.current.size>10)cache.current.delete(cache.current.keys().next().value!);setGraph({version:selected,data});}
    }).catch(e=>{if(!controller.signal.aborted)setError(e.message||'执行图读取失败');})
      .finally(()=>{if(!controller.signal.aborted)setLoading(false);});
    return()=>controller.abort();
  },[active,base,selected,retry]);
  if(!active)return null;
  const groups=new Map<string,Plan[]>();
  for(const plan of history.plans){const key=plan.messageId||`unlinked-${plan.version}`;groups.set(key,[...(groups.get(key)||[]),plan]);}
  const selectedPlan=history.plans.find(p=>p.version===(selected??history.currentVersion));
  const conversations:Conversation[]=[...groups.entries()].reverse().map(([id,plans])=>({id,plans,latest:plans[plans.length-1]}));
  const conversation=conversations.find(item=>item.plans.some(plan=>plan.version===selectedPlan?.version));
  const selectPlan=(version:number|null)=>{setSelected(version);setError('');};
  const historical=selected!==null;
  const saved=graph?.version===selected?graph.data:null;
  const current={results:[],findings:[],...snap} as Snapshot;
  const view=historical&&saved?{...current,...saved,task:{...snap.task,status:'HISTORICAL'},historicalGraph:true}:current;
  return <div className="tab-scroll"><div className="tab-inner execution-workspace">
    <header className="tab-section-head"><div><h2>执行图</h2><p>查看本任务不同对话的执行过程。交付与依据、审计和材料始终汇总整个任务。</p></div></header>
    {!historyUnavailable&&<section className="execution-conversation" aria-label="选择对话执行图">
      <div className="execution-conversation-heading"><span>查看哪次提问的执行图</span>{historical&&<button className="link" onClick={()=>selectPlan(null)}>返回当前执行</button>}</div>
      <ConversationPicker key={active?'active':'inactive'} items={conversations} selected={conversation} currentVersion={history.currentVersion} onSelect={selectPlan}/>
      {selectedPlan?.association==='time_inferred'&&<p className="execution-association-note">旧记录按执行前最近的提问关联，可能包含后续补充。</p>}
      {conversation&&conversation.plans.length>1&&<details key={conversation.id} className="execution-adjustments">
        <summary>查看此提问的历史执行图</summary>
        <p>执行过程中调整前的图也已保留，供追溯时查阅。</p>
        <div>{[...conversation.plans].reverse().map((plan,index)=><button type="button" key={plan.version} aria-pressed={plan.version===(selected??history.currentVersion)} onClick={()=>selectPlan(plan.version===history.currentVersion?null:plan.version)}>
          <span>{index===0?'最新执行图':'调整前的执行图'}</span><time>{when(plan.createdAt)}</time>{plan.version===(selected??history.currentVersion)&&<small>正在查看</small>}
        </button>)}</div>
      </details>}
    </section>}
    {historyUnavailable&&<p className="delivery-notice" role="status">历史执行记录暂未就绪，当前执行图仍可查看。功能就绪后会自动恢复。<button className="link" onClick={()=>setRetry(n=>n+1)}>重试</button></p>}
    {indexError&&<div className="delivery-error" role="alert">{indexError}<button className="link" onClick={()=>setRetry(n=>n+1)}>重新加载记录列表</button></div>}
    {error&&<div className="delivery-error" role="alert">{error}<button className="link" onClick={()=>setRetry(n=>n+1)}>重新加载</button></div>}
    {historical&&saved&&<p className="delivery-notice">历史执行 · 截至 {when(saved.asOf)}。{saved.captured?'此记录已留存，后续调整不会覆盖。':'此记录按旧计划及当时提交、验收记录还原；未保存完整时点信息。'} 本页仅供查阅。</p>}
    {historical?(saved?<PlanGraph key={`history-${selected}`} snap={view} reviewer={reviewer}/>:!error&&<p className="empty" role="status">{loading?'正在读取所选执行记录…':'正在加载执行图…'}</p>):
      snap.view==='chat'?<p className="empty" role="status">正在加载任务详情…</p>:<PlanGraph key={`current-${snap.plan?.version}`} snap={current} reviewer={reviewer} onQuestions={onQuestions} reviewPanel={reviewPanel}/>}
  </div></div>;
}
