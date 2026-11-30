import type { Snapshot } from './types';

type Message = Snapshot['messages'][number];
type Request = Snapshot['requests'][number];
type MessageItem = { type: 'message'; data: Message };
type RequestItem = { type: 'request'; data: Request };
type ThinkingItem = {
  type: 'thinking';
  data: Message;
  segments: Array<{ id: string; text: string | null }>;
  live: boolean;
  interrupted: boolean;
};
export type ChatItem = MessageItem | RequestItem | ThinkingItem;

// Project durable messages into display rows. Keep a reasoning panel at its
// first timestamp even when another agent works in parallel.
export function buildChatItems(messages: Message[], requests: Request[]): ChatItem[] {
  const events: (MessageItem | RequestItem)[] = [
    ...messages.map(data => ({ type: 'message' as const, data })),
    ...requests.map(data => ({ type: 'request' as const, data })),
  ];
  const ordinal = (item: MessageItem | RequestItem) => item.type === 'message' ? item.data.ordinal ?? 0 : 0;
  events.sort((a, b) => a.data.createdAt.localeCompare(b.data.createdAt) || ordinal(a) - ordinal(b));

  const rows: ChatItem[] = [];
  const active = new Map<string, ThinkingItem>();
  for (const event of events) {
    if (event.type === 'request') {
      for (const [key, panel] of active) {
        if (panel.data.executionId === event.data.executionId) active.delete(key);
      }
      // Pending requests have their own actionable card below the timeline.
      if (event.data.status !== 'PENDING') rows.push(event);
      continue;
    }
    const message = event.data;
    if (message.sender !== 'assistant') {
      active.clear();
      rows.push(event);
      continue;
    }
    const key = JSON.stringify([message.role, message.executionId]);
    const thinking = message.thinking?.trim() || null;
    const hasThinking = Boolean(thinking || message.hasThinking);
    const hasReply = Boolean(message.content.trim());
    if (hasThinking) {
      let panel = active.get(key);
      if (!panel) {
        panel = { type: 'thinking', data: message, segments: [], live: false, interrupted: false };
        active.set(key, panel);
        rows.push(panel);
      }
      panel.segments.push({ id: message.id, text: thinking });
      panel.live = !hasReply && message.streamState === 'streaming';
      panel.interrupted = !hasReply && message.streamState === 'interrupted';
    }
    if (hasReply || message.streamState === 'interrupted') {
      active.delete(key);
      if (hasReply || !hasThinking) rows.push(event);
    }
  }
  return rows;
}
