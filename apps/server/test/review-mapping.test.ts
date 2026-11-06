import { describe, expect, it } from 'vitest';
import { currentReport, reviewGraphNodes, reviewSections, REPORT_REVIEW_NODE } from '../../workbench/src/report-review';
import type { Snapshot } from '../../workbench/src/types';

function snapshot(): Snapshot {
  return {
    task: { status: 'REVIEWING' }, messages: [],
    reportReview: { versionId: 'current', state: 'pending' },
    artifacts: [
      { id: 'new', kind: 'report', versions: [{ id: 'current', version: 2, name: 'current report', createdAt: '2026-11-06', meta: { sections: [{ key: 'financial', title: '财务', status: 'confirmed', findingIds: ['finding'] }, { key: 'missing', title: '缺口', status: 'pending', findingIds: [] }] } }] },
      { id: 'old', kind: 'report', versions: [{ id: 'old-version', version: 1, createdAt: '2026-11-05', meta: { sections: [] } }] },
    ],
    findings: [{ id: 'finding', executionId: 'child', statement: '母公司指标', evidence: [] }],
    plan: { version: 1, nodes: [{ nodeId: 'financial', executionId: 'child', assignee: 'financial', title: '财务研究', status: 'DONE', deps: [] }] },
  } as unknown as Snapshot;
}

describe('review content and execution mapping', () => {
  it('uses the authoritative report version and links sections to exact execution nodes', () => {
    const snap = snapshot();
    expect(currentReport(snap)?.version.id).toBe('current');
    const sections = reviewSections(snap);
    expect(sections[0].findings[0].statement).toBe('母公司指标');
    expect(sections[0].nodes[0].nodeId).toBe('financial');
    expect(sections[1].pending).toBe(true);
    expect(reviewGraphNodes(snap).at(-1)).toMatchObject({ nodeId: REPORT_REVIEW_NODE, assignee: 'user', status: 'WAITING', deps: ['financial'] });
  });
  it('shows revision waiting without attaching old evidence to the new plan', () => {
    const snap = snapshot(); snap.reportReview!.state = 'superseded';
    expect(reviewGraphNodes(snap).at(-1)).toMatchObject({ status: 'PENDING', deps: [] });
    snap.reportReview!.state = 'confirmed';
    expect(reviewGraphNodes(snap).at(-1)?.status).toBe('DONE');
  });
  it('keeps a review entry without a plan and derives older-server state by version time', () => {
    const snap = snapshot(); snap.plan = null; delete snap.reportReview;
    expect(currentReport(snap)?.version.id).toBe('current');
    expect(reviewGraphNodes(snap)).toHaveLength(1);
    snap.messages = [{ sender: 'user', createdAt: '2026-11-07' }] as Snapshot['messages'];
    expect(currentReport(snap)?.state).toBe('superseded');
  });
});
