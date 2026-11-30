import type { Snapshot } from './types';
type Message = Snapshot['messages'][number];

/** Snapshots and SSE share durable identities; delayed HTTP replies cannot undo tokens. */
export function mergeMessages(previous: Message[], incoming: Message[]): Message[] {
  const messages = new Map(previous.map(message => [message.id, message]));
  for (const message of incoming) {
    const old = messages.get(message.id);
    if (!old || (message.revision ?? 0) >= (old.revision ?? 0)) {
      // Chat view omits historical thinking bodies unless streaming; preserve
      // already-loaded thinking text if we previously fetched or streamed it.
      const thinking =
        message.thinking != null
          ? message.thinking
          : old?.thinking != null
            ? old.thinking
            : message.thinking;
      const hasThinking = message.hasThinking || old?.hasThinking || Boolean(thinking?.trim());
      messages.set(message.id, { ...message, thinking, hasThinking });
    }
  }
  return [...messages.values()].sort((a, b) => a.createdAt.localeCompare(b.createdAt) || (a.ordinal ?? 0) - (b.ordinal ?? 0));
}
