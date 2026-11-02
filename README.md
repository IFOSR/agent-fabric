# AF · Agent Fabric

> **Enterprise-grade multi-agent execution engine.**
> 把"一件复杂的事"变成一张可编排、可干预、可审计、可私有化的**执行图**。

**AF 不是产品，是产品的内核。** 它不与个人助理类 agent（Meta Muse / X Grok bot）抢人格与入口，
也不与办公 agent（腾讯 WorkBuddy / 豆包办公 / 千问办公）抢端上交互 ——
它补的是这两类产品都不提供的那一层：**长任务、多 worker、确定性上下文、人工卡点、审计与私有化执行**。

---

## 定位一句话

| | |
|---|---|
| **对谁** | 企业 IT / 平台团队；要私有化落地 agent 的集成商；要给办公 agent 做内网版的厂商（**不是终端用户**） |
| **替代什么** | 替代"用 prompt 串起来的一次性 agent 脚本"，以及"每家厂商各写一套多 agent 编排" |
| **不替代什么** | 不替代交互入口与文档能力、不替代人格与长期记忆、不替代模型、**不替代客户已有的提示词/skills/工具资产** |

---

## 核心差异点（只有五个）

1. **执行图** — 依赖 DAG + 能力路由 + 多 harness 混编
2. **确定性上下文** — Task 黑板 + Context Brief，跨轮跨 worker 不靠对话历史
3. **人工插入点框架化** — 审批点 / 追问点 / 接管点是调度原语，不是 prompt 里的约定
4. **审计与合规** — 每个结论可回指到 evidence 与 recordId，每个动作有授权来源
5. **私有化** — 不依赖云 API、凭据不出域、可接本地模型、可断网

---

## 三个平面

| 平面 | 回答的问题 | 客户能否替换 |
|---|---|---|
| **资产面 Capability Pack** | 用什么知识、工具、模型、策略 | ✅ 最常被替换（迁移主路径） |
| **协议面 Harness Adapter** | 怎么驱动这个进程 | ⚠️ 少被替换（仅 T1/T2/T3 触发） |
| **编排面 AF Core** | 谁做什么、何时停、怎么审计 | ❌ 不替换（这是 AF 的价值） |

**v1 默认 worker runtime = `pi`（`pi --mode rpc`）。**
客户已在用的 DeepSeek / CodeBuddy / Qwen Code 等，多数只需**导入资产为 Capability Pack**，
无需编写 adapter；确实需要保留自有 agent 进程时，按协议面分 A1/A2/B/C/D/E 五类接入。

---

## 文档

- **[产品需求文档 PRD v1.1](./docs/af-prd.md)** — 定位、场景、架构、核心契约（ARP / Capability Pack / Adapter 合同 / 黑板 / Context Brief / 权限与审批）、多租户演进、路线图、风险与验收标准

---

## 当前状态

**设计冻结，实现未启动。** PRD 已完成 30 条 ADR 决策；下一步是 3 周 POC：

| 硬指标 | 含义 |
|---|---|
| ① 上下文正确 | turn B 的 worker 能引用 turn A 的 finding/decision（Context Brief 非空且可回指） |
| ② 人工卡点 | worker 主动 `ask_coordinator` 能阻塞等待并拿到答复 |
| ③ 中途干预 | 任一 worker 被 `steer` 后在下一轮生效 |

---

## License

Apache-2.0
