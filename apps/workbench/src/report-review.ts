import type { Snapshot } from './types';

export const REPORT_REVIEW_NODE = 'af:report-review';

export function currentReport(snap: Pick<Snapshot, 'task' | 'messages' | 'artifacts' | 'reportReview'>) {
  const versions = snap.artifacts.filter((a) => a.kind === 'report')
    .flatMap((report) => report.versions.map((version) => ({ report, version })));
  // The server scopes the review target to the current round. `null` means this
  // round has not produced a report yet: earlier rounds' reports are history and
  // must not be presented as awaiting review or as "under revision".
  if (snap.reportReview === null) return null;
  const review = snap.reportReview;
  const latest = (review ? versions.find(({ version }) => version.id === review.versionId) : undefined)
    ?? versions.sort((a, b) => a.version.createdAt.localeCompare(b.version.createdAt)).at(-1);
  if (!latest) return null;
  const state = review?.state ?? (snap.task.status === 'DELIVERED' ? 'confirmed' : 'pending');
  return { ...latest, state };
}

export function reviewSections(snap: Snapshot) {
  const current = currentReport(snap);
  const sections = current?.version.meta?.sections;
  if (!Array.isArray(sections)) return [];
  return sections.map((section: { key: string; title?: string; status?: string; findingIds?: string[] }) => {
    const findings = snap.findings.filter((finding) => section.findingIds?.includes(finding.id));
    const executionIds = new Set(findings.map((finding) => finding.executionId));
    const nodes = (snap.plan?.nodes ?? []).filter((node) => node.executionId && executionIds.has(node.executionId));
    return { key: section.key, title: section.title ?? section.key, pending: section.status === 'pending', findings, nodes,
      missingFindings: (section.findingIds ?? []).filter((id) => !findings.some((finding) => finding.id === id)).length };
  });
}

export function reviewGraphNodes(snap: Snapshot) {
  const nodes = [...(snap.plan?.nodes ?? [])];
  const current = currentReport(snap);
  // A report produced for an earlier requirement is a historical artifact, not a
  // review step of the running round: showing it would ask the user to review a
  // version that a later requirement already replaced.
  if (!current || current.state === 'superseded') return nodes;
  const linked = [...new Set(reviewSections(snap).flatMap((section) => section.nodes.map((node) => node.nodeId)))];
  const noun = current.version.meta?.moduleAssembly === true ? '交付' : '报告';
  nodes.push({ nodeId: REPORT_REVIEW_NODE, title: `用户复核${noun} v${current.version.version}`,
    assignee: 'user', status: current.state === 'confirmed' ? 'DONE' : 'WAITING', deps: linked, executionId: null });
  return nodes;
}
