import type { Decision } from '../../domain-adapter-contract';
export function DecisionDetails({ decision }: { decision?: Decision }) {
  const assurance = { decision };
  return <>{assurance.decision?.status === 'declined' && <div className="domain-overview" aria-label="授信决定与依据"><strong>为什么作出这个决定</strong><p>评价主体：{assurance.decision.entity} · 基期：{assurance.decision.period} · 方法：偿债底线优先</p>{(assurance.decision.tests || []).filter((t: {status: string}) => t.status === 'failed').map((t: {gate: string; period: string; value: number; unit: string; minimum: number; exclusive: boolean; findingId: string}) => <div className="package-knowledge-row" key={`${t.gate}-${t.period}`}><span>{t.gate} · {t.period}：{t.value.toFixed(4)} {t.unit === 'times' ? '倍' : '元'}</span><small>最低条件：{t.exclusive ? '大于' : '不低于'} {t.minimum} · 未满足 · 来源结论 {t.findingId}</small></div>)}<p className="hint">这是授信分析建议。下方各项记录说明对本次决定的适用范围，不能将未开展的事实调查当成已核实或无风险。</p></div>}</>;
}
