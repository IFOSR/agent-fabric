import type { Snapshot } from './types';

export const REPORT_REVIEW_NODE = 'af:report-review';

export function currentReport(snap: Pick<Snapshot, 'task' | 'messages' | 'artifacts' | 'reportReview'>) {
  const versions = snap.artifacts.filter((a) => a.kind === 'report')
    .flatMap((report) => report.versions.map((version) => ({ report, version })));
  const latest = versions.find(({ version }) => version.id === snap.reportReview?.versionId)
    ?? versions.sort((a, b) => a.version.createdAt.localeCompare(b.version.createdAt)).at(-1);
  if (!latest) return null;
  const state = snap.reportReview?.state ?? (snap.messages.some((m) => m.sender === 'user' && m.createdAt > latest.version.createdAt)
    ? 'superseded' : snap.task.status === 'DELIVERED' ? 'confirmed' : 'pending');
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
  if (!current) return nodes;
  const linked = current.state === 'superseded' ? [] : [...new Set(reviewSections(snap).flatMap((section) => section.nodes.map((node) => node.nodeId)))];
  const noun = current.version.meta?.moduleAssembly === true ? '交付' : '报告';
  nodes.push({ nodeId: REPORT_REVIEW_NODE, title: current.state === 'superseded' ? `修订后重新复核${noun}` : `用户复核${noun} v${current.version.version}`,
    assignee: 'user', status: current.state === 'confirmed' ? 'DONE' : current.state === 'superseded' ? 'PENDING' : 'WAITING', deps: linked, executionId: null });
  return nodes;
}
