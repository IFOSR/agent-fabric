import type { DomainPresentation } from '../../domain-adapter-contract';
import { metricDisplayName } from './metric-labels';
import { ScoreGapGuide } from './ScoreGapGuide';
import { DecisionDetails } from './DecisionDetails';
import { roleLabels } from './labels';

export const domainAdapter: DomainPresentation = {
  id: 'credit', roleLabels, metricDisplayName, ScoreGapGuide, DecisionDetails,
  isScoreIssue: id => ['PV-TEST-SCORE-BOUNDARIES', 'EXP-SCORE-BOUNDARIES'].includes(id),
  sectionLabel: id => ({ subject: '客户概要', industry: '行业分析', operations: '经营分析', financial: '财务分析', risk: '风险评价', recommendation: '授信建议', sensitivity: '敏感性分析', missing: '资料与限制' }[id] ?? id),
  validationImpactLabel: impact => impact === 'formal_decision' ? '正式授信结论与发布' : '相关章节',
  assuranceBoundary: boundary => boundary === 'decision_complete' ? '拒绝新增授信 · 新增建议额度 0 元。已核实偿债底线触发否决，评分和理论额度不能覆盖该结果。' : boundary === 'research_only' ? '仅供研究复核：关键取证或政策条件未闭环，不形成完整评分、正式准入或审批额度。' : '清单已核对；业务判断和授信决定仍须人工复核。',
};
