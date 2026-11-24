import type { DomainPresentation } from '../../domain-adapter-contract';
export const domainAdapter: DomainPresentation = {
  id: 'generic', roleLabels: {},
  metricDisplayName: () => undefined,
  sectionLabel: id => id,
  validationImpactLabel: impact => impact === 'formal_decision' ? '正式业务结论与发布' : '相关章节',
  assuranceBoundary: boundary => boundary === 'research_only' ? '仅供研究复核：关键依据或业务条件尚未闭环。' : '清单已核对；业务判断仍须人工复核。',
  isScoreIssue: () => false,
  ScoreGapGuide: () => null,
  DecisionDetails: () => null,
};
