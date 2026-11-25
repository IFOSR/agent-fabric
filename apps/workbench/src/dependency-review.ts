import type { Snapshot } from './types';

type Node = NonNullable<Snapshot['plan']>['nodes'][number];

/** Historical completion remains in the audit trail; applicability is current. */
export function dependencyReview(snap: Pick<Snapshot, 'plan' | 'results'>, node: Node): string | null {
  if (node.reviewReason) return '已有结果的依据或前置分析已更新，需要局部复核。历史成果已保留。';
  if (node.status !== 'DONE') return null;
  const nodes = new Map(snap.plan?.nodes.map(item => [item.nodeId, item]));
  const resultFor = (item: Node) => [...snap.results].reverse().find(result =>
    result.planNodeId === item.nodeId && (!item.executionId || result.executionId === item.executionId));
  const reasons = new Set<string>();
  const visit = (item: Node, path: Set<string>) => {
    if (path.has(item.nodeId)) return;
    const next = new Set(path).add(item.nodeId);
    const result = resultFor(item);
    if (result?.currentApplicable === true) return;
    for (const depId of item.deps) {
      const dep = nodes.get(depId);
      if (!dep) {
        reasons.add('前置步骤已变更，需要重新核对依赖关系');
        continue;
      }
      if (dep.status !== 'DONE') {
        reasons.add(['CANCELLED', 'STALE'].includes(dep.status)
          ? `「${dep.title}」已取消或失效，需要重新核对依赖关系`
          : `等待「${dep.title}」完成修订和验收`);
        continue;
      }
      const current = resultFor(dep);
      const reference = result?.dependencyRefs?.find(ref => ref.nodeId === depId);
      if (reference && (!current || current.id !== reference.resultId || current.version !== reference.version)) {
        reasons.add(`「${dep.title}」的结果已换版，需要按新版重新复核`);
      }
      visit(dep, next);
    }
    if (result?.currentApplicable === false && reasons.size === 0) {
      reasons.add(`「${item.title}」的原结果当前不再适用，需要复核依据、结论及依赖版本`);
    }
  };
  visit(node, new Set());
  if (!reasons.size) return null;
  return `${[...reasons].join('；')}。原有成果已保留，复核通过后恢复为已完成。`;
}
