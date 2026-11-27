import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type { Snapshot } from './types';
import { label, roleLabel, statusTone } from './components';
import type { ChatItem } from './thinking';
import { Icon } from './settings/Icon';
import { useAgentIdentity } from './agent-identity';

export function AgentConversations({ snap, items, renderItem }: {
  snap: Pick<Snapshot, 'executions' | 'messages'>;
  items: ChatItem[];
  renderItem: (item: ChatItem) => ReactNode;
}) {
  const [expanded, setExpanded] = useState<string | null>(null);
  const gridRef = useRef<HTMLDivElement>(null);
  const gridScroll = useRef(0);
  const roles = Array.from(new Set([
    ...snap.executions.map(e => e.role),
    ...snap.messages.filter(m => m.sender === 'assistant').map(m => m.role),
  ]));
  const toggle = (role: string) => {
    const scroll = gridRef.current?.closest('.chat-scroll');
    if (!expanded) gridScroll.current = scroll?.scrollTop ?? 0;
    setExpanded(expanded ? null : role);
  };
  useLayoutEffect(() => {
    const scroll = gridRef.current?.closest('.chat-scroll');
    if (scroll) scroll.scrollTop = expanded ? 0 : gridScroll.current;
  }, [expanded]);

  return <div className="agent-conversations" ref={gridRef}>
    {roles.map(role => {
      const executions = snap.executions.filter(e => e.role === role);
      const records = items.filter(item => item.type === 'request'
        ? executions.some(e => e.id === item.data.executionId)
        : item.data.sender === 'assistant' && item.data.role === role);
      const latest = executions.reduce<Snapshot['executions'][number] | undefined>((prev, e) =>
        !prev || e.generation > prev.generation || (e.generation === prev.generation && e.createdAt > prev.createdAt) ? e : prev, undefined);
      return <AgentPane key={role} role={role} count={records.length} status={latest?.status}
        expanded={expanded === role} hidden={expanded !== null && expanded !== role} onToggle={() => toggle(role)}>
        {executions.map(execution => <details className="agent-execution" key={execution.id} open>
          <summary title={execution.id}>第 {execution.generation} 代 · {label(execution.status)}</summary>
          {records.filter(item => item.data.executionId === execution.id).map(renderItem)}
        </details>)}
        {records.filter(item => !executions.some(e => e.id === item.data.executionId)).map(renderItem)}
        {!records.length && <div className="empty small">等待 {roleLabel(role)} 更新进展</div>}
      </AgentPane>;
    })}
    <details className="agent-shared" hidden={expanded !== null}>
      <summary>用户输入与系统记录</summary>
      {items.filter(item => item.type === 'message' && item.data.sender !== 'assistant').map(renderItem)}
    </details>
  </div>;
}

function AgentPane({ role, count, status, expanded, hidden, onToggle, children }: {
  role: string; count: number; status?: string; expanded: boolean; hidden: boolean;
  onToggle: () => void; children: ReactNode;
}) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const follow = useRef(true);
  const position = useRef(0);
  const [away, setAway] = useState(false);
  // Preserve each reader's position across expansion and streaming updates.
  useLayoutEffect(() => {
    const scroll = scrollRef.current;
    const content = contentRef.current;
    if (hidden || !scroll || !content) return;
    scroll.scrollTop = follow.current ? scroll.scrollHeight : position.current;
    const resize = new ResizeObserver(() => {
      if (follow.current) scroll.scrollTop = scroll.scrollHeight;
    });
    resize.observe(content);
    return () => resize.disconnect();
  }, [hidden, expanded]);

  const action = expanded ? `收起 ${roleLabel(role)}` : `放大 ${roleLabel(role)}`;
  const agentStyle = useAgentIdentity();
  return <section className={`agent-conversation${expanded ? ' is-expanded' : ''}`} style={agentStyle(role)}
    hidden={hidden} aria-label={roleLabel(role)} onKeyDown={event => {
      if (event.key === 'Escape' && expanded) { event.stopPropagation(); onToggle(); buttonRef.current?.focus(); }
    }}>
    <header>
      <div className="agent-pane-heading"><h3 className="agent-identity">{roleLabel(role)}</h3><span className="hint">{count} 条记录</span></div>
      {status && <span className={`pill tone-${statusTone(status)}`}>{label(status)}</span>}
      <button ref={buttonRef} type="button" className="agent-pane-toggle" title={action} aria-label={action}
        aria-expanded={expanded} onClick={onToggle}><Icon name={expanded ? 'minimize' : 'maximize'} /></button>
    </header>
    <div className="agent-pane-scroll" ref={scrollRef} tabIndex={0} role="region" aria-label={`${roleLabel(role)}的进展`}
      onScroll={event => {
        event.stopPropagation();
        const scroll = event.currentTarget;
        if (!scroll.clientHeight) return;
        position.current = scroll.scrollTop;
        follow.current = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight <= 40;
        setAway(!follow.current);
      }}>
      <div className="agent-pane-content" ref={contentRef}>{children}</div>
    </div>
    {away && <button className="agent-pane-latest" onClick={() => {
      follow.current = true;
      if (scrollRef.current) scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
      setAway(false);
    }}>回到最新进展 ↓</button>}
  </section>;
}
