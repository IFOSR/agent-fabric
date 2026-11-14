#!/usr/bin/env python3
"""Import rule-only workbook rows from a reviewed credit-agent checkout.
Keeps original files, cell provenance and unresolved boundaries. Never imports
case metrics, sample scores or report values as borrower facts.
"""
import argparse,copy,hashlib,json,re,shutil,subprocess,zipfile
from pathlib import Path
from xml.etree import ElementTree as E
ROOT=Path(__file__).resolve().parents[1]
NS={'m':'http://schemas.openxmlformats.org/spreadsheetml/2006/main'}

def workbook(path):
    z=zipfile.ZipFile(path);ss=[]
    if 'xl/sharedStrings.xml' in z.namelist():ss=[''.join(x.itertext()) for x in E.fromstring(z.read('xl/sharedStrings.xml')).findall('m:si',NS)]
    rel={r.attrib['Id']:r.attrib['Target'] for r in E.fromstring(z.read('xl/_rels/workbook.xml.rels'))};out={}
    for s in E.fromstring(z.read('xl/workbook.xml')).findall('m:sheets/m:sheet',NS):
        target=rel[s.attrib['{http://schemas.openxmlformats.org/officeDocument/2006/relationships}id']];target=target.lstrip('/') if target.startswith('/') else 'xl/'+target
        rows={}
        for row in E.fromstring(z.read(target)).findall('m:sheetData/m:row',NS):
            cells={}
            for c in row:
                v=c.find('m:v',NS);inline=c.find('m:is',NS);value=v.text if v is not None else ''.join(inline.itertext()) if inline is not None else ''
                if c.attrib.get('t')=='s':value=ss[int(value)]
                if value:cells[c.attrib['r']]=value
            if cells:rows[int(row.attrib['r'])]=cells
        out[s.attrib['name']]=rows
    return out

def main():
    p=argparse.ArgumentParser();p.add_argument('reference',type=Path);a=p.parse_args();repo=a.reference;sha=subprocess.check_output(['git','-C',str(repo),'rev-parse','HEAD'],text=True).strip()
    pkg=ROOT/'packages/photovoltaic-credit';sources=pkg/'sources';sources.mkdir(exist_ok=True)
    books={};inventory=[]
    for name in ['光伏滤网规则更新-0413.xlsx','补充规则-to殷总20260427.xlsx','to-殷总补充得分2.xlsx']:
        src=repo/'docs'/name;shutil.copyfile(src,sources/name);books[name]=workbook(src)
        inventory.append(dict(file=name,sha256=hashlib.sha256(src.read_bytes()).hexdigest(),repository='https://github.com/IFOSR/credit-agent',commit=sha,path='docs/'+name,authority='B',status='pending',note='原件含历史样本数据；只有下列规则投影被执行，不将企业样本或示例分数导入事实。'))
    # The policy clauses come from Word, not the workbooks. A repeat import
    # must keep that original and its verified paragraph mapping in the inventory.
    policy_name='光伏行业2025—2026年趋.docx'
    policy_src=repo/'docs'/policy_name
    policy_index=json.loads((sources/'policy-paragraphs.json').read_text())
    w={'w':'http://schemas.openxmlformats.org/wordprocessingml/2006/main'}
    with zipfile.ZipFile(policy_src) as document:
        paragraphs=[''.join(t.text or '' for t in row.findall('.//w:t',w)) for row in E.fromstring(document.read('word/document.xml')).findall('.//w:p',w)]
    for item in policy_index['paragraphs']:
        n=item['paragraph']
        if not 1 <= n <= len(paragraphs) or paragraphs[n-1] != item['text']:
            raise ValueError(f"政策原文或段落已变更，必须人工重新定位 {item['id']}，不能沿用旧出处")
    policy_digest=hashlib.sha256(policy_src.read_bytes()).hexdigest()
    shutil.copyfile(policy_src,sources/policy_name)
    policy_index.update(file=policy_name,sha256=policy_digest)
    (sources/'policy-paragraphs.json').write_text(json.dumps(policy_index,ensure_ascii=False,indent=2)+'\n')
    inventory.append(dict(file=policy_name,sha256=policy_digest,repository='https://github.com/IFOSR/credit-agent',commit=sha,path='docs/'+policy_name,authority='B',status='pending',note='迁入合规与信贷投向原文；行业观点不是当前企业事实或已授权银行政策。'))
    (sources/'inventory.json').write_text(json.dumps(inventory,ensure_ascii=False,indent=2)+'\n')
    notes=[]
    def entry(id,title,body,ref,status='pending',kind='rule'):
        notes.append(f'<!--@\nid: {id}\ntitle: {title}\nkind: {kind}\nauthority: B\nstatus: {status}\nroles: [main, financial-analyst, industry-analyst, risk-analyst, company-analyst]\nsourceRef: {ref}; IFOSR/credit-agent@{sha}\n-->\n{body}\n')
    def rowtable(rows,columns):
        return '| 原件行号 | '+' | '.join(columns.values())+' |\n|---|'+'---|'*len(columns)+'\n'+'\n'.join('| '+str(n)+' | '+' | '.join(str(c.get(col+str(n),'' )).replace('|','/').replace('\n','；') for col in columns)+' |' for n,c in rows.items())
    base=books['光伏滤网规则更新-0413.xlsx'];supp=books['补充规则-to殷总20260427.xlsx'];extra=books['to-殷总补充得分2.xlsx']['Sheet1']
    entry('K-PV-REF-FINANCIAL','财务完整规则原件：二十五指标与十三事件',rowtable({n:r for n,r in supp['财务分析规则'].items() if n>=2},{'C':'信号','D':'指标或事件','E':'原文阈值'})+'\n重大/一级/二级/三级扣分分别为2.5/1.5/1/0.5（G4:H7）。区间原文为严格大于/小于，端点未定义时返回不可判定，不默认零扣分。固定资产及应收周转率阈值写作百分数，单位需确认后才自动评分；增长率基期为负时需明确口径。资产负债率等部分等级与风险方向不单调，保留原文而不擅自调换。事件与比率是否累计扣分尚待确认，因此部分指标扣分不能称完整财务得分。','补充规则-to殷总20260427.xlsx / 财务分析规则 A1:H89')
    entry('K-PV-REF-CREDIT','信用、公司治理与否决完整清单',rowtable({n:r for n,r in base['风险评估-客户'].items() if n>=90},{'B':'维度','C':'等级','D':'事件'})+'\n\n'+rowtable({n:r for n,r in base['否决项'].items() if n>=2},{'A':'分类','B':'项目','C':'条件','D':'处理'})+'\n股权冻结实际位于风险评估-客户第90行，JSON投影的第91行是错位。缺失征信与风险事件数据不是false；逐项取证，不把未命中清单认定为信用满分。电站D4416特定否决条件不得直接应用到全部光伏制造主体。','光伏滤网规则更新-0413.xlsx / 风险评估-客户 A90:D156；否决项 A2:G52')
    entry('K-PV-REF-ADMISSION','准入版本差异与合规材料清单',rowtable({n:r for n,r in base['模型框架'].items() if 9<=n<=20},{'B':'等级','C':'区间','D':'关键条件','E':'管理要求'})+'\n\n'+rowtable({n:r for n,r in supp['合规准入规则'].items() if 5<=n<=27},{'C':'清单要求'})+'\n原件区间≤70/71–85/≥86与同表条件75/90存在不一致；源码 admission_policy.json 声明用户于2026-06-04更新为≤75、75<分数<90、≥90，且禁止优先于条件、条件优先于优先准入。必须由本行确认使用的版本，不能把源码中的用户声明当当前银行授权。缺必报材料的“暂停审批”与允许继续公开研究应区分。','光伏滤网规则更新-0413.xlsx / 模型框架 B9:E20；补充规则-to殷总20260427.xlsx / 合规准入规则 C5:C27')
    entry('K-PV-REF-INDUSTRY','七项行业指标完整阈值',rowtable({n:r for n,r in extra.items() if 3<=n<=9},{'A':'指标','B':'频率','C':'单位原文','D':'来源','E':'方向','F':'较差','G':'较低','H':'中等','I':'良好','J':'优秀'})+'\n扣分：较低至中等0.5、较差至较低1.5、较差以下3（L3:M5）。负向指标按风险方向反向比较。端点是否归属未写明，本包返回不可判定；SPI原文单位0由指标名称解释为指数，仍需核对发布口径。行业标准参数不是企业或当期统计事实，实际值需从各发布机构取证，同期同频比较。七项未齐不得用部分扣分折算行业总分。','to-殷总补充得分2.xlsx / Sheet1 A2:M9')
    entry('K-PV-REF-RANKING','排名与供应链评分原件',rowtable({n:r for n,r in extra.items() if n>=14},{'A':'维度','B':'项目','C':'说明','E':'扣分'})+'\n前五供应商集中度>80%扣1.5，>50%且≤80%扣0.5，其余0，互斥取最高一档。模型框架C29的≥60%是风险关注/缓释线，独立保留，不与扣分冲突。排名采用rank/n分位的算法来自源码；并列名次处理原件未定义，先核对同分政策，不得用输入顺序打破同分。收入加权必须拥有全部适用板块，不能默认等权或剔除缺失板块重归一化。缺同业样本不能给经营满分。','to-殷总补充得分2.xlsx / Sheet1 A14:E19、C23；光伏滤网规则更新-0413.xlsx / 行业地位排名规则 B3:D7、模型框架 C29')
    entry('K-PV-REF-LIMIT','额度参数原义、行业标准与适用条件',rowtable(base['额度计算'],{'A':'客户/行业类别','B':'Dm或定义','C':'Di'})+'\nDm为行业资产负债率、Di为行业带息负债比率，均取所属细分行业标准平均值，不能用客户自身比率替代。L0取基期总负债，EQU为基期所有者权益；新准则NA扣长期待摊、无形、递延所得税资产。经营期须超过两个会计年度并确认大中/小微和行业分类。表中行业标准已取得，但适用时点及本行认可需确认。C/M未在原件中定义，源码默认1属于实现假设，不迁移为政策缺省。','光伏滤网规则更新-0413.xlsx / 额度计算 A1:C16')
    entry('K-PV-REF-AUDIT','参考项目迁移边界及发现的差异','规则文件已按仓库commit和SHA-256保存。没有导入 cases、financial_health_metrics、supply_chain_metrics 等公司事实缓存；没有把Excel模型框架I列示例得分作为真实评分。源码目前存在仅EBITDA参与财务评分、缺排名时经营满分、无已知治理事件时信用满分、默认额度参数、财务费用代替费用化利息、百分比与ratio混标等问题，本包不复制这些行为。原件有歧义、缺条件、单位不明的规则保留为明确缺口，数学核算通过不等于政策被批准。','参考仓库 scripts/run_risk_scorer.py、scripts/report_sections/risk_and_credit_advice.py、industries/photovoltaic/rules；原件见sources/inventory.json')
    (pkg/'knowledge/reference-rulebook.md').write_text('\n'.join(notes))
    metrics={};rules=[]
    def rule(id,metric,unit,cases,ref,title,output=None,constraints=None):
        output=output or 'score.deductions.'+id.lower().replace('k-score-pv-','').replace('-','_')
        metrics[metric]=unit;metrics[output]='point'
        r=dict(id=id,authority='B',status='pending',check='formula',expr='0',inputs={'X':{'metric':metric,'required':True}},params={'inputUnits':{'X':unit},'cases':cases,'policyDerived':True,'aggregation':'partial_only'},constraints=constraints or ['X == X'],tolerance={'absolute':1e-8,'relative':1e-8},claim=output,unit='point',category='calculation',severity='error',businessMeaning=title+'；规则试算，不等于已批准评分',affects=['risk','financial','industry','operations'],sourceRef=ref)
        rules.append(r);return r
    def case(cond,value):return {'when':[cond],'expr':str(value)}
    alerts=json.loads((repo/'industries/photovoltaic/rules/industry_alert_rules.json').read_text())['alerts']
    for i,alert in enumerate(alerts):
        row=extra[i+3];poor,low,medium=[float(row[c+str(i+3)]) for c in 'FGH'];higher=row['E'+str(i+3)]=='+';op='<' if higher else '>';rev='>' if higher else '<'
        cases=[case(f'X {op} {poor}',3),case(f'{poor} {op} X {op} {low}',1.5),case(f'{low} {op} X {op} {medium}',0.5),case(f'X {rev} {medium}',0)]
        metric=alert['metric_id'].replace('industry.','industry.metrics.');rule('K-SCORE-PV-IND-'+str(i+1),metric,'point' if i==3 else 'percent',cases,'K-PV-REF-INDUSTRY / Sheet1 A'+str(i+3)+':M'+str(i+3),alert['metric_name']+'扣分')
    rule('K-SCORE-PV-SUPPLIERS','operations.supply_chain.top_supplier_concentration','ratio',[case('0 <= X <= 0.5',0),case('0.5 < X <= 0.8',0.5),case('0.8 < X <= 1',1.5)],'K-PV-REF-RANKING / Sheet1 C23','供应商集中度扣分',constraints=['X >= 0','X <= 1'])
    rank=rule('K-SCORE-PV-RANKING','operations.ranking.percentile','ratio',[case('0 < X <= 0.2',0),case('0.2 < X <= 0.4',0.5),case('0.4 < X <= 0.6',1),case('0.6 < X <= 0.8',1.5),case('0.8 < X <= 1',3)],'K-PV-REF-RANKING / Sheet1 E15','已核实名次分位扣分（不推定缺失排名）',constraints=['X > 0','X <= 1'])
    # Numeric financial rows with unambiguous normalized units. The remaining
    # workbook rules are preserved verbatim in knowledge with explicit gaps.
    mapping={5:('financials.metrics.ebitda_margin.latest','ratio'),8:('financials.metrics.gross_margin.latest','ratio'),17:('financials.metrics.cash_current_liabilities_ratio.latest','ratio'),35:('financials.metrics.current_ratio.latest','times'),38:('financials.asset_liability_ratio.latest','ratio'),41:('financials.metrics.quick_ratio.latest','times'),47:('financials.metrics.revenue_growth.latest','percent'),50:('financials.metrics.interest_coverage.latest','times'),53:('financials.metrics.net_margin.latest','ratio'),59:('financials.cashflow.operating_net','cny'),62:('financials.metrics.free_cash_flow.latest','cny'),74:('financials.metrics.inventory_turnover.latest','times')}
    rows=supp['财务分析规则'];deductions={'重大风险信号':2.5,'一级风险信号':1.5,'二级风险信号':1,'三级风险信号':0.5}
    for start,(metric,unit) in mapping.items():
        cases=[];bounds=[]
        for n in range(start,start+3):
            row=rows[n];text=row['E'+str(n)];parts=re.findall(r'(大于|小于)(-?[\d.]+)(%|亿元|亿|倍)?',text);assert parts,text;conditions=[]
            for op,num,suffix in parts:
                val=float(num)
                if suffix=='%' and unit!='percent':val/=100
                if suffix in ['亿','亿元']:val*=1e8
                conditions.append('X '+('>' if op=='大于' else '<')+' '+str(val));bounds.append(val)
            cases.append({'when':conditions,'expr':str(deductions[row['C'+str(n)]])})
        # Only the complementary healthy region is zero; every uncovered
        # interior endpoint remains not_evaluable rather than getting full points.
        final=rows[start+2]['E'+str(start+2)];health=f'X > {max(bounds)}' if final.startswith('小于') else f'X < {min(bounds)}'
        cases.append(case(health,0));title=rows[start]['D'+str(start)]
        rule('K-SCORE-PV-FIN-'+str(start),metric,unit,cases,f'K-PV-REF-FINANCIAL / 财务分析规则 D{start}:E{start+2}、G4:H7',title+'扣分')
    # Positive risk event with an unambiguous numeric condition, independently
    # listed to avoid claiming it can be accumulated with other penalties.
    rule('K-SCORE-PV-LOSS-CURRENT','financials.income.net_profit','cny',[case('X < 0',1.5),case('X >= 0',0)],'K-PV-REF-FINANCIAL / D80、G5:H5','当期净利润为负的事件扣分（是否与比率累计待确认）')
    (pkg/'rules/reference-score.yaml').write_text(json.dumps(rules,ensure_ascii=False,indent=2)+'\n')
    m=pkg/'package.yaml';s=m.read_text();existing=set(re.findall(r'(?:id: |"id": ")([\w.]+)',s))
    common=(ROOT/'packages/common-credit/package.yaml').read_text();existing.update(re.findall(r'(?:id: |"id": ")([\w.]+)',common))
    additions=''.join('    - '+json.dumps({'id':name,'unit':unit,'kind':'ratio' if unit=='ratio' else 'point'},ensure_ascii=False)+'\n' for name,unit in metrics.items() if name not in existing)
    s=s.replace('  knowledge:\n',additions+'  knowledge:\n')
    if 'knowledge/reference-rulebook.md' not in s:s=s.replace('  snapshot:\n','    - knowledge/reference-rulebook.md\n  snapshot:\n')
    if 'rules/reference-score.yaml' not in s:s=s.replace('  fixtures:\n','    - rules/reference-score.yaml\n  fixtures:\n')
    # Cases are synthetic policy regression inputs, never company facts.
    fixtures=[]
    for name,ruleid,value,expected in [('supplier-boundary50','K-SCORE-PV-SUPPLIERS',0.5,0),('supplier-boundary80','K-SCORE-PV-SUPPLIERS',0.8,0.5),('supplier-high','K-SCORE-PV-SUPPLIERS',0.81,1.5),('ebitda-low','K-SCORE-PV-FIN-5',0.026,2.5),('ebitda-boundary','K-SCORE-PV-FIN-5',0.1,None),('industry-boundary','K-SCORE-PV-IND-1',35.42,None),('industry-low','K-SCORE-PV-IND-1',10,0.5),('ranking-top','K-SCORE-PV-RANKING',0.2,0)]:
        r=next(x for x in rules if x['id']==ruleid);facts={r['inputs']['X']['metric']:value};expect={'allowUncovered':True,'verdicts':{ruleid:'not_evaluable' if expected is None else 'pass'},'notes':['仅覆盖本分段规则边界；通用公式由独立计算工具验收覆盖。']}
        if expected is not None:facts[r['claim']]=expected;expect['computed']={ruleid:expected}
        file='fixtures/reference-'+name+'.json';(pkg/file).write_text(json.dumps({'case':'synthetic-'+name,'note':'合成边界测试，不是企业事实。原件未定义的边界必须不可判定。','facts':facts,'expect':expect},ensure_ascii=False,indent=2)+'\n');fixtures.append(file)
    for file in fixtures:
        if file not in s:s+='    - '+file+'\n'
    m.write_text(s)
    print(json.dumps({'commit':sha,'workbooks':len(books),'knowledgeEntries':len(notes),'scoreRules':len(rules),'fixtures':len(fixtures)},ensure_ascii=False))
if __name__=='__main__':main()
