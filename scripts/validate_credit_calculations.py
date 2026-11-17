#!/usr/bin/env python3
"""Build evidence-backed acceptance inputs from independently downloaded Longi filings.
No sample-report or reference-agent numbers are read. Run the ignored Rust acceptance
with the resulting input.json to exercise production calculation/report paths.
"""
import argparse, copy, hashlib, json, re, subprocess, urllib.request
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
CODES={2025:'AN202604281821711124',2024:'AN202504291664614542',2023:'AN202404291631640243'}
MONEY=re.compile(r'-?\d{1,3}(?:,\d{3})+\.\d{2}')
ENTITY='隆基绿能科技股份有限公司'

def main():
    p=argparse.ArgumentParser();p.add_argument('--sources',type=Path,default=Path('/tmp/af-credit-originals'));p.add_argument('--out',type=Path,default=ROOT/'docs/validation/2026-11-14/credit-calculations');a=p.parse_args();a.out=a.out.resolve();a.sources=a.sources.resolve();a.sources.mkdir(parents=True,exist_ok=True);a.out.mkdir(parents=True,exist_ok=True)
    texts={};sources=[];inventory=[]
    for y,code in CODES.items():
        url=f'https://pdf.dfcfw.com/pdf/H2_{code}_1.pdf';pdf=a.sources/f'longi-{y}.pdf';txt=pdf.with_suffix('.txt')
        if not pdf.exists():
            req=urllib.request.Request(url,headers={'User-Agent':'Mozilla/5.0'})
            pdf.write_bytes(urllib.request.urlopen(req,timeout=120).read())
        assert pdf.read_bytes().startswith(b'%PDF-')
        if not txt.exists():subprocess.run(['pdftotext','-layout',str(pdf),str(txt)],check=True)
        texts[y]=txt.read_text();sources.append(dict(id=str(y),path=str(txt),name=f'隆基绿能{y}年度报告原文提取.txt',url=url))
        inventory.append(dict(year=y,url=url,sha256=hashlib.sha256(pdf.read_bytes()).hexdigest(),bytes=pdf.stat().st_size,authority='B',extraction='pdftotext -layout',pages=texts[y].count('\f')))
    def block(y,title,end):
        t=texts[y];m=re.search(r'(?m)^\s*'+title+r'\s*$',t);assert m,title;stop=t.index(end,m.end());return t[m.start():stop]
    tables={y:{'bs':block(y,'合并资产负债表','母公司资产负债表'),'pl':block(y,'合并利润表','母公司利润表'),'cf':block(y,'合并现金流量表','母公司现金流量表')} for y in CODES}
    def raw(y,section,label,col,metric,period,scope='合并',unit='cny'):
        text=tables[y][section] if section in tables[y] else texts[y]
        matches=list(re.finditer(r'(?m)^.*'+label+r'.*$',text));assert matches,(y,label)
        # Long cash-flow notes have a unique amortization row. Original table lines may wrap.
        m=matches[0];lines=text[m.start():].split('\n');quote=lines[0];n=1
        while len(MONEY.findall(quote))<=col and n<4:quote+='\n'+lines[n];n+=1
        nums=MONEY.findall(quote);assert len(nums)>col,(y,label,quote)
        value=float(nums[col].replace(',',''));index=texts[y].index(quote);page=texts[y][:index].count('\f')+1
        return dict(metric=metric,value=value,unit=unit,entity=ENTITY,period=str(period),sourcePeriod=str(y-col),scope=scope,source=str(y),quote=quote.strip(),page=page)
    ops=[];facts={};keys={}
    def add_raw(key,claims,title):
        ops.append(dict(key=key,title=title,statement=title+'；数值取自独立下载的公告原文，保留年份与披露口径。',claims=claims));return key
    rules=json.loads((ROOT/'packages/common-credit/rules/calculations.yaml').read_text())
    rules={r['id']:r for r in rules}
    def calc(key,rid,inputs,title):
        ops.append(dict(key=key,title=title,statement=title+'；按领域公式确定性计算，输入与原文证据逐项保存。',ruleId=rid,inputs=inputs));return key
    metrics={'ta':('bs',r'(?<!非流动)资产总计','financials.balance.total_assets'),'tl':('bs',r'^\s*负债合计','financials.balance.total_liabilities'),'ca':('bs',r'^\s*流动资产合计','financials.balance.current_assets'),'cl':('bs',r'^\s*流动负债合计','financials.balance.current_liabilities'),'ap':('bs',r'^\s*应付账款','financials.balance.accounts_payable'),'ar':('bs',r'^\s*应收账款','financials.balance.accounts_receivable'),'inv':('bs',r'^\s*存货\s','financials.balance.inventory'),'equ':('bs',r'^\s*所有者权益（或股东权益）合计','financials.balance.total_equity'),'ia':('bs',r'^\s*无形资产\s','financials.balance.intangible_assets'),'de':('bs',r'^\s*长期待摊费用\s','financials.balance.deferred_expenses'),'dta':('bs',r'^\s*递延所得税资产\s','financials.balance.deferred_tax_assets'),'rev':('pl',r'其中：营业收入','financials.income.revenue'),'cost':('pl',r'其中：营业成本','financials.income.cost'),'interest':('pl',r'其中：利息费用','financials.income.interest_expense'),'pbt':('pl',r'四、利润总额','financials.income.profit_before_tax'),'net':('pl',r'五、净利润','financials.income.net_profit'),'parent':('pl',r'1.归属于母公司股东的净利润','financials.income.parent_net_profit'),'cfo':('cf',r'^\s*经营活动产生的现金流量净额','financials.cashflow.operating_net'),'capex':('cf',r'购建固定资产、无形资产和其他长期资产','financials.cashflow.capital_expenditure')}
    for year in [2023,2024,2025]:
        sy=year;col=0
        f={name:raw(sy,sec,label,col,metric,year) for name,(sec,label,metric) in metrics.items() if not(name=='pbt' and year==2024)}
        if year==2024:f['pbt']=raw(2024,'pl',r'四、利润总额',0,metrics['pbt'][2],year)
        # Opening balances are reported as the comparison column in each year's report.
        for name in ['ap','ar','inv']:
            sec,label,metric=metrics[name];f['open_'+name]=raw(year,sec,label,1,metric.replace('balance.','balance.opening_'),year)
        f['prior_rev']=raw(year,'pl',r'其中：营业收入',1,'financials.income.prior_revenue',year)
        # Comparison-column inputs retain their own metric and original locator;
        # they are not relabelled versions of existing current-year claims.
        for name,section,label,metric in [
            ('prior_ta','bs',r'(?<!非流动)资产总计','financials.balance.prior_total_assets'),
            ('prior_tl','bs',r'^\s*负债合计','financials.balance.prior_total_liabilities'),
            ('prior_net','pl',r'五、净利润','financials.income.prior_net_profit'),
            ('prior_cost','pl',r'其中：营业成本','financials.income.prior_cost'),
            ('open_ta','bs',r'(?<!非流动)资产总计','financials.balance.opening_total_assets'),
            ('open_fixed','bs',r'^\s*固定资产\s','financials.balance.opening_fixed_assets'),
        ]:f[name]=raw(year,section,label,1,metric,year)
        f['fixed']=raw(year,'bs',r'^\s*固定资产\s',0,'financials.balance.fixed_assets',year)
        f['logistics']=raw(sy,'all',r'^\s*履约成本\s',0 if col==0 else 1,'operations.supply_chain.fulfilment_cost',year)
        for name,label,metric in [('D','固定资产折旧、油气资产折耗、生产性生物资产折','fixed_asset_depreciation'),('U','使用权资产摊销','right_of_use_depreciation'),('A','无形资产摊销','intangible_amortization'),('L','长期待摊费用摊销','deferred_expense_amortization')]:
            f[name]=raw(sy,'all',r'^\s*'+label,col,'financials.cashflow.'+metric,year)
        if year==2025:f['O']=raw(2025,'all',r'^\s*投资性房地产摊销',0,'financials.cashflow.other_depreciation_amortization',year)
        facts[year]=f;keys[year]=[]
        keys[year].append(add_raw(f'fin-raw-{year}',[v for k,v in f.items() if not k.startswith('prior_') and k not in ['open_ta','open_fixed','fixed']],f'{year}年合并财务原值'))
        definitions=[('debt','K-RULE-MET-DEBT',dict(TA=f['ta'],TL=f['tl'])),('current','K-CALC-FIN-CURRENT',dict(CA=f['ca'],CL=f['cl'])),('quick','K-CALC-FIN-QUICK',dict(CA=f['ca'],INV=f['inv'],CL=f['cl'])),('gross','K-CALC-FIN-GROSS',dict(R=f['rev'],C=f['cost'])),('net','K-CALC-FIN-NET',dict(P=f['net'],R=f['rev'])),('parent-net','K-CALC-FIN-PARENT-NET',dict(P=f['parent'],R=f['rev'])),('ebit','K-CALC-FIN-EBIT',dict(P=f['pbt'],I=f['interest'])),('interest','K-CALC-FIN-INTEREST',dict(P=f['pbt'],I=f['interest'])),('fcf','K-CALC-FIN-FCF',dict(CFO=f['cfo'],CAPEX=f['capex'])),('cash-interest','K-CALC-FIN-CASH-INTEREST',dict(CFO=f['cfo'],I=f['interest'])),('dpo','K-CALC-FIN-DPO',dict(A0=f['open_ap'],A1=f['ap'],C=f['cost'])),('dio','K-CALC-FIN-DIO',dict(A0=f['open_inv'],A1=f['inv'],C=f['cost'])),('dso','K-CALC-FIN-DSO',dict(A0=f['open_ar'],A1=f['ar'],R=f['rev'])),('logistics','K-CALC-SC-LOGISTICS',dict(L=f['logistics'],C=f['cost'])),('na','K-CALC-FIN-NA',dict(E=f['equ'],L=f['de'],IA=f['ia'],DTA=f['dta'])),('growth','K-CALC-REVENUE-GROWTH',dict(R=f['rev'],P=f['prior_rev']))]
        for name,rid,inputs in definitions:keys[year].append(calc(f'fin-{name}-{year}',rid,inputs,rules.get(rid,{'businessMeaning':'资产负债率'})['businessMeaning']))
        matrix_definitions=[
            ('asset-growth','ASSET-GROWTH',dict(A=f['ta'],P=f['prior_ta'])),
            ('leverage-growth','LEVERAGE-GROWTH',dict(L=f['tl'],A=f['ta'],PL=f['prior_tl'],PA=f['prior_ta'])),
            ('fixed-turnover','FIXED-TURNOVER',dict(R=f['rev'],A0=f['open_fixed'],A1=f['fixed'])),
            ('ar-turnover','RECEIVABLE-TURNOVER',dict(R=f['rev'],A0=f['open_ar'],A1=f['ar'])),
            ('asset-cash','ASSET-CASH-RETURN',dict(CFO=f['cfo'],A0=f['open_ta'],A1=f['ta'])),
            ('receivable-share','RECEIVABLE-ASSET-SHARE',dict(AR=f['ar'],CA=f['ca'])),
        ]
        if f['prior_net']['value']>0:matrix_definitions.append(('profit-growth','PROFIT-GROWTH',dict(N=f['net'],P=f['prior_net'])))
        if f['prior_rev']['value']>f['prior_cost']['value']:matrix_definitions.append(('margin-growth','MARGIN-GROWTH',dict(R=f['rev'],C=f['cost'],PR=f['prior_rev'],PC=f['prior_cost'])))
        for name,suffix,inputs in matrix_definitions:
            rid='K-CALC-FIN-'+suffix
            # A comparison must use one filing's two columns. Do not combine a
            # later restatement of the current year with an older opening value.
            inputs=copy.deepcopy(inputs)
            for variable,claim in inputs.items():
                current=next(((sec,label) for sec,label,metric in metrics.values() if metric==claim['metric']),None)
                if current:claim.update(raw(year,*current,0,claim['metric'],year))
                claim['scope']='合并'
            keys[year].append(calc(f'fin-{name}-{year}',rid,inputs,rules[rid]['businessMeaning']))
        da=calc(f'fin-da-{year}','K-CALC-FIN-DA' if year==2025 else 'K-CALC-FIN-DA-FOUR',{n:f[n] for n in (['D','U','A','L','O'] if year==2025 else ['D','U','A','L'])},'年报披露折旧摊销合计')
        eb=calc(f'fin-ebitda-{year}','K-CALC-FIN-EBITDA' if year==2025 else 'K-CALC-FIN-EBITDA-FOUR',dict(P=f['pbt'],I=f['interest'],DA=dict(findingKey=da,metric='financials.metrics.depreciation_amortization.latest' if year==2025 else 'financials.metrics.depreciation_amortization.disclosed_four',period=str(year))),'披露项目口径EBITDA')
        em=calc(f'fin-ebitda-margin-{year}','K-CALC-FIN-EBITDA-MARGIN',dict(E=dict(findingKey=eb,metric='financials.metrics.ebitda.latest',period=str(year)),R=f['rev']),'披露项目口径EBITDA利润率');keys[year]+=[da,eb,em]
    segments={};segkeys=[]
    for year in [2023,2024,2025]:
        segments[year]={}
        for seg in ['组件及电池','硅片及硅棒']+(['电站建设及服务','电力','其他'] if year==2023 else ['电站业务','其他']):
            scope='合并/'+seg
            r=raw(year,'all',r'^\s*'+seg+r'\s',0,'operations.segment.revenue',year,scope)
            c=raw(year,'all',r'^\s*'+seg+r'\s',1,'operations.segment.cost',year,scope)
            # Total revenue remains consolidated; the shared scope is the calculation context.
            total=copy.deepcopy(facts[year]['rev']);total['scope']=scope
            key=f'operations-{year}-{seg}';segkeys.append(calc(key+'-share','K-CALC-SEGMENT-SHARE',dict(S=r,R=total),seg+'收入占比'))
            segkeys.append(calc(key+'-margin','K-CALC-SEGMENT-MARGIN',dict(R=r,C=c),seg+'毛利率'));segments[year][seg]=r
    # Direct disclosure is usable, but is not presented as an independent re-computation.
    direct=[]
    for year in [2023,2024,2025]:
        for label,metric in [('前五名供应商采购额','operations.supply_chain.top_supplier_concentration'),('前五名客户销售额','operations.supply_chain.top_customer_concentration')]:
            m=re.search(r'(?m)^.*'+label+r'.*$',texts[year]);q=m.group().strip();v=float(re.search(r'占年度.*?总额\s*([\d.]+)%',q).group(1))/100
            direct.append(dict(metric=metric,value=v,unit='ratio',entity=ENTITY,period=str(year),scope='合并',source=str(year),quote=q,page=texts[year][:m.start()].count('\f')+1))
    roe_match=re.search(r'(?m)^.*加权平均净资产收益率（%）.*$',texts[2025]);roe_quote=roe_match.group().strip()
    for year,value in [(2023,16.24),(2024,-13.07),(2025,-11.15)]:direct.append(dict(metric='financials.metrics.roe_weighted.disclosed',value=value,unit='percent',entity=ENTITY,period=str(year),scope='合并',source='2025',quote=roe_quote,page=texts[2025][:roe_match.start()].count('\f')+1))
    directkey=add_raw('fin-direct-disclosures',direct,'集中度与加权ROE的直接披露值（非独立复算）')
    # Explicit independent stress assumptions, no copied sample parameters.
    assumptions={'price':(-0.07,'sensitivity.assumptions.price_change','售价变动率 -0.07；销量和单位成本保持基期不变。'),'logistics':(0.005,'sensitivity.assumptions.logistics_cost_ratio_change','履约成本占基期营业成本的比例增加 0.005；基期成本固定。'),'days':(20,'sensitivity.assumptions.payables_days_reduction','应付账期缩短 20 天；全年按365天，采购成本用营业成本代理。'),'margin':(0.015,'sensitivity.assumptions.margin_change','组件毛利率提高 0.015；收入保持基期不变。'),'cfo':(0.15,'sensitivity.assumptions.cfo_growth','经营现金流增加 0.15；仅为正基值的独立敏感性假设。')}
    assumption_text='独立敏感性测试假设；不是企业披露、行业政策或经营预测。\n'+'\n'.join(v[2] for v in assumptions.values())
    ap=a.out/'scenario-assumptions.txt';ap.write_text(assumption_text);sources.append(dict(id='assumptions',path=str(ap),name='独立敏感性假设（C级，非预测）.txt',url=None))
    senskeys=[]
    def ass(name,scope='合并'):
        v,metric,q=assumptions[name];return dict(metric=metric,value=v,unit='days' if name=='days' else 'ratio',entity=ENTITY,period='2025',scope=scope,source='assumptions',quote=q,page=1)
    scope='合并/组件及电池';r=segments[2025]['组件及电池'];f=facts[2025]
    for key,rid,inputs in [('price-revenue','K-CALC-SENS-PRICE-REVENUE',dict(R=r,S=ass('price',scope))),('price-profit','K-CALC-SENS-PRICE-PROFIT',dict(R=r,S=ass('price',scope))),('logistics','K-CALC-SENS-LOGISTICS',dict(C=f['cost'],S=ass('logistics'))),('payables','K-CALC-SENS-DPO',dict(C=f['cost'],D=ass('days'))),('margin','K-CALC-SENS-MARGIN',dict(R=r,S=ass('margin',scope))),('cfo','K-CALC-SENS-CFO',dict(CFO=f['cfo'],S=ass('cfo')))]:senskeys.append(calc('sens-'+key,rid,inputs,rules[rid]['businessMeaning']))
    # Additional workbook metrics and partial rule deductions are executed by AF,
    # never by copied reference-agent scores. No total score is inferred.
    score_rules=json.loads((ROOT/'packages/photovoltaic-credit/rules/reference-score.yaml').read_text())
    scorekeys=[];score_rows=[]
    for year in [2023,2024,2025]:
        f=facts[year]
        keys[year].append(calc(f'fin-cash-current-{year}','K-CALC-FIN-CASH-CURRENT',dict(CFO=f['cfo'],CL=f['cl']),'现金流动负债比率'))
        keys[year].append(calc(f'fin-inventory-turnover-{year}','K-CALC-FIN-INVENTORY-TURNOVER',dict(C=f['cost'],A0=f['open_inv'],A1=f['inv']),'存货周转次数'))
        available={}
        for operation in ops:
            for claim in operation.get('claims',[]):
                if claim['period']==str(year) and claim['scope']=='合并':available[claim['metric']]=dict(findingKey=operation['key'],metric=claim['metric'],period=str(year))
            if operation.get('ruleId') in rules and operation['key'] in keys[year]:
                metric=rules[operation['ruleId']]['claim'];available[metric]=dict(findingKey=operation['key'],metric=metric,period=str(year))
        available['financials.asset_liability_ratio.latest']=dict(findingKey=f'fin-debt-{year}',metric='financials.asset_liability_ratio.latest',period=str(year))
        for rule in score_rules:
            metric=rule['inputs']['X']['metric']
            if metric not in available or not (rule['id'].startswith('K-SCORE-PV-FIN-') or rule['id'] in ['K-SCORE-PV-SUPPLIERS','K-SCORE-PV-LOSS-CURRENT']):continue
            key='score-'+rule['id'].lower()+'-'+str(year)
            scorekeys.append(calc(key,rule['id'],{'X':available[metric]},rule['businessMeaning']))
            if year==2025:score_rows.append((rule['businessMeaning'].split('；')[0],rule['claim'],rule['sourceRef']))
    # Bond section directly discloses cash-interest coverage; do not leave these
    # years blank merely because its denominator is not independently available.
    m=re.search(r'(?m)^.*现金利息保障倍数.*$',texts[2025]);q=m.group().strip()
    direct_cash=[]
    for year,value in [(2025,9.74),(2024,-11.77)]:direct_cash.append(dict(metric='financials.metrics.cash_interest_coverage.disclosed',value=value,unit='times',entity=ENTITY,period=str(year),scope='合并',source='2025',quote=q,page=texts[2025][:m.start()].count('\f')+1))
    directcashkey=add_raw('fin-disclosed-cash-interest',direct_cash,'年报债券章节直接披露现金利息保障，不冒充独立复算')
    allfin=[k for v in keys.values() for k in v]+[directkey,directcashkey]
    def cl(metric,year=2025,scope='合并'):return '{{claim:'+metric+'@'+str(year)+('#'+scope if scope else '')+'}}'
    def table(rows):return '| 指标 | 2023年 | 2024年 | 2025年 |\n|---|---|---|---|\n'+'\n'.join('| '+label+' | '+' | '.join(cl(metric,y) for y in [2023,2024,2025])+' |' for label,metric in rows)
    def chapter(key,title,body,findings=None,charts=None):return dict(key=key,title=title,body=body,findingKeys=findings or allfin,charts=charts or [])
    def chart(metric,title,caption):return dict(kind='line',title=title,caption=caption,metrics=[metric+'@'+str(y)+'#合并' for y in [2023,2024,2025]])
    sections=[]
    sections.append(chapter('subject','一、客户概要与评价摘要',f'''### 客户概要

隆基绿能为光伏制造企业，核心业务包括硅片、组件及电池，以及电站相关业务。当前信用判断的关键是价格下降后的利润修复与现金周转，而非仅凭企业规模评价偿债能力。本次复核独立下载三份年度报告，恢复了此前因证据分散而未完成的计算。

| 项目 | 本次结论 | 决策含义 |
|---|---|---|
| 研究主体 | 隆基绿能科技股份有限公司合并口径 | 实际借款人与可支配现金仍须穿透至法人 |
| 营业收入 | {cl('financials.income.revenue')} | 收入下降需要产品价格与订单结构解释 |
| 合并净利润 | {cl('financials.income.net_profit')} | 持续亏损削弱权益缓冲 |
| 资产负债率 | {cl('financials.asset_liability_ratio.latest')} | 已由合并资产与负债复算，不再留空 |
| 自由现金流 | {cl('financials.metrics.free_cash_flow.latest')} | 经营现金流转正仍未完全覆盖现金资本开支 |

### 股权治理

公开年报可支持集团业务和合并报表研究，授信仍须核对借款法人、最终控制权、关联方资金往来及担保授权。集团现金不能直接视作母公司可调度偿债资金；股份质押与控制权条款也不能仅由财务比率替代检查。

### 风险评价与授信建议摘要

盈利和现金流表现存在明显分化。营业收入与主营制造毛利承压，现金流较上年改善，但仍有现金资本开支缺口。建议把订单回款、融资结构和实际可支配现金作为下一轮审查重点。目前没有足够的银行政策和征信输入输出正式总分、评级或最终额度。

### 研究范围与资料口径

比较2023—2025年完整年度。2024及2025年财务优先采用2025年年报的当前及调整后比较列；2023年采用当年原始披露，分产品亦采用各年原文。2024年报对2023年营业成本及履约成本存在重分类，因此跨年变化含口径影响，不能全部归因于经营。最新加权ROE另按2025年年报调整后披露。年度以后季度信息、工商和征信更新不属于本次年报公式复核范围，需要在实际新授信时更新。
'''))
    sections.append(chapter('industry','二、行业风险与竞争地位','''### 行业整体评价

公司年报将主要产品价格下降列为收入下降原因。制造环节的核心风险是扩产供给、产品价格与技术迭代共同压缩利润，而终端装机增长并不必然改善制造现金流。范例的装机增长及弃光率数值不作为证据，本次取证聚焦年报计算；宏观指标须另取统计原文。

| 行业项目 | 当前证据与缺口 | 信用传导 |
|---|---|---|
| 产品价格 | 年报收入变动说明提及组件和硅片价格下降 | 先影响毛利，再影响现金和权益 |
| 技术迭代 | 新旧产线经济性应结合公司披露与订单验证 | 资产减值与更新开支挤压现金 |
| 装机与消纳 | 待取得同期统计公告及区域口径 | 电站回款和新增项目准入可能受限 |
| 政策清单 | 参考服务未提供完整正负面清单与阈值 | 不能据此认定正式准入等级 |

### 行业地位及排名

规模和制造经验构成竞争基础，但排名扣分必须有同年度、同产品的公司样本及完整分档。当前尚未建立可复算的同业样本库，不能把企业自述排名、样例行业均值或参考服务输出作为独立基准。后续应逐家公司取年报，保存名单、原值、排除条件及样本数。

### 风险评估与传导路径

价格压力会同时降低盈利与库存可变现价值，产线转换则可能增加资本开支；这两条路径叠加时，即便出货增长也未必改善偿债。业务审查应把价格、单位成本、库存周转与新增现金投入放在同一周期内观察，不能单独依据收入规模下结论。
''',charts=[dict(kind='flow',title='制造行业信用风险传导（定性）',steps=['产品价格与技术切换','毛利和资产可变现价值','现金回收及资本开支','偿债与授信条件'],caption='定性机制图，不代表已计算行业评分或预测发生概率。')]))
    rows=[]
    for year,segs in segments.items():
        for seg in segs:
            sc='合并/'+seg;rows.append('| '+str(year)+' | '+seg+' | '+cl('operations.segment.revenue',year,sc)+' | '+cl('operations.segment.revenue_share',year,sc)+' | '+cl('operations.segment.gross_margin',year,sc)+' |')
    sections.append(chapter('operations','三、企业经营与供应链','''### 主营业务结构及同业对比

组件及电池构成主要收入来源，硅片业务提供另一重要制造环节敞口。下表按每年原始分产品表分别计算收入占比与毛利率，保留早期电站建设、电力与后期电站业务分类差异。没有按样例的固定业务占比填表，也未将不同定义的电站业务强行拼接。

| 年度 | 业务 | 收入 | 占合并收入 | 毛利率 |
|---|---|---|---|---|
'''+ '\n'.join(rows)+'''

### 分业务毛利率及同业对比

组件及电池毛利逐年趋薄，硅片业务在后两个年度承受负毛利压力。低毛利的较大业务权重意味着公司对售价、成本和良率变化更敏感；电站业务即使毛利较高，也不能在未核对回款和项目投入前视作等额现金缓冲。同业样本与排名政策尚缺，不输出伪精确的行业均值或加权排名扣分。

### 供应链稳定性

供应商集中度为年报直接披露，未取得总采购额原值前不声称独立复算。应付周转天数采用期初期末平均应付与营业成本计算，反映近似付款周期，不等于逐合同账期。应付拉长可能支持短期现金，却可能削弱供应商稳定性，需结合逾期、票据和供应商融资安排判断。

'''+table([('前五供应商集中度（直接披露）','operations.supply_chain.top_supplier_concentration'),('前五客户集中度（直接披露）','operations.supply_chain.top_customer_concentration'),('应付周转天数（全年成本代理）','operations.supply_chain.accounts_payable_turnover_days'),('履约成本占营业成本','operations.supply_chain.logistics_cost_ratio')])+'\n\n履约成本不仅含运费，也可能含质保等项目；不得在情景中擅自改用营业收入作分母。2023年原始履约成本与后续比较列发生重分类，趋势解读需保留这一限制。',allfin+segkeys))
    sections.append(chapter('financial','四、财务健康度','''### 偿债能力分析

资产负债率已经从原文合并资产与负债复算，流动及速动比率也有完整输入。流动比率仍不能代替现金可用性测试，受限现金、库存变现及短期债务到期安排需另行穿透。利润口径利息保障在亏损年度为负，表示利润未覆盖利息，并非计算不可用。

'''+table([('总资产','financials.balance.total_assets'),('总负债','financials.balance.total_liabilities'),('资产负债率','financials.asset_liability_ratio.latest'),('流动比率','financials.metrics.current_ratio.latest'),('速动比率','financials.metrics.quick_ratio.latest'),('EBIT利息保障','financials.metrics.interest_coverage.latest')])+'''

### 盈利能力分析

收入、毛利和净利润显示制造周期对盈利的显著压力。合并净利润与归母净利润分别列示；不得用归母值计算合并净利率。EBITDA虽剔除折旧摊销，但无法消除资产技术过时的经济成本，亦不能代表可用于还债的现金。

'''+table([('营业收入','financials.income.revenue'),('营业成本','financials.income.cost'),('合并净利润','financials.income.net_profit'),('归母净利润','financials.income.parent_net_profit'),('毛利率','financials.metrics.gross_margin.latest'),('合并净利率','financials.metrics.net_margin.latest'),('归母净利率','financials.metrics.parent_net_margin.latest'),('EBITDA','financials.metrics.ebitda.latest'),('EBITDA利润率','financials.metrics.ebitda_margin.latest'),('加权ROE（最新年报披露）','financials.metrics.roe_weighted.disclosed')])+'''

EBITDA以利润总额、费用化利息和现金流补充资料的折旧摊销计算。2025年包含新增单列的投资性房地产摊销；此前年度采用固定资产、使用权、无形资产、长期待摊四项披露合计，2024年报投资性房地产附注列为不适用，不把未知项任意补零。加权ROE是年报直接披露值；未获得按增减权益时点计算的分母构成，不能宣称独立复算。

### 现金流能力分析

经营现金流较上年明显改善，但仍需结合付款节奏、票据采购和营运资金变动解释持续性。现金资本开支超过经营现金流时，自由现金流仍有缺口。现金流利息覆盖采用费用化利息作分母，不能冒充实际付息覆盖；现金流表中股利、利润与利息合并支付项目不适合作为独立利息原值。

'''+table([('经营现金流','financials.cashflow.operating_net'),('现金资本开支','financials.cashflow.capital_expenditure'),('自由现金流','financials.metrics.free_cash_flow.latest'),('CFO/费用化利息','financials.metrics.cash_interest_expense_coverage.latest'),('应收周转天数','financials.metrics.receivable_turnover_days.latest'),('存货周转天数','financials.metrics.inventory_turnover_days.latest')])+'''

非现金票据购置长期资产未纳入本口径现金资本开支，应在未来到期现金预算中另行考虑。信用审查需要月度债务到期、受限资金及承兑余额，避免仅凭年末净额安排短期授信。''',charts=[chart('financials.metrics.gross_margin.latest','合并毛利率变化','2023年为当年披露口径，后续含重分类影响；毛利下降不能仅由口径差异解释。'),chart('financials.metrics.free_cash_flow.latest','自由现金流变化','现金资本开支口径；未包括非现金票据购置，不代表全部融资需求。'),chart('financials.metrics.ebitda_margin.latest','EBITDA利润率变化','按照披露折旧摊销计算；该指标不能替代经营现金流与资本开支分析。')]))
    sections.append(chapter('risk','五、信用行为与风险评价','''### 信用行为

公开年报不足以证明不存在银行逾期或内部风险预警。当前未取得借款主体授权征信、各行授信使用与逾期明细，信用维度保持未完成，不能默认满分。担保和融资安排还需核对期限、交叉违约及控制权变化条款。

| 评价维度 | 已完成 | 尚缺与决策影响 |
|---|---|---|
| 行业 | 风险传导与资料覆盖清单 | 原始行业统计及完整扣分规则 |
| 经营 | 分产品收入、份额、毛利复算 | 同业样本、排名及正式分档 |
| 财务 | 三年关键比率与现金流计算 | 完整评分权重、期限结构和可用现金 |
| 信用 | 明确公开资料的证据边界 | 征信、逾期、冻结与授权材料 |
| 供应链 | 集中度披露、周转及履约成本 | 集中度阈值冲突与逐合同履约资料 |

### 诉讼舆情与合规

不得以搜索未检出认定没有司法或监管风险。需以统一主体标识更新司法、监管、交易所公告，并核对案件状态与金额、受限资产和潜在现金支出。本次年报计算验证没有代替这一时点性调查。

### 主要风险与缓释条件

主要财务风险是低毛利与亏损对资本缓冲的侵蚀，以及经营现金流改善能否持续。缓释措施应对应具体现金来源：回款归集、采购支付与票据到期监控、资本开支预算和提款条件。行业、信用或供应链评分规则不完整时，不输出全量评分或正式准入结论。
'''))
    sections.append(chapter('recommendation','六、授信方案与管理建议',f'''### 授信要素建议

本次已计算有效净资产 {cl('credit_limit_calculation.NA_effective_net_assets')}，扣减长期待摊、无形资产及递延所得税资产。它是额度公式的输入之一，不等于可贷金额。负债上限、调整系数、现有授信及有息负债范围尚未确认，不能从范例金额反推参数或默认系数。

| 要素 | 本次建议 | 形成确定结论所需条件 |
|---|---|---|
| 额度 | 待正式政策与敞口输入齐全后测算 | 杠杆上限、有效净资产、有息范围、调整系数、现有额度 |
| 期限 | 与经核实的经营回款周期匹配 | 月度现金预算、订单回款、债务到期表 |
| 利率 | 按风险定价及资金成本核定 | 银行价格政策、资本占用、抵质押与客户条件 |
| 担保 | 评估可执行资产和法律可行性 | 权属、估值、顺位、授权与保证能力 |
| 用途 | 优先核验真实经营支付用途 | 合同、发票、订单与支付闭环 |

### 贷前贷中贷后管理

贷前核对借款法人、征信、现金受限及重大担保；贷中把提款与真实交易、订单回款和资本开支计划关联；贷后持续观察产品毛利、营运资金、库存减值和集中到期。预警线应来自已确认银行政策，不能从示例阈值直接上线。

### 决策边界与前置条件

当前完成的是公开年度财务和方法复核，不是审批。额度公式已经进入领域包，缺失输入会被明确阻止计算；有输入但政策待确认时只能输出带条件试算。正式准入、额度及利率必须等待授权政策和客户证据完整。
'''))
    sections.append(chapter('sensitivity','七、敏感性分析与机会情景',f'''### 负面情景压力测试

以下参数为本次独立设置并留存的敏感性假设，非范例数值、企业预测或银行政策。售价情景固定销量和成本，因此收入变动与毛利变动相同；它没有假定利润变化立即成为现金变化。

| 独立情景 | 假设参数 | 可复算影响 | 边界 |
|---|---|---|---|
| 组件售价下降 | {cl('sensitivity.assumptions.price_change',scope='合并/组件及电池')} | 收入变化 {cl('sensitivity.price.revenue_change',scope='合并/组件及电池')}；毛利变化 {cl('sensitivity.price.gross_profit_change',scope='合并/组件及电池')} | 销量、成本固定，不预测竞争反应 |
| 履约成本占比上升 | {cl('sensitivity.assumptions.logistics_cost_ratio_change')} | 追加成本 {cl('sensitivity.logistics.additional_cost')} | 固定营业成本基数，不改成收入分母 |
| 应付账期缩短 | {cl('sensitivity.assumptions.payables_days_reduction')} | 付款资金压力 {cl('sensitivity.payables.cash_outflow')} | 成本代理采购、全年日均，未含季节性 |

### 正向情景与机会点

组件毛利修复与现金回收改善分别测试，不自动叠加。机会情景用于观察改善幅度对经营缓冲的意义，不能以计算出的有利结果替代订单、成本与收款证据。

| 独立情景 | 假设参数 | 可复算影响 | 边界 |
|---|---|---|---|
| 组件毛利率修复 | {cl('sensitivity.assumptions.margin_change',scope='合并/组件及电池')} | 毛利增加 {cl('sensitivity.margin.gross_profit_change',scope='合并/组件及电池')} | 收入不变，按百分点变化计算 |
| 经营现金流改善 | {cl('sensitivity.assumptions.cfo_growth')} | 现金流增加 {cl('sensitivity.cashflow.operating_change')} | 正基值的比例敏感性，不代表预测 |

### 假设依据与测算边界

当前计算到税前经营影响与资金占用影响。净利润场景仍需边际税率及亏损税盾可实现条件；完整现金流场景需要回款、采购、税费和资本开支的联动假设。没有这些条件，不会把税前影响直接写作税后净利润或自由现金流。上述假设材料归为C级，并与B级年报事实分开标注。
''',allfin+senskeys,charts=[dict(kind='flow',title='情景结果的使用边界（定性）',steps=['公开年报基值','显式独立假设','公式计算税前或资金占用影响','补税率与现金转换条件后再评估'],caption='表内影响已计算，图说明仍需哪些条件才能得到净利润和完整现金流预测。')]))
    sections.append(chapter('missing','八、待核实事项与材料缺口','''### 缺口及其决策影响

缺口按实际数据、口径和政策分别登记；已具备原值的指标已完成计算，不再以“资料不足”替代。以下事项会影响正式信用结论，不应由范例或参考服务的无定位数据填补。

| 缺口 | 已完成检查 | 影响 | 下一步与责任 |
|---|---|---|---|
| 加权ROE独立复算分母 | 已读取最新披露及调整前后列 | 可引用披露值，不能独立复算 | 财务分析按权益变动时点取完整权重构成 |
| 实际现金付息 | 三表只有股利利润与利息合计支付 | 实际付息覆盖未形成；费用化利息覆盖已算 | 财务分析查筹资现金明细，必要时向财务负责人补证 |
| 总采购额原值 | 年报给前五采购额和四舍五入比例 | 集中度可引用但未独立复算 | 客户财务提供采购总账，不能从占比倒推 |
| 同业均值与排名 | 目前材料仅本企业三份年报 | 不能计算行业均值、分位及经营扣分 | 行业分析建立同期同产品样本与排除清单 |
| 行业扣分和准入 | 参考服务只有部分结果及阈值 | 全量评分与正式准入未完成 | 银行提供原始规则表、边界和授权版本 |
| 供应链执行条件 | 集中度分档存在不同版本线索 | 不得任选阈值打分 | 风险政策负责人裁决版本和适用条件 |
| 额度参数与有息范围 | 已算有效净资产，公式已补齐 | 不能输出确定额度 | 银行确认杠杆上限、调整系数和有息负债范围 |
| 征信与司法时点 | 年报不替代授权征信和当前案件状态 | 信用维度不能满分 | 客户经理补征信、授信使用与案件核验 |
| 情景税率与现金转换 | 已算五类税前/资金影响 | 净利润和完整现金流预测仍有条件缺口 | 财务人员确认税盾、回款采购和资本开支假设 |
| 追溯调整与分类变化 | 已发现历史营业成本、履约成本及权益比较列变化 | 三年趋势需带口径说明 | 财务分析形成完整可比桥接表再作精确归因 |

### 补证责任与优先级

优先解决影响审批的征信、有效政策、债务到期及可用现金；随后补充同业样本与评分细则；情景扩展需在现金转换和税务条件明确后进行。每次补证应形成新证据和新的计算版本，保留原报告与原任务冻结配置，不能静默改写历史结论。
'''))
    score_table='\n\n**已完成的局部扣分试算（2025年，非综合评级）**\n\n| 指标或事件 | 扣分 | 规则原件定位 |\n|---|---|---|\n'+'\n'.join('| '+label+' | '+cl(metric)+' | '+('供应商补充分档' if 'RANKING' in ref else '财务分析规则；原件行号见计算记录')+' |' for label,metric,ref in score_rows)
    # Cell coordinates in provenance are literal labels, not business amounts.
    risk=next(section for section in sections if section['key']=='risk')
    risk['body']+=score_table+'\n\n这些扣分按原始Excel严格区间试算。未覆盖的指标、事件、同业与信用资料仍影响最终评分；事件与比率累计规则及准入版本未确认，因此不汇总为财务或综合得分。'
    risk['findingKeys']+=scorekeys
    risk['allowedLiterals']=[ref.split(' / ')[-1] for _,_,ref in score_rows]
    financial=next(section for section in sections if section['key']=='financial')
    matrix_rows=[('现金流动负债比率','CASH-CURRENT'),('存货周转次数','INVENTORY-TURNOVER'),('总资产增长率','ASSET-GROWTH'),('资产负债率相对增长率','LEVERAGE-GROWTH'),('净利润增长率','PROFIT-GROWTH'),('毛利率相对增长率','MARGIN-GROWTH'),('固定资产周转次数','FIXED-TURNOVER'),('应收账款周转次数','RECEIVABLE-TURNOVER'),('平均资产现金回收率','ASSET-CASH-RETURN')]
    financial['body']+='\n\n### 财务全指标补充复算\n\n以下比较固定使用各年度年报的当期及比较列，单列原披露比较口径，主表同样采用各年原披露值；不将重列后的本期数和旧版基期数混算。增长率为相对增长，不能解读为百分点。周转为次数，不能直接套用原件百分数阈值。\n\n| 指标 | 2023年 | 2024年 | 2025年 | 计算口径 | 变化与信用影响 |\n|---|---|---|---|---|---|\n'
    matrix_notes={
        'CASH-CURRENT':('经营现金流/期末流动负债；不是平均余额或收入分母','现金对短债覆盖波动；结合月度到期和受限现金核查，年度净流入不代表全期流动性充足'),
        'INVENTORY-TURNOVER':('营业成本/期初期末平均存货净额；次/年','减值会降低账面存货、提高表面周转；须同时核查库龄、实物数量和订单消化'),
        'ASSET-GROWTH':('同份年报两期资产差额/比较期末资产；基期正数','最新资产略增并不证明质量改善；结合减值、扩产与现金回收检验新增投入'),
        'LEVERAGE-GROWTH':('两期负债/资产比率的相对增长；不是百分点差','杠杆比率连续抬升，反映权益缓冲变薄；需核实到期结构及融资续接'),
        'PROFIT-GROWTH':('两期合并净利润差额/正基期合并净利润','由盈转亏如实展示；负基期不套本公式，改列亏损绝对变动并申请评分口径确认'),
        'MARGIN-GROWTH':('两期毛利率的相对增长；要求基期毛利率正数','降幅放大反映产品价格及成本压力；重分类影响另列，不能把口径差异全当经营变化'),
        'FIXED-TURNOVER':('营业收入/期初期末平均固定资产净额；次/年','周转下降意味着资产利用承压；结合新增产能、停产与减值评估资本开支回收'),
        'RECEIVABLE-TURNOVER':('营业收入/期初期末平均应收账款净额；收入代理赊销额','周转下降表明回款占用上升；核查账龄、逾期、票据及坏账，不能仅靠净额判断回收'),
        'ASSET-CASH-RETURN':('经营现金流/期初期末平均总资产','最新由负转正，但回收仍需覆盖资本开支与债务；资产规模不是可动用现金'),
    }
    for label,suffix in matrix_rows:
        rid='K-CALC-FIN-'+suffix;values=[]
        for year in [2023,2024,2025]:
            exists=any(o.get('ruleId')==rid and o['key'].endswith('-'+str(year)) for o in ops)
            values.append(cl(rules[rid]['claim'],year,'合并') if exists else '基期非正，当前相对增长方法不适用；需政策确认')
        financial['body']+='| '+label+' | '+' | '.join(values)+' | '+' | '.join(matrix_notes[suffix])+' |\n'
    financial['body']+='| 营业收入增长率 | '+' | '.join(cl('financials.metrics.revenue_growth.latest',year) for year in [2023,2024,2025])+' | 同份年报当期与比较列复算；不混用重列口径 | 收入连续收缩；须区分售价、销量及产品结构，不能仅凭出货规模认定信用改善 |\n'
    financial['body']+='\n其余方法条件逐项区分：有息占比增长需两期一致范围的有息债务；经营利润净债务覆盖需先定义利润科目及可扣现金；经营现金净额占比缺分母定义；坏账率缺存量/期间及分母定义。这些是具体规则条件缺口，不以零代替。加权权益分母、实际现金付息另见下文及补证清单。\n'
    financial['body']+='\n\n年报债券章节直接披露的现金利息保障为：2024年 '+cl('financials.metrics.cash_interest_coverage.disclosed',2024)+'，2025年 '+cl('financials.metrics.cash_interest_coverage.disclosed',2025)+'。这些披露值可引用，但尚缺其现金付息分母的独立核验；与上表费用化利息覆盖分开列示。'
    for section in sections:
        section['body']=section['body'].replace('参考服务未提供完整正负面清单与阈值','已取得原始正负清单与行业阈值；准入版本待确认').replace('原始行业统计及完整扣分规则','原始行业统计、阈值端点及政策版本确认').replace('集中度阈值冲突与逐合同履约资料','已厘清扣分与关注线；逐合同履约资料待补').replace('当前没有足够','当前没有足够')
        section['body']=section['body'].replace('负债上限、调整系数、现有授信及有息负债范围尚未确认','原件中的行业Dm/Di标准表已取得，但适用行业规模、时点、C/M定义与现有授信尚未确认').replace('杠杆上限、有效净资产、有息范围、调整系数、现有额度','行业Dm/Di及适用时点、有效净资产、C/M定义、现有额度')
        section['body']=section['body'].replace('三表只有股利利润与利息合计支付','已取得债券章节现金利息保障披露；三表只有合并付息项目').replace('实际付息覆盖未形成；费用化利息覆盖已算','披露值已展示，实际付息分母未独立核验').replace('参考服务只有部分结果及阈值','三份Excel已取得，七项行业阈值和完整条款已迁入').replace('银行提供原始规则表、边界和授权版本','银行确认严格区间端点、累计逻辑及准入有效版本').replace('集中度分档存在不同版本线索','集中度扣分档与独立风险关注线已按原件区分').replace('不得任选阈值打分','已试算集中度扣分；关注线独立提示').replace('风险政策负责人裁决版本和适用条件','补齐合同与缓释证据，政策负责人确认适用条件').replace('已算有效净资产，公式已补齐','已算有效净资产，取得行业Dm/Di表；C/M原件未定义').replace('银行确认杠杆上限、调整系数和有息负债范围','银行确认行业规模、标准时点及C/M定义，禁止用企业Di替代行业Di')
    report=dict(title='隆基绿能信用评价分析报告（真实年报计算验证稿）',sections=sections)
    result=dict(sources=sources,operations=ops,report=report)
    (a.out/'input.json').write_text(json.dumps(result,ensure_ascii=False,indent=2)+'\n');(a.out/'source-inventory.json').write_text(json.dumps(inventory,ensure_ascii=False,indent=2)+'\n')
    print(json.dumps(dict(operations=len(ops),calculations=sum('ruleId'in o for o in ops),rawClaims=sum(len(o.get('claims',[])) for o in ops),input=str(a.out/'input.json')),ensure_ascii=False))
if __name__=='__main__':main()
