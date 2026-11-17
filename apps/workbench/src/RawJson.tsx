import { useState } from 'react';

/// Structured payload behind a disclosure, serialised only once the user opens
/// it. Audit events carry large payloads; stringifying all of them up front is
/// what made long timelines janky.
export function RawJson({ value, summary = '原始字段' }: { value: unknown; summary?: string }) {
  const [open, setOpen] = useState(false);
  return (
    <details
      className="timeline-raw"
      onToggle={(event) => setOpen((event.currentTarget as HTMLDetailsElement).open)}
    >
      <summary>{summary}</summary>
      {open && <pre>{JSON.stringify(value, null, 2)}</pre>}
    </details>
  );
}
