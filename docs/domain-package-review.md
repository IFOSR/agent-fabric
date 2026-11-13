# Domain Package 架构与实现 Review

评审日期：2026-11-13。范围：当前工作区（含未提交的 domain 模块、packages 和接线代码），对照 domain-package-design.md，重点审查构建、任务冻结、上下文、finding、报告、lint 与 replay。本文记录问题与建议，不修改业务实现。

## 1. 结论

“通用 Agent 执行内核 + 领域包”方向合理，值得继续。构建面与使用面分离、不可变 revision、知识/政策/快照/案例分离、确定性检查独立于模型，这些决策正确。现有实现也不是只有概念：分层加载、任务冻结、规则求值、角色知识过滤与 fixture 回放已有可运行代码。

但当前实现尚不满足“Agent 无法绕过闸门、数字可核、来源可溯”的核心承诺。子结果提交可以直接生成未校验的 CONFIRMED finding；报告不带 findingIds 就能输出被阻断的结论；模型选择 citations 可以排除应执行的规则。还有 Pi 工具协议未更新、政策未注入、首次导入漏 lint、依赖约束不生效等完整性问题。建议定位为原型，先修复执行闭环，再扩充领域资产。

更深的设计问题是把“事实错误”和“违反准入政策”都映射为 finding 降级并不合理。例如真实的低利润率应作为已核实风险进入报告，不能因为触发政策底线而消失。必须把事实可信度、计算正确性、政策判定和业务决策拆开。

## 2. 实现问题（按优先级）

P1：核心可靠性承诺失效，应优先修复。P2：确定场景下错误或发布质量缺口，应在产品化前补齐。下面明确区分动态复现与静态确认。

### F01 / P1：子 Agent 提交结果绕过 finding 闸门

- 位置：[real.rs:2746](../rust/src/real.rs#L2746)，尤其 2783 行开始的独立 INSERT。
- tool_submit_result 没有复用 tool_finding_commit，只要 evidenceRefs 非空就置 CONFIRMED，并丢掉 citations、facts 和 verdicts。
- 已复现：提交负债 100、资产 1000、结论负债率 90% 的子 finding，甚至使用不存在的证据 ID，数据库仍为 CONFIRMED，citations=[]、verdicts=[]。
- 影响：这是正常子 Agent 工作流，主 Agent 验收后也不会补做规则检查。“闸门必由”并未成立。
- 修复：所有 finding 写入口共用一个服务端提交函数；submit_result 引用已提交 finding ID，或逐条调用同一个校验流程。禁止任一入口直接以引用数组是否非空决定 CONFIRMED。

### F02 / P1：报告不传 findingIds 就能绕过第二闸门，必答章节也不受约束

- 位置：[real.rs:3034](../rust/src/real.rs#L3034)、[real.rs:3078](../rust/src/real.rs#L3078)。
- 服务端只校验模型主动提交的 findingIds，然后原样输出自由文本 body。没有从任务冻结的 delivery 契约确定章节集合、绑定与 required。
- 已复现：先生成一条被阻断的“负债率 90%”finding，再以一个未声明章节、无 findingIds 的正文输出同一错误数字和授信建议。渲染成功，missingSections=[]，任务进入 REVIEWING，模板要求的其他章节全部缺失。
- required 虽在 manifest::SectionBind 中解析，却没有进入 schema::DeliverySectionDef，构建时就丢失；真实链路也没有接 report.rs 的声明式组稿。
- 修复：服务端决定章节集合、必要章节和可引用 findings；数值与结论通过结构化 claim 引用插入正文；显式区分正式结论、风险、缺口。不能仅把 findingIds 设为必填，因为引用一个无关 finding 仍不能证明正文正确。

### F03 / P1：citations 由模型选择，会关闭规则；未知引用也不拒绝

- 位置：[real.rs:2537](../rust/src/real.rs#L2537)。
- citations 非空时，只执行 ID 与 citations 相等的规则。合法知识 ID 也可以用作 citation；未知 ID 只被收集进 unknownRules，不影响状态。
- 已复现：给错误负债率配一个普通知识 ID，或者 K-NOT-IN-PACKAGE，规则执行数均为 0，finding 都是 CONFIRMED。
- 另一端问题：citations 为空又会执行全部规则，导致一个行业结论因缺少额度公式等无关输入进入 UNVERIFIED。
- 修复：把“引用来源”和“规则适用性”拆开。服务端依据 finding 类型、指标、业务阶段、主体范围选择必查规则；citations 只能补充溯源，不能决定检查集合。必需规则缺输入与完全不适用规则也必须区分。

### F04 / P1：facts、statement、证据之间没有绑定，校验通过不代表结论正确

- 位置：[real.rs:2522](../rust/src/real.rs#L2522)、[domain/checker.rs:155](../rust/src/domain/checker.rs#L155)。
- checker 仅验证模型自报的扁平 facts。自由文本 statement 中的数字不参与核对，facts 也没有关联到证据中的具体值、单位、期间和主体。
- 已复现：statement 为“资产负债率 90%”，facts 中填负债 100、资产 1000、claim=0.1，规则通过，状态 CONFIRMED。
- 修复：引入结构化事实与 claim；数值包括 metricId、value、unit、entity、period、scope、evidenceId、locator、抽取/转换过程。正文引用 claim，由服务端格式化可验证数字。模型抽取仍需核验；公式自洽不能冒充原文真实性。

### F05 / P1：证据计数是调用者自报长度，证据权威也由调用者声明

- 位置：[real.rs:2556](../rust/src/real.rs#L2556)、[real.rs:2641](../rust/src/real.rs#L2641)、[real.rs:2673](../rust/src/real.rs#L2673)。
- evidence_excerpt 虽查 task_id，但找不到记录时只把 locator 标为 false，count 仍是入参长度。若没有执行 locator 规则，该无效引用仍足以获得 CONFIRMED。
- 已复现：引用 ev_does_not_exist，只选负债率公式规则，返回 evidenceCount=1、CONFIRMED。
- 证据 A/B/C 则直接读取 evidenceAuthority 入参，未传默认 B。模型可以将低等级来源自行声明为 A；这使 authority_min 只能检查模型声明，不能检查可信来源。
- 修复：证据存在、所属任务、材料版本与定位有效是提交的基础不变量，不是可选择的业务规则。权威信息来自受管理的来源登记/人工确认；模型只能给待确认建议。

### F06 / P1：Rust 新能力没有接进实际 Pi 工具协议

- 位置：[af-extension.ts:138](../rust/pi-extension/af-extension.ts#L138)、[af-extension.ts:165](../rust/pi-extension/af-extension.ts#L165)、[real.rs:1462](../rust/src/real.rs#L1462)。
- Rust 提供 knowledge_read，但 Pi extension 没注册 af_knowledge_read；finding_commit 和 submit_result 的参数 schema 也没有 citations、facts、evidenceAuthority。
- 已动态检查当前 af-extension.cjs 的实际 registerTool 结果：32 个工具，knowledgeReadRegistered=false；finding 参数只有 key/title/statement/evidenceRefs/confidence。检查时 mock 了 HTTP，没有调用模型服务。
- 影响：prompt 让模型调用知识分页工具，但该工具不存在；模型看不到结构化事实协议，直接 Rust 单元测试不能代表真实模型链路已打通。
- 修复：统一工具契约来源，同步服务端与 extension schema，重新构建 cjs；增加“服务端开放工具与 Pi 实际注册集合/参数一致”的契约测试。

### F07 / P1：首次导入和通用场景校验没有执行领域 lint

- 位置：[scenario/service.rs:899](../rust/src/scenario/service.rs#L899)、[scenario/service.rs:1458](../rust/src/scenario/service.rs#L1458)。
- import_legacy_editable 只读 composed.issues，而 compose 本身没有运行 lint。sync_packages 会显式运行 lint，两条路径行为不一致。
- 已复现：首次启动激活了包含 C 级规则的包；另将 editable.rules 改为 authority=C、check=unsupported-check，通用 validate 仍返回 ok=true。
- 修复：首次导入、sync、草稿 validate/apply 和 CLI 走同一个完整校验器；验证 resolved editable 的规则，而不只验证磁盘包。不允许通过别的配置入口避开规则资产约束。

### F08 / P1：政策资产成功解析，却没有进入有效场景与 Agent 上下文

- 位置：[domain/manifest.rs:272](../rust/src/domain/manifest.rs#L272)、[scenario/service.rs:918](../rust/src/scenario/service.rs#L918)、[real.rs:2697](../rust/src/real.rs#L2697)。
- policy clauses 存在 LoadedPackage/ComposedPackage.policy，但导入和同步只复制 composed.knowledge、rules、delivery，没有消费 policy。knowledge_read 也只访问 effective.knowledge。
- 已复现：光伏包加载出 15 条政策；任务知识不含 K-POL-PV-B03，按该 ID 读取失败。没有内嵌可执行 rule 的正负面清单等政策正文无法通过这条机制传给模型。
- 修复：将政策正文与元数据转换成 ContextPort 条目，或让 EffectiveScenario 显式保留 policy 并提供统一读取；可执行规则仍作为独立 CheckPort 资产保留。

### F09 / P2：依赖、版本与循环没有形成真正的解析约束

- 位置：[domain/mod.rs:120](../rust/src/domain/mod.rs#L120)。
- 依赖字符串在 @ 处分割后丢弃版本；缺失依赖直接跳过；requires.af 不检查；深度超过 4 直接返回成功，循环也没有报告。layers 只保存元数据，不校验声明层级。
- 已复现：声明 af>=9999 和 does-not-exist@^99 的包成功加载；CLI lint 仍 exit=0、0 warning。
- 影响：可在缺失公共底线或不兼容版本的情况下安装包；“版本钉住”只能冻结已经错误解析出来的结果。
- 修复：使用明确的依赖 DAG、版本范围校验、循环检测、缺依赖错误和锁定清单；每个 dependency 记录版本与内容 digest。最大深度是拒绝条件，不应静默截断。

### F10 / P2：先 compose 再 lint，包内重复 ID 被提前覆盖

- 位置：[domain/manifest.rs:452](../rust/src/domain/manifest.rs#L452)、[domain/manifest.rs:497](../rust/src/domain/manifest.rs#L497)。
- compose 把知识、规则、政策放进 BTreeMap，重复 ID 在 lint 前已经丢失。后面的 DUPLICATE_* 检查对正常组合路径无法发现这种错误。
- 已复现：同一个包声明两条同 ID、阈值不同的规则，组合只剩一条，lint 错误数为 0。
- 修复：单包先检查唯一性；跨包覆盖须显式声明 override，并保留被覆盖内容和来源。不能把包内笔误与合法继承都实现为最后写入者胜出。

### F11 / P2：lint 没有覆盖规则语法与指标契约

- 位置：[domain/manifest.rs:563](../rust/src/domain/manifest.rs#L563)、[domain/manifest.rs:725](../rust/src/domain/manifest.rs#L725)。
- 未验证规则 authority/status/severity 枚举、op 合法性、assert 子类型、表达式可解析性、变量完整性、claim 和 metric 是否存在。收集了 metrics 却未使用。
- 已复现：缺 authority、op=typo、metric=missing.metric 的 threshold，lint 无 error。
- 影响：安装成功但运行时只能 not_evaluable；拼写错误被表现为业务资料缺失。
- 修复：引入独立 MetricDef 契约；构建时解析表达式、检查引用、单位与约束；未知字段与无效枚举应明确拒绝。规则配置错误不应与业务缺数据共用状态。

### F12 / P2：A+pending 仍可阻断，与文档权限表不符

- 位置：[domain/checker.rs:93](../rust/src/domain/checker.rs#L93)。
- effective_severity 对 A 级不检查 status。设计 §4.3 规定 A+pending 只能 warning，但 A+pending+error 实际仍为 error。
- 已复现：构造未确认 A 级错误规则，触发后 blocks()=true。
- 修复：把 authority、确认状态、执行强度写成完整决策表并做表驱动验证。A/B 表示来源属性，不替代确认与发布审批。

### F13 / P2：表达式处理会 panic，且文档中的合法示例无法执行

- 位置：[domain/checker.rs:407](../rust/src/domain/checker.rs#L407)、设计 §8.2。
- split_comparison 按字节递增却用任意字节位置切 UTF-8 字符串；中文条件会在合法字符边界外切片。
- 已复现：含中文变量的条件 panic（测试中捕获）；“0 <= Dm < 1”返回非法字符“<”，不能按文档约束求值。
- 影响：无效包可能通过 lint，运行时请求 panic；文档示例安装后持续 not_evaluable。当前内置包已经把链式比较拆成两条，因此不是说现有 fixture 必然崩溃。
- 修复：按 token/字符边界解析；若变量只允许 ASCII，在安装阶段显式报错；支持链式比较，或修改契约并在 lint 阶段拒绝。非法输入不应 panic。

### F14 / P2：replay 的绿色结果不等于完整规则集验收，空断言 CLI 还会成功退出

- 位置：[domain/replay.rs:70](../rust/src/domain/replay.rs#L70)、[domain/replay.rs:84](../rust/src/domain/replay.rs#L84)、[main.rs:87](../rust/src/main.rs#L87)。
- replay 虽对所有规则求值，但只比较 expect 中列出的项目；新增一条未列入 expect 的阻断规则失败，不影响 fixture 的 ok。
- 已复现：未声明期望的额外 error/fail 被忽略；一个 expect={} 的 fixture 在 CLI 显示“0 passed, 0 failed ✘”，随后输出 domain replay OK，exit=0。main 只统计不匹配项，没有以 report.ok() 作为失败依据。
- 修复：CLI 只要任一 report 非 ok 就失败；区分“局部样例”与“发布完整覆盖”。发布模式要求规则覆盖清单、明确的忽略理由、预期阻断集合与缺数据集合。Replay 是自洽检查，仍不能证明来源权威与业务规则正确。

### F15 / P2：判定输入未持久化，无法按单笔 finding 重做完整回放

- 位置：[real.rs:2567](../rust/src/real.rs#L2567)、[real.rs:2588](../rust/src/real.rs#L2588)、[db.rs:664](../rust/src/db.rs#L664)。静态确认。
- findings 新增的是 citations、verdicts；没有保存传入 facts、逐字段证据关系、declared authority 与本次求值环境。审计事件只记状态、引用与 blockingRules。
- verdict 保存了部分 actual/expected，但不能还原公式所有原始输入及取值口径。任务 revision 确实可以恢复规则与包版本，缺的是此次判定输入。
- 修复：保存不可变 EvaluationRecord：task revision、engine/DSL version、rule digest、输入 fact IDs 与值/单位、证据版本/定位、适用性与完整输出。fixture replay 与业务任务 replay 是不同能力，文档应分别声明。

## 3. 架构本身仍需补齐的契约

### 3.1 区分事实、计算、政策和最终动作

当前“fail(error) → SUGGESTED → 不进报告”把不同问题混为一谈。计算写错应阻止该 claim 被确认；来源不足应标待核验；真实指标低于底线则应确认事实并记录 policy=violated，同时限制批准动作。

建议分别保存 evidenceStatus、calculationStatus、policyVerdicts、decisionStatus。例如“EBITDA 利润率 1.33%”可以是 verified/pass/violated；正式报告必须展示这个负面事实，授信批准动作则被阻止或转人工审批。把风险事实屏蔽出报告会产生反向激励。

### 3.2 四端口之间需要共同的数据契约

只有 Context/Check/Delivery/Replay 四个模块名还不够。必须定义它们共同理解的主体、指标、单位、币种、期间、合并口径、缺失含义与证据绑定。当前 FactSet 只有字符串到 f64 的映射；ratio 与 percent、元与亿元、公司与集团都可能数值自洽但业务错误。

建议以 MetricDef + Fact + Claim + EvaluationRecord 为共同模型，数据源 adapter 负责转换，Check 消费已归一化事实，Delivery 消费 claim 与 verdict，Replay 消费同一份记录。原文与模型抽取值之间的可信度要独立评估。

### 3.3 包必须描述适用边界与验证能力要求

目前“一行切包”切换的是知识/规则/报告资产，不能自动证明本次主体适用该行业，也不能自动提供新业务的数据适配、角色技能与必需工具。光伏与电池两个同属信贷的包证明了同族迁移，尚未证明投标、医疗等异构业务无需平台扩展。

建议包声明适用行业/业务阶段、主体范围、必需指标、工具/连接能力、角色要求及不适用条件。运行前做适用性检查；不支持的能力应构建失败，不能让模型在运行期猜测。对外承诺应限定为“在平台已有能力和契约覆盖范围内零核心改码”。

### 3.4 继承不能无条件削弱底线

“下层 override 上层”适合描述差量，但对银行准入与证据底线需要治理。应区分可调整参数、不可移除硬约束与机构特批覆盖；显示覆盖 diff、覆盖理由及审批记录。来源权威 A/B/C 也不等于规则优先级。

当前 common-credit 中还放了来源于光伏滤网的 EBITDA 阈值，说明通用层与行业政策的划分需要业务确认。不能仅因字段名通用就将政策自动推广给所有行业。

### 3.5 发布、时效与确认要形成流程

pending/confirmed 目前主要是包作者填写的字符串。产品化时需记录确认人、确认时间、机构与适用范围、来源版本、审批证据。知识过期、政策生效/失效时间、银行差异与旧任务紧急禁用也需要明确语义。

建议保留“任务创建时冻结”的主规则，同时另设即时撤销/紧急禁用通道；它是显式、可审计的运行政策，不应偷偷替换旧 revision。不要把连接撤销的已有语义自动等同于规则撤销。

## 4. 与设计预期的对照

| 能力 | 评审结果 |
|---|---|
| 构建面/使用面隔离、任务规则冻结 | 基础成立；已验证 sync 后旧任务规则与 revision 不变 |
| common → family → plugin 组合 | 可运行；依赖、版本、冲突与覆盖治理不完整 |
| 知识角色过滤与读取服务端实现 | 已有；Pi 注册缺失，预算仍按字符计算且首条大条目不受限 |
| Policy → Context + Check | Check 仅支持内嵌规则；政策正文的 Context 接线缺失 |
| threshold/formula/assert 三态 | 受限输入下有效；DSL 与类型检查、确认策略仍有缺陷 |
| finding 必由闸门 | 不成立，见 F01/F03/F04/F05 |
| report 必由闸门与必答章节 | 不成立，见 F02 |
| 任务数字/来源可回放 | 规则快照已有；输入与完整证据关系未冻结，见 F15 |
| fixture replay | 内置样例通过；没有完整覆盖保证，见 F14 |
| 核心不认识行业 | 新 domain 求值层基本符合；builder 仍有 credit/tender 分支，report 保留旧信贷兜底，simulation 尚未去信贷化 |

设计正文 §7.2 的 assets 是对象数组，当前实现是文件路径数组；正文 delivery.sections[].bind 是嵌套对象，实现是平铺 findings/roles；on_fail 没有对应 RuleDef 字段；required 加载后丢失。建议发布明确版本的实际 schema，并提供可执行示例，避免把不兼容变化都称为 af.domain/v1。

文档 §14.4 已声明 UI、simulation、真实渲染接线和 B 级政策确认等欠项，这些不重复算作新 bug。但 §14.1 “lint 拒绝导入”“闸门不可绕过”等完成状态应依上述复现结果修订。§14.4“尚未真实运行”与 §14.5 已记录首次运行也应统一时间状态。

## 5. 验证证据与范围

为避免污染现有大量未提交改动，反例测试在独立临时副本编写，原业务源码未修改；复用了当前代码与包资产。测试直接调用 Rust 业务处理函数并检查 DB/返回值，未模拟完整 HTTP 身份认证；所调用函数也就是现有工具路由的业务入口。没有重新运行收费模型或访问生产数据。

| 验证 | 结果 |
|---|---|
| Rust 当前已有测试 | 32/32 通过 |
| 审查补充测试 | 16/16：15 个错误行为反例断言，1 个旧任务冻结正向断言 |
| 合并运行 | 48 passed，0 failed；注意反例“通过”表示错误行为被成功复现，并非系统无 bug |
| pnpm typecheck | 通过（Pi extension + workbench） |
| cargo build --bin af-server | 通过，有 unused/dead_code 警告 |
| 光伏 CLI lint / replay | lint 0 error、10 warning；longi 12/12、tongwei 7/7 |
| 电池 CLI lint / replay | lint 0 error、8 warning；catl 7/7 |
| 空 expect CLI 反例 | 0/0 ✘，但 OK、exit=0 |
| 缺依赖与 af>=9999 CLI 反例 | lint OK、exit=0 |
| 实际 Pi cjs 工具注册检查 | knowledge_read 未注册；finding schema 缺结构化参数 |

本次临时副本路径记录于 /private/tmp/af-domain-review-path。完整测试输出：/private/tmp/af-domain-review-all-tests.log；CLI 输出：/private/tmp/af-domain-review-cli.log。它们用于本轮复查，不是长期发布资产。

没有验证银行政策原文及数值的真实权威性，没有重跑浏览器全量 E2E；这些限制不影响上述服务端绕过与 CLI 反例的结论。当前包的 B+pending 规则只提示符合原定策略，不应为展示阻断效果而直接批量改为 confirmed。

## 6. 建议修复顺序与验收

1. **先闭合链路**：统一 finding 写入口、同步 Pi 工具协议、服务端决定必查规则与报告契约。验收：同一个错误经 finding_commit、submit_result、report_render 均无法成为未经校验的正式结论；未知 citation/伪造证据被拒绝。
2. **再修正语义**：拆开事实验证、计算验证、政策命中和业务决策，引入带证据与单位的 facts/claims。验收：低于底线的真实指标保留在报告，批准动作被正确限制；facts 与文字冲突不能静默通过。
3. **补齐构建契约**：统一 lint、政策注入、依赖锁定、明确 override、有效版本与确认记录。验收：错误包在首次安装、同步、草稿 apply 三种路径都拒绝；升级差异可解释；旧任务保持冻结。
4. **补发布与回放**：持久化求值输入，修复空 replay，要求适用规则覆盖及跨行业负样本。验收：能从任务 revision + EvaluationRecord 重放原判定；未覆盖新增阻断规则不能显示发布通过。

完成前两步后，再扩充第二个真正异构业务包验证通用性，会比继续增加同族行业条目更能检验架构。
