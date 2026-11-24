import type { DomainView } from './types';
import { DomainBasis, domainRole } from './domain-presentation';

const outputLabels: Record<string, string> = { answer: '问答', calculation: '计算', material_check: '材料检查', document: '文档', analysis: '分析' };

export function DomainBuildPanel({ data }: { data: DomainView }) {
  const build = data.build;
  return <section className="domain-section domain-build-panel" aria-label="章节与规则">
    <div className="domain-section-heading"><h3>章节与规则</h3><span>{build?.retainedModules.length ?? 0} 个章节</span></div>
    <p className="hint">按报告章节查看负责角色、所用知识、检查规则和验收要求。展开名称可阅读具体内容。</p>
    {!build ? <p>当前业务场景尚未登记章节与规则的对应关系，可在下方知识目录查阅已有内容。</p> : <div className="domain-chapter-table">
      <div className="domain-chapter-labels" aria-hidden="true"><span>报告章节</span><span>负责角色与交付</span><span>知识、规则与验收要求</span></div>
      {build.retainedModules.map(m => <article className="domain-chapter-row" key={m.id}>
        <div><h4>{m.title}</h4>{m.dependsOn.length > 0 && <p className="hint">前置章节：{m.dependsOn.map(id => build.retainedModules.find(x => x.id === id)?.title || '未登记章节').join('、')}</p>}</div>
        <div className="domain-chapter-owner"><strong>{m.roles.map(id => domainRole(data, id)).join('、')}</strong><p>{m.outputs.map(o => outputLabels[o] || o).join(' · ')}</p>{m.requiresIndependentReview && <span className="status-chip">由另一角色独立复核</span>}</div>
        <div className="domain-chapter-bases">{[
          ['知识依据', m.knowledgeRefs], ['检查规则', m.ruleRefs], ['验收要求', m.standardRefs],
        ].map(([category, refs]) => {
          const ids = refs as string[];
          if (!ids.length) return null;
          return <section key={category as string}><h5>{category as string}<span>{ids.length} 项</span></h5>
            {ids.slice(0, 3).map(id => <DomainBasis key={id} id={id} data={data} category={category as string} />)}
            {ids.length > 3 && <details className="domain-basis-more"><summary>查看其余 {ids.length - 3} 项{category as string}</summary>{ids.slice(3).map(id => <DomainBasis key={id} id={id} data={data} category={category as string} />)}</details>}
          </section>;
        })}</div>
      </article>)}
    </div>}
  </section>;
}
