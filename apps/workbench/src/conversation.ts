import type { Snapshot } from './types';
type Message = Snapshot['messages'][number];

/** Snapshots and SSE share durable identities; delayed HTTP replies cannot undo tokens. */
export function mergeMessages(previous: Message[], incoming: Message[]): Message[] {
  const messages = new Map(previous.map(message => [message.id, message]));
  for (const message of incoming) {
    const old = messages.get(message.id);
    if (!old || (message.revision ?? 0) >= (old.revision ?? 0)) messages.set(message.id, message);
  }
  return [...messages.values()].sort((a, b) => a.createdAt.localeCompare(b.createdAt) || (a.ordinal ?? 0) - (b.ordinal ?? 0));
}
