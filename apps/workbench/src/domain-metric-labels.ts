// Display translations for existing metric identifiers. Package descriptions take
// precedence. These labels never alter formulas, values or their applicability.
const groups: Record<string, Record<string, string>> = {
  'financials.balance': {
    accounts_payable: '应付账款', accounts_receivable: '应收账款', current_assets: '流动资产', current_liabilities: '流动负债',
    deferred_expenses: '长期待摊费用', deferred_tax_assets: '递延所得税资产', fixed_assets: '固定资产', intangible_assets: '无形资产',
    interest_bearing_debt: '有息负债', inventory: '存货', parent_equity: '归属于母公司的所有者权益',
    total_assets: '资产总额', total_equity: '所有者权益', total_liabilities: '负债总额',
  },
  'financials.cashflow': {
    capital_expenditure: '资本开支', deferred_expense_amortization: '长期待摊费用摊销', fixed_asset_depreciation: '固定资产折旧',
    intangible_amortization: '无形资产摊销', interest_paid: '支付的利息', operating_net: '经营活动现金流量净额',
    other_depreciation_amortization: '其他折旧与摊销', right_of_use_depreciation: '使用权资产折旧',
  },
  'financials.income': {
    cost: '营业成本', interest_expense: '费用化利息', net_profit: '净利润', parent_net_profit: '归母净利润',
    profit_before_tax: '利润总额', revenue: '营业收入',
  },
  'financials.metrics': {
    cash_current_liabilities_ratio: '经营现金流与流动负债之比', current_ratio: '流动比率',
    depreciation_amortization: '折旧与摊销', 'depreciation_amortization.disclosed_four': '四项已披露折旧与摊销',
    ebitda: '息税折旧摊销前利润', ebitda_margin: '息税折旧摊销前利润率', free_cash_flow: '自由现金流',
    gross_margin: '毛利率', interest_coverage: '利息保障倍数', inventory_turnover: '存货周转率',
    net_margin: '净利率', quick_ratio: '速动比率', revenue_growth: '营业收入增长率',
  },
  'credit_limit_calculation': {
    C_adjustment_factor: '调整系数 C', M_adjustment_factor: '调整系数 M', Di_interest_bearing_debt_ratio: '行业有息负债比率参数',
    Dm_asset_liability_ratio: '行业资产负债率参数', EQU_owner_equity: '所有者权益', L0_total_liabilities: '负债总额', NA_effective_net_assets: '有效净资产',
  },
  'industry.raw': {
    national_pv_utilization_rate: '全国光伏利用率', new_installed_capacity_distributed_pv: '分布式光伏新增装机容量',
    new_installed_capacity_power_station: '集中式电站新增装机容量', new_installed_capacity_pv: '光伏新增装机容量',
    solar_power_generation: '太阳能发电量', solar_power_investment_completed: '太阳能发电完成投资额',
  },
  'industry.metrics': {
    national_pv_curtailment_rate: '全国弃光率', new_installed_capacity_distributed_pv_yoy: '分布式光伏新增装机同比',
    new_installed_capacity_power_station_yoy: '集中式电站新增装机同比', new_installed_capacity_pv_yoy: '光伏新增装机同比',
    solar_power_generation_yoy: '太阳能发电量同比', solar_power_investment_completed_yoy: '太阳能发电投资同比', spi_monthly_average: 'SPI 指数月均值',
  },
  'operations.segment': { capacity: '分业务产能', cost: '分业务成本', output: '分业务产量', revenue: '分业务收入' },
  'operations.supply_chain': {
    fulfilment_cost: '履约成本', top5_purchase: '前五大供应商采购额', top5_sales: '前五大客户销售额',
    top_supplier_concentration: '供应商集中度', total_purchase: '采购总额',
  },
  'sensitivity.assumptions': {
    cfo_growth: '经营现金流增长假设', logistics_cost_ratio_change: '履约成本率变动假设', margin_change: '毛利率变动假设',
    marginal_tax_rate: '边际税率假设', payables_days_reduction: '应付账款周转天数缩短假设', price_change: '售价变动假设',
  },
  'sensitivity.cashflow': { capital_expenditure: '情景资本开支', net_change: '现金流净变动', operating_net: '情景经营现金流' },
  'sensitivity.profit': { pretax_change: '税前利润变动' },
};
const exact: Record<string, string> = {
  'subject.share_capital.total_shares': '总股本',
  'financials.asset_liability_ratio.latest': '资产负债率', 'financials.weighted_average_parent_equity': '加权平均归母权益',
  'operations.capacity_utilization.latest': '产能利用率', 'operations.overseas_revenue_ratio.latest': '海外收入占比',
  'operations.ranking.percentile': '排名分位',
};
export function metricDisplayName(id: string): string | undefined {
  if (exact[id]) return exact[id];
  for (const [prefix, labels] of Object.entries(groups)) {
    if (!id.startsWith(prefix + '.')) continue;
    let field = id.slice(prefix.length + 1).replace(/\.latest$/, '');
    let period = '';
    if (field.startsWith('opening_')) { period = '期初'; field = field.slice(8); }
    if (field.startsWith('prior_')) { period = '上期'; field = field.slice(6); }
    if (labels[field]) return period + labels[field];
  }
  return undefined;
}
