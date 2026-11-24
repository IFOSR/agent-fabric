import type { ComponentType } from 'react';
import type { DomainReviewDraft } from './types';

export type Decision = {
  status?: string; entity?: string; period?: string;
  tests?: { status: string; gate: string; period: string; value: number; unit: string; minimum: number; exclusive: boolean; findingId: string }[];
};
/** Build-time business presentation. Shared pages own loading, permissions and forms. */
export interface DomainPresentation {
  id: string;
  roleLabels: Record<string, string>;
  metricDisplayName(id: string): string | undefined;
  sectionLabel(id: string): string;
  validationImpactLabel(impact: string): string;
  assuranceBoundary(boundary: string): string;
  isScoreIssue(id: string): boolean;
  ScoreGapGuide: ComponentType<{ entries: DomainReviewDraft['editable']['knowledge'] }>;
  DecisionDetails: ComponentType<{ decision?: Decision }>;
}
