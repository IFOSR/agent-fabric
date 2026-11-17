#!/usr/bin/env python3
"""Add independently fetched NEA statistics to the isolated credit acceptance.
The archived source text/digests are evidence, never the example PDF's numbers.
Run after validate_credit_assurance.py. This does not modify a live task.
"""
import argparse
import hashlib
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--out', type=Path, default=ROOT / 'docs/validation/2026-11-14/credit-governance')
    out = parser.parse_args().out
    data = json.loads((out / 'input.json').read_text())
    section = next(s for s in data['report']['sections'] if s['key'] == 'industry')
    inventory = json.loads((out / 'sources/inventory.json').read_text())
    text = {}
    for item in inventory:
        path = out / 'sources' / item['file']
        assert hashlib.sha256(path.read_bytes()).hexdigest() == item['sha256']
        year = str(item['year'])
        text[year] = path.read_text()
        data['sources'].append(dict(id='nea-' + year, name=item['title'] + '.txt', path=str(path.resolve()), url=item['url']))

    def raw(metric, value, unit, year, quote, period='2025'):
        assert quote in text[year], quote
        return dict(metric=metric, value=value, unit=unit, entity='全国', period=period, sourcePeriod=year,
                    scope='国家能源局光伏建设运行全年口径', source='nea-' + year, quote=quote)

    def operation(key, rule, inputs, title):
        data['operations'].append(dict(key=key, ruleId=rule, inputs=inputs, title=title,
                                      statement='按国家能源局实际发布的展示原值复算；概数舍入可能与机构直接发布同比不同，不改变银行政策效力。'))
        section['findingKeys'].append(key)

    rows = [
        ('PV', 'new_installed_capacity_pv', 'GW', 317, 278, '全国光伏新增装机3.17亿千瓦', '全国光伏新增装机2.78亿千瓦', '光伏新增装机', 1, 2),
        ('STATION', 'new_installed_capacity_power_station', 'GW', 164, 159, '集中式光伏新增1.64亿千瓦', '集中式光伏1.59亿千瓦', '集中式新增装机', 2, 3),
        ('DISTRIBUTED', 'new_installed_capacity_distributed_pv', 'GW', 153, 118, '分布式光伏新增1.53亿千瓦', '分布式光伏1.18亿千瓦', '分布式新增装机', 3, 4),
        ('GENERATION', 'solar_power_generation', '亿千瓦时', 11700, 8341, '全国光伏发电量1.17万亿千瓦时', '全国光伏发电量8341亿千瓦时', '光伏发电量', 5, 6),
    ]
    table = '| 行业指标 | 本期原值 | 上年同期原值 | 同比复算或比例 | 局部扣分试算 | 信用影响 |\n|---|---|---|---|---|---|\n'
    supported = {}
    for suffix, name, unit, current, previous, cq, pq, title, score, obligation in rows:
        key = 'industry-' + suffix.lower()
        metric = 'industry.metrics.' + name + '_yoy'
        operation(key, 'K-CALC-PV-IND-' + suffix + '-YOY', {
            'CURRENT': raw('industry.raw.' + name, current, unit, '2025', cq),
            'PRIOR': raw('industry.raw.prior_' + name, previous, unit, '2024', pq),
        }, title + '同比复算')
        operation(key + '-score', 'K-SCORE-PV-IND-' + str(score), {'X': dict(findingKey=key, metric=metric, period='2025')}, title + '分段试算')
        supported['OB-PV-IND-' + str(obligation)] = key
        token = lambda m: '{{claim:' + m + '@2025}}'
        table += '| ' + ' | '.join([title, token('industry.raw.' + name), token('industry.raw.prior_' + name), token(metric), token('score.deductions.ind_' + str(score)), '规模仍增长；增量不能直接证明制造毛利或电站项目收益改善']) + ' |\n'
    for year, value in [('2024', 96.8), ('2025', 95)]:
        key = 'industry-curtailment-' + year
        operation(key, 'K-CALC-PV-IND-CURTAILMENT', {'UTIL': raw('industry.raw.national_pv_utilization_rate', value, 'percent', year, '全国光伏发电利用率' + str(value) + '%', year)}, '全国弃光率互补复算')
        operation(key + '-score', 'K-SCORE-PV-IND-6', {'X': dict(findingKey=key, metric='industry.metrics.national_pv_curtailment_rate', period=year)}, '弃光率分段试算')
    supported['OB-PV-IND-1'] = 'industry-curtailment-2025'
    table += '| 全国弃光率 | {{claim:industry.metrics.national_pv_curtailment_rate@2025}} | {{claim:industry.metrics.national_pv_curtailment_rate@2024}} | 发电利用率的同定义互补比例 | {{claim:score.deductions.ind_6@2025}} | 消纳压力上升，需进一步核验融资项目所在省份及交易收益 |\n'
    table += '\n表中同比是按发布概数复算，不能冒充未经舍入的统计精确值；行业扣分只是原件待确认规则的局部试算，不汇总成行业总分。价格指数与电源投资完成额尚未取得原始序列，需继续补证。\n\n'
    section['body'] = section['body'].replace('范例的装机增长及弃光率数值不作为证据，本次取证聚焦年报计算；宏观指标须另取统计原文。', '已补取国家能源局原始统计，并对同比与消纳比例复算；未使用范例数值。')
    section['body'] = section['body'].replace('待取得同期统计公告及区域口径', '国家能源局全国同期统计已取得，项目所在省份及消纳时段仍待补')
    section['body'] = section['body'].replace('### 行业地位及排名', table + '### 行业地位及排名')
    section['charts'].append(dict(kind='line', title='全国弃光率变化', metrics=['industry.metrics.national_pv_curtailment_rate@2024', 'industry.metrics.national_pv_curtailment_rate@2025'], caption='按国家能源局同定义发电利用率折算，消纳压力上升；全国年值不能替代具体省份、月份及融资项目评估。'))
    for item in section['assessments']:
        if item['obligationId'] in supported:
            item.update(status='supported', analysis='同期国家能源局统计已取证，按冻结公式复算并执行分段试算，原值、公式与局限见正文。', creditImpact='局部指标支持行业风险分析，但待确认政策与缺失指标阻止形成完整准入分数。', nextAction='行业岗补足价格和投资序列，风险岗核查项目区域，政策岗确认正式评分版本。', findingKeys=[supported[item['obligationId']]])
            item.pop('reason', None)
        elif item['obligationId'] in ['OB-PV-IND-5', 'OB-PV-IND-7']:
            item['reason'] = '已检查国家能源局建设运行统计，该来源未提供SPI月度原始序列或太阳能电源投资完成额；需另取同花顺指数/中电联投资原件。'
        elif item['obligationId'] == 'OB-INDUSTRY':
            item['analysis'] = '已补国家能源局装机、发电与消纳统计；行业趋势需与制造业价格、成本和现金流传导共同分析，不以规模增长替代盈利判断。'
    (out / 'input.json').write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n')
    print(json.dumps(dict(operations=len(data['operations']), industryCovered=len(supported), sources=inventory), ensure_ascii=False))


if __name__ == '__main__':
    main()
