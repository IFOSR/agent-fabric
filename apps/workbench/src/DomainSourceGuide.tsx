import type { DomainView } from './types';

// Display names only. Membership and ordering come from the active scenario.
const hostNames: Record<string, string> = {
  'sse.com.cn': '上海证券交易所', 'szse.cn': '深圳证券交易所',
  'cninfo.com.cn': '巨潮资讯网', 'bse.cn': '北京证券交易所',
  'neeq.com.cn': '全国股转系统', 'chinaclear.cn': '中国结算',
  'gov.cn': '中国政府机构', 'pbc.gov.cn': '中国人民银行',
  'nfra.gov.cn': '国家金融监督管理总局', 'csrc.gov.cn': '中国证监会',
  'ndrc.gov.cn': '国家发展改革委', 'stats.gov.cn': '国家统计局',
  'nea.gov.cn': '国家能源局', 'miit.gov.cn': '工业和信息化部',
  'mof.gov.cn': '财政部', 'customs.gov.cn': '海关总署',
  'samr.gov.cn': '国家市场监督管理总局', 'chinabond.com.cn': '中国债券信息网',
  'sec.gov': '美国证券交易委员会', 'federalregister.gov': '美国联邦公报',
  'europa.eu': '欧盟机构', 'ecb.europa.eu': '欧洲中央银行',
};

export function DomainSourceGuide({ authority, canManage }: { authority: DomainView['authority']; canManage: boolean }) {
  const { primaryHosts, nonEvidenceHosts, primaryDocTypes, materialDefault } = authority;
  return <details className="domain-explainer">
    <summary>阅读说明：A / B / C 来源等级、域名清单与确认方式</summary>
    <p className="domain-explainer-lead">来源等级说明一份材料能否作为结论依据。下方列出当前业务场景的判定规则；已有任务沿用创建时的版本。</p>
    <dl className="domain-reading-guide">
      <div><dt>A 级 · 一手来源</dt><dd>
        <p>在原发布机构查到的资料，可以作为结论依据。网页按域名判定：下列域名及其子域名归为 A 级；如果也在 C 级清单内，优先按 C 级处理。</p>
        <strong>A 级来源域名（{primaryHosts.length} 个）</strong>
        {primaryHosts.length ? <ul className="domain-host-list" aria-label="A 级来源域名">
          {primaryHosts.map(host => <li key={host}>{hostNames[host] && <span>{hostNames[host]}</span>}<code>{host}</code></li>)}
        </ul> : <p>当前未列入任何 A 级域名。</p>}
      </dd></div>
      <div><dt>B 级 · 整理来源</dt><dd>
        网页域名可以识别，但不在 A、C 两份清单内，就按 B 级处理。例如媒体转载、行业协会整理的数据或券商研报。可以引用，须注明来源和日期。
      </dd></div>
      <div><dt>C 级 · 查证线索</dt><dd>
        <p>下列域名及其子域名，以及无法识别域名的网页，只能用来寻找原文，不能单独支撑结论。例如从搜索结果找到公告后，应引用公告原文。</p>
        <strong>不能作为证据的域名（{nonEvidenceHosts.length} 个）</strong>
        {nonEvidenceHosts.length ? <ul className="domain-guide-tags" aria-label="不能作为证据的域名">{nonEvidenceHosts.map(host => <li key={host}><code>{host}</code></li>)}</ul> : <p>当前未列入任何 C 级域名。</p>}
      </dd></div>
      <div><dt>上传材料怎么判</dt><dd>
        <p>已有机构登记等级的材料按登记结果处理。其余材料先看原始链接：链接属于 A 级或 B 级，材料就取相应等级。</p>
        <p>没有 A 或 B 级原始链接时，文件名或申报类型含下列关键词的材料只算 C 级。例如，仅凭文件名“年度报告”不能认定为一手证据。其他普通上传材料默认按 <strong>{materialDefault} 级</strong>处理。</p>
        <strong>一手文件类型关键词</strong>
        {primaryDocTypes.length ? <ul className="domain-guide-tags" aria-label="一手文件类型关键词">{primaryDocTypes.map(type => <li key={type}>{type}</li>)}</ul> : <p>当前未设置文件类型关键词。</p>}
      </dd></div>
      <div><dt>哪些规则能阻止通过</dt><dd>只有来源为 A 或 B 级、已确认，且设为“必须通过”的规则，才会在不满足条件时阻止通过。C 级即使已确认，也只能提示。</dd></div>
      <div><dt>业务修订</dt><dd>阈值、适用条件或计算口径不一致时，到「构建与校验」修改，再次校验通过后才能保存。</dd></div>
      <div><dt>来源确认</dt><dd>在「待确认来源」核对原始文件、版本、条款和适用范围。确认来源不能消除业务冲突。{canManage ? '作为管理员，你可以记录确认依据、退回条目或更正来源等级。' : '你可以查看来源和判定规则；需要更正或确认时，请联系场景管理员。'}</dd></div>
    </dl>
  </details>;
}
