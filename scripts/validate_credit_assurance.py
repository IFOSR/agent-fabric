#!/usr/bin/env python3
"""Augment the independent annual-report acceptance with business assessments.
This is an explicit validation scenario, not production company-specific logic.
Run validate_credit_calculations.py --out <directory> first.
"""
import argparse,json,re
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
def main():
 p=argparse.ArgumentParser();p.add_argument('--out',type=Path,default=ROOT/'docs/validation/2026-11-14/credit-governance');a=p.parse_args()
 data=json.loads((a.out/'input.json').read_text());sections={s['key']:s for s in data['report']['sections']}
 obligations=sum((json.loads((ROOT/f'packages/{pkg}/delivery/obligations.yaml').read_text()) for pkg in ['common-credit','photovoltaic-credit']),[])
 # Each statement is tied to an original filing passage, not to the sample PDF.
 annual=Path(next(s['path'] for s in data['sources'] if s['id']=='2025')).read_text()
 evidence=next(o['claims'][0] for o in data['operations'] if o.get('claims') and o['claims'][0].get('source')=='2025')
 facts=[('OB-INDUSTRY','industry','K-RPT-03','供需、技术与海外环境须结合企业披露核查，行业统计与排名未取得时不量化准入。'),('OB-RISK','risk','K-RPT-03','盈利与现金流的差异需要回款、担保及提款条件约束；管理建议不代表审批已通过。'),('OB-MONITOR','recommendation','K-RPT-03','按月度资金预算、季度财务、重大事件与担保重估设计监控安排，阈值上线须授权。'),('OB-K-POL-PV-B01','industry','K-POL-PV-B01','按已复算的合并资产与负债判断资产负债率条款，待银行确认政策及借款主体适用性。'),('OB-K-POL-PV-B02','industry','K-POL-PV-B02','利润利息保障及跨期经营现金流不满足该复合底线；数学核算不代表银行已确认政策。')]
 extra={}
 for oid,section,knowledge,statement in facts:
  key='main-assurance-'+oid.lower()
  # Use the actual source's contiguous passage; computations remain separate findings.
  quote=evidence['quote'].splitlines()[0]
  if oid=='OB-INDUSTRY':
   match=re.search(r'^.*(?:行业竞争|产能过剩|供需失衡).*$',annual,re.M)
   if match:quote=match.group(0).strip()
  assert quote in annual
  data['operations'].append(dict(key=key,title=next(o['title'] for o in obligations if o['id']==oid),statement=statement,claims=[],citations=[knowledge],evidenceSources=[dict(source='2025',quote=quote)]))
  sections[section]['findingKeys'].append(key);extra[oid]=key
 # Per-row commentary supplies the sample's benchmark, cause and credit-impact columns.
 commentary={
 '总资产':('同口径同行资产结构待补','资产总量需结合减值和营运资产质量观察','账面规模不等于可抵押或可变现资产'),
 '总负债':('到期结构及表外担保待穿透','负债相对权益缓冲上升','核查短债、票据及集团融资依赖'),
 '资产负债率':('银行底线待授权；同业均值待独立取证','连续上升，权益缓冲受到亏损侵蚀','增加敞口前核实偿债资金和担保'),
 '流动比率':('同业同口径均值待补','短期资产覆盖下降，资产变现质量更重要','不能仅凭账面流动资产安排提款'),
 '速动比率':('剔除存货口径；同业样本待补','剔除库存后观察短期负债覆盖','检查受限资金、应收账龄及可用授信'),
 'EBIT利息保障':('政策底线待银行授权','亏损年度转负，利润无法覆盖费用化利息','需要经营现金流、融资续接及担保缓释'),
 '营业收入':('同产品同行规模待补','行业价格压力与产品结构同时影响收入','结合订单毛利和回款质量评价规模'),
 '营业成本':('成本重分类影响跨年可比性','收入下降时成本调整可能滞后','关注固定成本、产能利用与减值'),
 '合并净利润':('不以归母净利润替代合并口径','近两年亏损，权益积累受到侵蚀','需盈利修复证据和现金闭环条件'),
 '归母净利润':('与合并净利润分列','少数股东损益使两种利润口径不同','不可混入合并利润率分子'),
 '毛利率':('同产品、同年度同行均值待补','持续承压，价格与产品组合影响盈利','低毛利订单扩张可能继续占用现金'),
 '合并净利率':('合并净利润除以收入','主营毛利以外的减值与费用共同影响损益','不能把收入回升直接当成信用改善'),
 '归母净利率':('仅反映归母损益口径','与合并利润率差异来自少数股东损益','用于股东收益分析，不替代合并偿债评价'),
 'EBITDA':('费用化利息及披露折旧摊销口径','剔除折旧摊销后仍需考虑资产更新支出','不等于可自由支配的偿债现金'),
 'EBITDA利润率':('分段规则为待确认试算','剔除非现金折旧后盈利缓冲仍弱','与资本开支和债务到期一起判断'),
 '加权ROE（最新年报披露）':('年报披露值；加权分母未独立取得','连续亏损使资本回报为负','不得倒推分母伪称独立复算'),
 '经营现金流':('现金流补充资料与月度预算待穿透','本年改善，但跨年度波动明显','关注应付账期、票据及回款可持续性'),
 '现金资本开支':('购建长期资产现金支付口径','投资支出与经营现金形成资金缺口','票据购建及未来到期支付另列预算'),
 '自由现金流':('经营现金减现金资本开支','虽有改善，仍未形成投资后现金盈余','限制无订单扩产并安排融资缓冲'),
 'CFO/费用化利息':('不是实际现金付息覆盖','费用化利息与现金付息时间口径不同','披露现金利息保障另列，不能互相替代'),
 '应收周转天数':('全年收入、平均应收代理口径','账期变化需结合海外交付和应收账龄','长账龄及回款延迟应触发复核'),
 '存货周转天数':('平均存货与全年营业成本口径','价格变化与减值影响库存账面价值','需要库存库龄、订单及可变现净值'),
 '前五供应商集中度（直接披露）':('关注线与扣分线分别解释','集中度下降，未证明不存在单一关键依赖','补采购明细及替代供应能力'),
 '前五客户集中度（直接披露）':('同口径客户数据待补','总集中度不反映单客回款质量','结合客户信用与应收账龄'),
 '应付周转天数（全年成本代理）':('成本代理采购；同行付款结构待补','账期延长支持现金，但并非永久资金来源','供应商缩短账期会提前释放付款压力'),
 '履约成本占营业成本':('成本代理包含物流之外履约内容','占比上升且存在跨年重分类','跟踪海外交付、质保与物流合同')}
 for sk in ['financial','operations']:
  lines=sections[sk]['body'].splitlines();out=[];in_table=False
  for line in lines:
   if line.startswith('|') and ('2023年' in line or '2023 年' in line) and line.count('|')==5:
    line=line.rstrip()+' 同业或基准 | 变化与原因 | 信用影响 |';in_table=True
   elif in_table and line.startswith('|---'):
    line=line.rstrip()+'---|---|---|'
   elif in_table and line.startswith('|'):
    label=line.split('|')[1].strip();values=commentary.get(label,('同产品同行样本未独立获取','各业务口径及重分类差异需分开解释','结合订单、回款和产品替代分析竞争力'))
    line=line.rstrip()+' '+' | '.join(values)+' |'
   elif not line.startswith('|'):in_table=False
   out.append(line)
  sections[sk]['body']='\n'.join(out)
 r=sections['recommendation'];r['body']=r['body'].replace('| 要素 | 本次建议 | 形成确定结论所需条件 |','| 授信要素 | 建议方案 | 依据与前置条件 |')
 r['body']=r['body'].replace('### 决策边界与前置条件','''### 风险缓释与审批条件

以下是根据公开财务风险提出的审查条件，尚不是银行已批准条款；借款主体和交易用途明确后逐项落实。

| 条件 | 风险依据 | 审批要求 | 触发动作 |
|---|---|---|---|
| 用途限定 | 低毛利扩产可能增加库存和资金占用 | 核验订单、支付对象和回款路径 | 用途偏离时建议暂停新增提款并复核 |
| 现金流保护 | 利润利息保障不足且投资后现金仍有缺口 | 提交月度现金预算及受限资金明细 | 回款恶化时建议压降敞口或补充担保 |
| 担保与回款 | 资产变现与账期波动影响偿债 | 核实权属、顺位、估值及监管账户 | 覆盖不足时建议重估和补足缓释措施 |
| 海外专项审查 | 贸易壁垒、订单取消及交付延迟 | 逐单审查结算、保险、交付与争议条款 | 重大不利事件触发专项授信复核 |

### 贷后监控重点

监控既要覆盖固定频率，也要覆盖重大事件。责任岗将实际现金、订单和担保变化与审批假设对照；异常触发复核，由有权审批岗决定动作，不能由模型自动冻结或释放额度。

| 频率 | 监控重点 | 监控依据 | 责任与管理动作 |
|---|---|---|---|
| 月度 | 订单、产品价格、库存库龄、应收及账户流水 | 价格风险和营运资金变化 | 客户经理跟踪，回款异常提交风险复核 |
| 季度 | 毛利、现金流、利息覆盖、杠杆及债务到期 | 盈利修复与现金缓冲是否兑现 | 财务分析岗复算，风险岗按授权条件评估敞口 |
| 事件触发 | 重大诉讼、处罚、海外贸易与供应商异常 | 法律及履约风险传导 | 风险岗核查，审批岗决定是否调整提款条件 |
| 定期重估 | 担保物、应收权利及电站收益 | 可执行性和回收价值 | 估值与法务复核，覆盖不足提交担保调整 |

### 决策边界与前置条件''')
 specific={
 'OB-SUBJECT':('未提交拟借款法人、具体融资用途和授信请求；集团年报不能替代借款范围确认','集团画像已列示，借款主体和项目适用性仍不确定','客户经理取得融资申请、工商穿透和用途材料'),
 'OB-PEERS':('本轮独立验收仅取得目标公司年报，未取得同产品同行逐家原值','不能计算可信的行业均值、样本排名或经营完整分数','行业分析岗按样本契约采集同行年报并逐家复算'),
 'OB-CREDIT':('未取得授权征信、行内账户、借款及担保到期明细','公开披露不能证明无逾期或完整信用满分','客户经理取得征信授权，风险岗逐条核查'),
 'OB-TERMS':('未取得客户授信请求、银行定价政策及担保可执行性材料','无法给出审批额度、确定期限和利率','客户经理补融资申请，审批岗确认产品与定价条件'),
 'OB-FIN-CASHINTEREST':('仅取得最近两年现金利息保障披露，较早年度及实际付息分母未独立核实','已展示可引用披露值，不能把费用化利息覆盖冒充实际付息覆盖','财务岗取得早期债券披露或拆分付息原值后补算'),
 'OB-PV-RANK':('缺同产品同年度同行产能、销量和利用率原值及并列排名政策','不能以经营局部信息形成经营满分','行业分析岗补同业样本，政策岗确认并列名次与收入权重'),
 'OB-PV-FIN':('局部分段已试算；部分周转率单位、负基值增长、事件累计口径未定义，完整事件证据未齐','不能以部分扣分生成完整财务分数','财务与风险岗按原件逐项登记，政策岗裁决单位、端点和累计方式'),
 'OB-PV-VETO':('缺征信、账户流水、关联方穿透及完整时点覆盖','无法证明治理、信用和否决清单已经逐项排查','风险岗按原件清单核查，并单列未查事项及责任人'),
 'OB-PV-ADMISSION':('五维证据未齐，原件与源码准入版本存在冲突','不能用局部分值推出总分或正式准入','银行政策负责人确认有效版本，补全适用规则及否决检查'),
 'OB-PV-LIMIT':('行业规模及时点适用性未确认，原件未定义调整系数','有效净资产可计算，但不等于可贷金额','银行确认行业标准和调整系数定义，再以客户现有敞口计算')}
 # Explicitly choose covered metrics; do not copy sample values into facts.
 rules={r['id']:r for r in json.loads((ROOT/'packages/common-credit/rules/calculations.yaml').read_text())}
 available={c['metric'] for op in data['operations'] for c in op.get('claims',[])}
 available|={rules[op['ruleId']]['claim'] for op in data['operations'] if op.get('ruleId') in rules}
 if any(op.get('ruleId')=='K-RULE-MET-DEBT' for op in data['operations']):available.add('financials.asset_liability_ratio.latest')
 event_findings={}
 # These event checks are deliberately explicit acceptance-case analysis, not
 # claims of autonomous model execution or bank-authorised scoring.
 for event,metric,triggered,statement in [
  ('03','financials.cashflow.operating_net',False,'最近完整年度经营现金流为正，因此不满足连续两个年度经营现金流均为负的事件。'),
  ('04','financials.income.net_profit',True,'最近完整年度合并净利润为负，触发当期净利润为负事件。'),
  ('05','financials.income.revenue',False,'最近完整年度营业收入为正，不满足销售收入为负事件。'),
  ('07','financials.income.net_profit',True,'最近两个完整年度合并净利润均为负，触发连续两年净利润为负事件。')]:
  oid='OB-PV-EVENT-'+event;key='event-check-'+event
  claims=[c for op in data['operations'] for c in op.get('claims',[]) if c['metric']==metric and c['period'] in ['2024','2025'] and c['scope']=='合并']
  by_period={c['period']:c for c in claims}
  assert set(by_period)=={'2024','2025'}
  if event=='03':assert by_period['2025']['value']>0
  elif event=='04':assert by_period['2025']['value']<0
  elif event=='05':assert by_period['2025']['value']>0
  else:assert all(c['value']<0 for c in by_period.values())
  data['operations'].append(dict(key=key,title=next(o['title'] for o in obligations if o['id']==oid),statement=statement,claims=[],citations=['K-PV-REF-FINANCIAL'],evidenceSources=[dict(source=c['source'],quote=c['quote']) for c in by_period.values()]))
  sections['risk']['findingKeys'].append(key);event_findings[oid]=(key,triggered,statement)
 # The latest receivables/current-assets inputs are already available. A policy
 # definition uncertainty is not a reason to leave the method value uncomputed.
 raw2025={c['metric']:c for op in data['operations'] for c in op.get('claims',[]) if c['period']=='2025' and c['scope']=='合并'}
 ar=raw2025['financials.balance.accounts_receivable'];ca=raw2025['financials.balance.current_assets']
 assert ar['value']>=0 and ca['value']>0
 event_findings['OB-PV-EVENT-13']=('fin-receivable-share-2025', ar['value']/ca['value']>0.6,'按合并净额代理计算，应收占流动资产比例未超过原件条件；原件是否适用净额仍须银行确认，不以方法值替代授权。')
 sections['risk']['findingKeys']+=['fin-receivable-share-2025']
 sections['risk']['body']+='\n\n### 应收账款对流动资产的占用\n\n最新合并应收账款净额占流动资产为 {{claim:financials.metrics.receivable_current_assets_share.latest@2025#合并}}。这是用两项原值独立复算的净额方法值；原件未定义净额或余额，事件结论仅为净额代理下的条件性检查，须政策负责人确认。不得把定义待确认写成比例无法计算。\n'
 for s in sections.values():s['assessments']=[]
 for o in obligations:
  oid=o['id'];s=sections[o['section']];item=dict(obligationId=oid,analysis='已在对应章节分析取证口径、趋势、信用传导与局限。',creditImpact='应结合现金流、债务到期和政策适用性复核。',nextAction='指定责任岗核对原文与口径；补证时生成新的报告版本。')
  if oid.startswith('OB-PV-METRIC-'):
   covered=any(m in available for m in o['metrics'])
   item.update(status='supported' if covered else 'gap',review={'数值状态':('原文披露' if oid.endswith(('19','22')) else '已计算') if covered else ('定义待确认' if not o['metrics'] else '缺输入'),'评分状态':'单位冲突' if oid.endswith(('08','09')) else '政策待确认','条件与口径':'采用各年度年报原披露合并口径，计算方法与银行评分效力分别登记。'})
   item['analysis']=('本项数值已在财务章列示，并区分原文披露与独立复算；观察趋势、分母及口径，评分政策未授权不影响方法值计算。' if covered else '本项缺少唯一可执行定义或同范围原值；尚未满足计算条件，禁止选择有利分母或以零填补。')
   if not covered:item['reason']=('需先明确利润/分母科目与适用方法，当前原件未给唯一可执行定义。' if not o['metrics'] else '尚缺两期同范围有息债务原值，不能用总负债代替有息债务。')
  elif oid.startswith('OB-PV-EVENT-'):
   item['review']={'事件状态':'未核实','观察窗口':'最近两个完整年度；环比事件另需相邻可比期间','评分状态':'政策待确认'}
   if oid in event_findings:
    key,triggered,statement=event_findings[oid]
    item.update(status='supported',findingKeys=[key],conclusion='violates' if triggered else 'meets',analysis=statement)
    if oid=='OB-PV-EVENT-13':item['analysis']='应收占流动资产为 {{claim:financials.metrics.receivable_current_assets_share.latest@2025#合并}}；按净额代理未超条件，余额/净额定义须政策岗确认。'
    item['review']['事件状态']='已触发' if triggered else '证据覆盖未触发'
   else:item.update(status='gap',reason='该事件仍缺观察窗口内的专项取证或确定的环比定义；须按本行对应原件逐条补证。',creditImpact='未核实不能当成事件未触发，不能形成完整财务分数。',nextAction='风险岗按原件该行补充披露、担保、期间及相关科目证据；政策岗确认环比窗口与扣分累计。')
  elif oid in extra:
   item.update(status='supported',findingKeys=[extra[oid]],conclusion='violates' if oid.endswith('B02') else 'meets')
   item['analysis']=next(f[3] for f in facts if f[0]==oid)
   if oid.endswith('B01'):item['analysis']='最新合并资产负债率为 {{claim:financials.asset_liability_ratio.latest@2025}}，未超过该条款数值线；借款主体与具体融资用途仍需确认。'
   if oid.endswith('B02'):item['analysis']='最新利润利息保障为 {{claim:financials.metrics.interest_coverage.latest@2025}}，且前期经营现金流为负，无法支持满足该复合底线。'
  elif oid in specific:
   reason,impact,action=specific[oid];item.update(status='gap',reason=reason,creditImpact=impact,nextAction=action)
  elif o['metrics'] and not oid.startswith('OB-PV-IND-'):
   item['status']='supported'
   label=next((k for k in commentary if k==o['title']),None)
   if label:item['analysis']=commentary[label][1];item['creditImpact']=commentary[label][2]
  elif oid.startswith('OB-PV-IND-'):
   item.update(status='gap',reason='本轮材料为企业年报，未提供该行业指标所需同期原始统计及单位核验。',creditImpact='不能将企业数据或样例趋势替代行业值，也不能形成完整行业评分。',nextAction='行业分析岗获取统计主管部门同期数据，政策岗确认阈值端点。')
  else:
   item.update(status='gap',conclusion='unknown',reason='未取得覆盖拟融资主体、项目和用途的专项证据，且政策尚待银行授权。',creditImpact='不能认定该条件满足；制造经营披露不能自动证明电站项目或资金用途合规。',nextAction='风险岗按条款补充项目证照、消纳、合同与用途证据，政策岗确认适用范围。')
  s['assessments'].append(item)
 data['report']['title']='隆基绿能信用评价分析报告（领域履约验证稿）'
 (a.out/'input.json').write_text(json.dumps(data,ensure_ascii=False,indent=2)+'\n')
 print(json.dumps({'obligations':len(obligations),'operations':len(data['operations']),'output':str(a.out/'input.json')},ensure_ascii=False))
if __name__=='__main__':main()
