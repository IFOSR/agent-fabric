/**
 * Merge consecutive thinking-only assistant turns into one display item.
 *
 * Pi emits one assistant message per model turn. A turn that only thinks before
 * calling a tool has no visible text, so without merging the chat shows several
 * separate "思考过程" bubbles. Thinking that is immediately followed by a text
 * answer is attached to that answer instead of producing another bubble.
 */
export interface ThinkingMessageLike {
  id: string;
  sender: string;
  role: string;
  content: string;
  thinking?: string | null;
  createdAt: string;
}

export type GroupedThinkingMessage<T> = T & { thinkingCount?: number };

export function groupThinkingMessages<T extends ThinkingMessageLike>(
  messages: T[],
): GroupedThinkingMessage<T>[] {
  const out: GroupedThinkingMessage<T>[] = [];
  let pending: { texts: string[]; count: number; firstId: string; last: T } | null = null;

  const flush = () => {
    if (!pending) return;
    out.push({
      ...pending.last,
      id: `thinking-${pending.firstId}`,
      thinking: pending.texts.join('\n\n'),
      thinkingCount: pending.count,
    });
    pending = null;
  };

  for (const message of messages) {
    const thinking = message.thinking?.trim();
    const thinkingOnly = message.sender === 'assistant' && !message.content.trim() && Boolean(thinking);
    if (thinkingOnly) {
      if (pending) {
        pending.texts.push(thinking as string);
        pending.count += 1;
        pending.last = message;
      } else {
        pending = { texts: [thinking as string], count: 1, firstId: message.id, last: message };
      }
      continue;
    }
    if (pending) {
      if (message.sender === 'assistant' && message.content.trim()) {
        const texts = [...pending.texts];
        if (thinking) texts.push(thinking);
        out.push({
          ...message,
          thinking: texts.join('\n\n'),
          thinkingCount: pending.count + (thinking ? 1 : 0),
        });
        pending = null;
        continue;
      }
      flush();
    }
    out.push({
      ...message,
      thinkingCount: thinking && message.sender === 'assistant' && message.content.trim() ? 1 : undefined,
    });
  }
  flush();
  return out;
}
