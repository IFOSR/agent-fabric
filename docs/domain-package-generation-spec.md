# 用户材料 → AF 领域包构建规范 v1.1

目标：把可审核的行业知识、政策、规则和交付标准编译成可加载的领域包，通过通用 AF 完成权限控制、证据定位、规则计算、协作验收及审计。光伏信贷是一个实例；通用框架不应硬编码该行业的指标或章节。

## 一、构建契约

`AF + 领域包 + 角色装配清单 = 垂类 Agent`。

领域 package 提供“知道什么、遵守什么、怎样检查、怎样交付”；scenario 提供“谁负责、何时委派、能用什么工具”；角色 tools 是授权来源；宿主 policies.disabledTools 提供全局禁用约束，roleTools 作为兼容默认配置。这三个文件组由同一份材料生成。仅上传 Markdown 或 package.yaml 不会自动授予工具、配置模型或建立角色。

生成器：`scripts/build-domain-package.py`，Python 3 标准库即可运行。输入示例见 `examples/domain-intake/`。输出为 JSON 格式的 YAML（AF 的 YAML 解析器直接支持），不需要修改 Rust/React 核心代码。

## 二、材料收集与缺口引导

| 必交信息 | 引导用户补充的问题 | 产出位置 |
| --- | --- | --- |
| 任务边界 | 对谁、在哪个地区、哪个时间、做什么？哪些行为禁止？ | goal / 角色指令 / 范围确认卡 |
| 原始规范 | 原文、标题、发布机构、日期、版本、条款/页码在哪里？能否提供原件？ | knowledge.text / sourceRef / asOf |
| 知识分类 | 是方法、指标口径、政策、证据要求还是材料快照？哪些角色可见？ | kind / roles |
| 确认责任 | 来源等级 A/B/C？机构是否认可？由谁审核？ | authority / status / reviewedBy |
| 指标与算法 | metric ID、单位、时间/主体口径、输入字段、公式、容差、阈值、例外是什么？ | metrics / rules |
| 交付要求 | 必需章节、结论前缀、证据要求、材料不足写在哪里？ | sections / delivery |
| 业务履约 | 谁负责、依据哪条知识、需要哪些指标、什么条件限制决策？ | obligations / delivery.obligationsFile |
| 来源政策 | 哪些域名为一手来源？哪些只是线索？上传件默认什么等级？ | authority.yaml |
| 代表案例 | 正常、违规、临界、缺材料的预期分别是什么？ | fixtures |

缺少原文或出处时，生成器列出字段缺口并退出，不生成半成品。不能确定的政策默认 `B + pending`，运行时只作提示；禁止凭模型判断升为已确认的强制门禁。`confirmed` 必须有 `reviewedBy`，该字段保存在 intake 中；人员真实性和原文效力仍须组织审核，生成器不能代签。演示条件不能转成正式法规。

## 三、输入结构及编译映射

必填顶层：`id`（小写连字符）、`version`（x.y.z，无前导零）、`title`、`goal`、`knowledge[]`、`metrics[]`、`rules[]`、`sections[]`、`obligations[]`、`fixtures[]`、`delivery.reportContract`。完整可运行样例见两份 intake JSON。

- knowledge：`id/title/text/sourceRef` 必填；可指定 `kind/roles/asOf/authority/status/reviewedBy`。每项编译为可独立读取的 `<!--@ YAML -->` 条目；默认所有角色可见。sourceRef 应包含原文件名、条款/页码、版本日期；原始业务材料不直接升级为通用规则。
- metrics：`id/unit/kind/description`，并声明 `claimContract: {entity:true, period:true, scope:true, unit:true, evidence:true}`。这些字段是 intake 的强制取证承诺，生成器将其编入冻结知识中的构建契约，不向 AF 指标解析器塞入不识别的字段。数字在 claims 中带 `evidenceId`、主体、期间、范围。`ratio` 使用小数（0.1=10%），金额先统一币种/倍率；不得跨口径复算。
- rules：使用 AF 现有 `threshold/formula/assert` 协议，含 `id/check/sourceRef/businessMeaning/affects/severity/required`。`sourceRef` 指向知识 ID；threshold 含 metric/op/value/unit，阈值必须为有限数值且单位与指标一致。formula 含 expr/inputs/constraints/tolerance/claim/unit，`params.inputUnits` 必须逐变量完整声明，且与对应指标单位一致；输出 claim 也必须是已声明指标，输出单位须一致。缺项在生成前拒绝，不能留到执行时才发现无法计算。非数值政策可以保留知识原文，由 Agent 逐条解释并提交证据；未实现自动检查时不得伪装为机器已核验。
- obligations：每项须有id、title、section、owner、sourceRef、knowledgeRefs和instruction；指标需声明，责任角色须可装配，政策及决策关键事项需显式标记。生成器缺清单时拒绝输出。
- sections：`key/title/required/findings`；至少一项 `required:true`，缺口章节必须同时 `gapSection:true, required:true`。生成器默认以 `key-` 匹配结论，并绑定 domain-reviewer。主 Agent 验收后按冻结模板生成交付物。
- delivery：`reportContract` 必须声明 `entity/period/scope/unit/evidence/gap:true`，以及 `referenceSyntax:"metric@period#scope!findingId"`；`requiredTables` 按 `章节 key → 小节标题 → 必备表头数组` 声明，统一放在 `delivery.requiredTables`，不在 intake 的 sections 中重复定义。生成器将小节和表头映射为 AF 已执行的 `sections[].requiredHeadings/requiredTables/requireTable`，同时写入模板，发布时由服务端检查。信用报告需沿用 PDF 样板的完整分析板块，要求表、图、变化原因、信用影响和参考文献；样板中的数字不构成事实。其他行业按其交付对象配置，不能强套信用章节；示例表头采用“判断影响”，运行时 assessments 兼容字段名仍为 `creditImpact`，其内容应解释本行业判断的影响。
- authority：`primaryHosts/nonEvidenceHosts/primaryDocTypes/materialDefault`。缺省保守使用 gov.cn、搜索引擎排除清单、上传材料 C；加载前应按实际行业审核调整。A 表示出处权威，不保证事实正确或证明满足政策。
- fixtures：AF 原生 `case/facts/expect`。期望包含规则 verdict、公式 computed/tolerances；缺数必须 `not_evaluable`，不能默认 pass。门禁规则必须全覆盖；`assert` 涉及真实 evidence，应额外通过任务证据链测试，不能仅用数值 fixture 证明。

生成目录：

```text
packages/<id>/package.yaml       # 资源、指标、版本及依赖
  knowledge/handbook.md          # 原文及 K-AF-BUILD-<ID> 构建契约，随 revision 冻结
  rules/checks.yaml              # 可执行检查
  authority.yaml                # A/B/C 来源政策
  delivery/report.md            # 章节与缺口槽位
  fixtures/case-*.json           # 重放测试
  intake.json                   # 构建输入与审核声明
  build-manifest.json           # 规范版本、输入及来源/规则摘要、文件 SHA-256
scenarios/<id>/scenario.yaml     # 主 Agent + 领域审查 Agent
  prompts/{main,reviewer}.md     # 职责、证据及验收边界
  templates/report.md
deploy/<id>.yaml                # 宿主授权与待配置模型示例
```

## 四、可重复构建与加载

```sh
python3 scripts/build-domain-package.py examples/domain-intake/food-cold-chain.json --output /tmp/my-af --check
python3 scripts/build-domain-package.py examples/domain-intake/food-cold-chain.json --output /tmp/my-af
# 升级时比较上一版输入；内容变更而未升版、降版均拒绝生成
python3 scripts/build-domain-package.py examples/domain-intake/food-cold-chain.json --previous packages/food-cold-chain/intake.json --output /tmp/my-af-next --check
# 复核后将 packages/<id>、scenarios/<id> 放入 AF 仓库；已存在目录禁止覆盖
python3 scripts/build-domain-package.py examples/domain-intake/food-cold-chain.json --output . --verify
./rust/target/debug/af-server --domain-lint=food-cold-chain
./rust/target/debug/af-server --domain-replay=food-cold-chain
```

加载时使用生成的 deploy 配置，将 `scenario.dir` 改为部署后的绝对位置；packages 必须位于 AF 仓库 packages 目录。配置真实可用模型（示例中的 configure-me 不可执行），按环境设置登录策略和密钥，再启动独立 dataDir 的 AF。也可通过场景工作台导入/构建：预览变更、解决 error、确认摘要后应用 revision。已有工作区不会仅因更换 scenario.dir 自动覆盖活动版本，应在新工作区加载或显式应用新 revision。

最小运行验收：确认范围 → 主 Agent 委派 → 读取冻结知识 → 读取业务材料 → 提交带 evidence/citations/claims 的结论 → 服务端规则判定 → 子结果验收 → 渲染报告 → 用户复核。查看执行图内知识绑定、工具读取和判定记录；来源页逐版本显示 package 映射；审计导出包含冻结有效配置、消息、工具调用、判定、人工决策与摘要校验值。

材料进入新版本时递增 package version，重新 lint/replay 与人工抽查，应用新 revision；旧任务继续读取冻结配置、来源快照和原执行记录，不回写历史。演示包版本不代表生产认可。

## 五、跨行业验证样例

- `food-cold-chain`：食品运输记录验收；合成委托条件最高温度 8°C，正常（含临界值）、超温、缺温度记录三个 fixture。
- `construction-acceptance`：工程质量抽检；合成委托条件关键缺陷为零，正常（临界）、有缺陷、缺抽检数三个 fixture。

二者的原始生成输入版本为 `0.2.0`，使用同一个通用主 Agent/领域审查装配方法，无行业核心代码分支；知识、阈值、metric、来源政策和模板由 package 提供。生成后又通过代码定制了角色指令、工具授权，冷链另增加了模块构建契约。原始输入政策均为 `B/pending`；冷链在 2026-11-17 的合成验收改动中将运行资产设为 `confirmed`，工程示例仍为 `pending`。冷链历史提交未登记审核人，本次只保留事实及追溯记录，不补签审核，也不表示真实监管认可。

除了 6 个数值重放案例，Rust 集成测试还实际装配两个场景，读取冻结知识、上传证据、调用 finding_commit、校验正常/异常/缺数三种判定及拒绝越权调用的审计记录；按场景分别检查模块构建与旧报告交付契约。生成器测试核对原始 intake、内嵌构建契约、代码定制记录及最终资产摘要。这些测试证明装配及执行契约可用。真实业务上线仍需领域专家用实际材料做抽查、确认政策并配置真实模型。

### 生成后代码定制的追溯

`intake.json` 是原始生成输入快照，不能为了与手工修改后的运行资产一致而覆盖它。`build-manifest.json` 的顶层 provenance 和知识中的内嵌构建契约也描述原始输入；运行时的有效规则、状态、提示词和模块以实际资产及任务冻结版本为准。

生成后由实施人员修改资产时，在清单的 `customizations` 中逐文件登记 `generatedDigest`（生成基线 SHA-256；新增文件为 null）、`sourceRef`（代码提交或评审依据）和 `reason`，同时将最终字节摘要登记到 `files`。新增的 `build.yaml` 等文件也必须入清单。这份记录由代码评审维护，生成器不会自动把未登记差异认定为合法变更。

`--check` 只校验输入；`--verify` 只读核对已有输出：重新渲染生成基线，检查原始输入、内嵌契约、最终文件摘要、文件清单完整性和定制记录。修改文件后仅刷新最终摘要仍会失败，必须说明相对生成基线的改动。缺文件、多文件、来源矛盾均显示具体路径。部署配置含环境路径与凭据设置，不在这份领域资产清单内。检查通过只证明记录一致，不代替业务审核、来源确认、AF lint/replay 或版本发布流程。

本次修复补记已有代码定制，并恢复被改写的原始生成输入及其 provenance；运行规则、知识条目状态、阈值、角色权限、提示词、模块和报告模板保持原样。历史记录以所引用 Git 提交为依据。后续业务变更仍须正常升版，不能把这种历史记录修复用于复用旧版本。

## 六、财务计算与规则原件迁移补充

计算公式必须声明 `params.inputUnits`（逐变量单位），通过 `af.calculate` 执行，输入引用任务证据或已确认派生 finding。每个输出保留公式、冻结 package、全部输入及证据链，报告输出前再复算。主体、期间、范围和单位不一致时不得计算。分段规则可使用 `params.cases: [{when: [条件...], expr: 表达式}]`；仅命中一段才可计算，未定义端点、缺项或重叠返回不可判定。不能使用隐含默认档或默认零扣分。政策派生分数须标记 pending 和局部试算，不能自动变成全量评分。

契约要求 Agent 留档的内容必须有可执行的登记入口。通用信用包1.3.3的情景假设通过 `af.calculate` 输入的 `assumption:{rationale,limitations}` 独立入档，仅限冻结公式的 `sensitivity.assumptions.*` 变量；服务器记录C级来源、Agent提出者、未经用户确认状态和审计事件。原值仍须独立取证，假设材料不能复用为历史财务事实。新领域如需要其他假设变量，应明确命名空间和同等边界，不通过放宽原文校验绕过登记。

原始Excel必须保存文件hash、仓库commit、工作表及单元格范围。JSON投影、源码实现与Excel不一致时保留三者并登记差异；示例评分与历史企业数字不进入运行事实。参考实现的默认参数、缺项给满分和未经证实的等权/重归一化不能直接迁移。已确认数学方法与待授权政策必须分开；行业Dm/Di等参数须保留原义，不得用企业指标替代。

## 业务履约与报告验收契约

领域包不能止于知识、公式和模板。`assets.delivery.obligationsFile` 指向 YAML/JSON 履约清单；行业包可以只追加清单，继承通用包模板和章节，不覆盖通用必查事项。每项必须有稳定 ID、标题、章节 key、责任角色、原件出处、knowledgeRefs 和 instruction；指标项声明 metrics、minPeriods，分业务项使用 requireAllScopes，政策项标 policyRequired，影响审批的条件标 decisionCritical。metrics 列表是同义替代口径，不是多项加总；不同单位、不同主体、不同合并范围不能拼成跨年覆盖。

政策原文、阈值与公司事实分离。sourceRef 应指向固定仓库 commit 和原件页、表、行或段落，sources 保存原件及摘要。原文迁入后也不自动获得银行授权。缺数据、未定义边界、版本冲突、不适用申请和真实违反必须区分；数学核算通过不能升级政策效力。

主 Agent 用 `af_context_read(section="obligations")` 分页获取清单，按 owner 分派；交付 `sections[].assessments` 逐项记录 `obligationId/status/analysis/creditImpact/nextAction`。gap 和 not_applicable 另需 reason；定性 supported 要有本任务已确认 findingIds 和指定知识引用；政策定性判断还要 conclusion=meets/violates。证据支持某判断，不等于已完成实质合规复核。

对于不能合并验收的原件指标或事件，每一行建立独立义务，不能只挂一份长清单。`assessmentFields` 声明 `review` 内必填字段及允许值；空数组代表必须明确填写的文本。`supportedReview` 进一步限定 `status=supported` 时允许的值，不能把“未核实”升级为有证据支持。光伏包1.3.1将25项财务指标与13项事件分别绑定到原Excel行号：数值状态和评分状态分开，事件另需观察窗口、触发状态及引用；所有字段随报告冻结并可在审计页查看。条件已满足时必须计算，负数不构成拒绝事实登记的理由；公式本身的方法条件仍严格执行。

报告发布时服务端核对：遗漏事项、引用合法性、同主体同口径期间、已有结果是否写入正文、已有有效输入是否漏算；不接受用缺口声明隐藏已有数值。`assessOnly=true` 可预检而不发布；真实缺口可形成研究稿，但决策边界明确为 research_only，不生成审批结论。`requiredTables` 在具体小节声明必备表头，使比较基准、变化原因、信用影响和触发动作可检查。表格和字段完整性不替代专业判断质量。

每份报告保存独立 assurance 快照、配置摘要、需求版本、包版本、规范定位、结论与递归计算输入、证据摘录和来源摘要，并在审计事件记录 assuranceDigest。后续证据或规则变更生成新版本；旧报告不以当前任务状态重算审计。浏览器和审计导出按报告版本读取快照。

当前缺口与执行过程中的历史待核记录必须分开。存在履约清单时，报告正文使用发布时逐项 assessments 及缺口章节；不能把早期子 Agent 的 unresolved 原样追加为当前缺口，因为后续取证或计算可能已经解决。历史记录随报告元数据 `historicalUnresolved` 冻结，并在审计包的报告元数据和原始子结果中保留；保留记录不等于未解决，移出正文也不等于自动闭环。清单之外的实际未解决事项仍须写入缺口章节，主 Agent 应逐项核对，不因未列入领域清单而忽略。

验收必须包含正反例：已知数据不能登记为缺口；不同主体或期间不能混算；零分母允许明确不可计算；待授权政策不能升级；跨任务引用拒绝；报告旧版本在补证后保持原摘要；真实模型执行另行验证，不能把受控预览或脚本生成稿当成模型自主交付。


## 精确查证、草稿修订与财务方法补充

通用信用包1.3.2、光伏包1.3.1增加应收账款净额/流动资产的确定性方法及事件十三绑定。已取得两项原值时须报告该方法值；余额/净额的政策定义未确认仍需单列，不得写成比例无法计算。周转率使用次/年，现金流动负债比率和资产现金回收率以百分数呈现；利润利息保障仍是倍数。

`af.context_read(claimSelector="metric@period#scope")` 单独调用返回匹配候选和所属findingId，按offset/limit分页；不会自动消除同主体/同口径冲突。核对原文后用 `stage=true`、`sections[].replaceFindingIds=true` 和显式findingIds数组修订草稿引用；默认仍为追加。不存在、其他任务或未确认结论不能被绑定。精确展开计算仍须findingId与inputPath。该能力修订的是未发布草稿，不删除历史取证或替换已发布报告。

## 版本冻结与精确报告引用

构建、执行和报告各自拥有不可混用的身份：构建用 package id/version、目录 digest 和输入摘要；任务用冻结 revisionId/configDigest；报告用 artifactVersionId、正文 digest 和 assuranceDigest。升级来源、知识、规则、模板、履约事项或审核声明时必须升 package 版本，在新目录生成、lint/replay 后应用新 revision。旧任务继续使用创建时冻结配置，旧报告继续读取当时保存的 assurance，不使用活动领域包或补证后的 finding 重建历史。显式迁移应创建新的需求/交付版本并记录迁移，不能原地改写已发布记录。

`build-manifest.json` 记录规范版本、package 版本、完整 intake 的规范 JSON SHA-256、每项知识/规则的原件定位、内容摘要、审核声明及生成文件摘要。使用 `--previous <上一版 intake.json>` 时校验同一 package 的版本递增，记录 previousIntakeDigest；不使用该参数时只能证明本次输入身份，不能证明与组织上一发布版的连续性。生成器额外登记 `K-AF-BUILD-<PACKAGE-ID大写>` 元知识，记录构建、指标和报告契约，AF 加载后这些内容进入冻结知识。构建摘要证明内容身份，不代替来源真实性或机构审批。

主 Agent 编写正文用 `{{claim:metric@period#scope!findingId}}`，图表 `metrics[]` 用 `metric@period#scope!findingId`。先查询候选、核实原文中的主体/期间/范围/单位，再显式选择本任务已确认且已列入本章 `findingIds` 的 finding。完整语法是本生成规范的输出要求；AF 兼容旧报告的简写，但不会为有冲突的简写自动选最新值。主体全称与简称不自动合并；同一 finding 内仍有冲突也必须拒绝，不能靠 `!findingId` 掩盖问题。

服务端在发布时将每个引用解析为 `selector/findingId/metric/entity/period/scope/value/unit/evidenceIds`，保存到章节 `referenceBindings`，汇总到 `assurance.reportReferences` 并计算 assuranceDigest。该快照由服务端生成，Agent 不自填。证据引用包含递归计算链的输入证据，审计结合冻结知识、规则、来源版本、工具读取和履约评估追查“为何选这个值、按哪条规则、由谁判断、哪些事项仍限制决策”。历史报告缺少新字段时明确提示能力边界，不用当前状态伪造历史快照。

## 构建及上线验收矩阵

| 场景 | 必须观察到的结果 | 验证层次 |
| --- | --- | --- |
| 缺出处、审核人、指标单位/取证维度或交付契约 | 列出缺字段，未写入文件；confirmed 不可自行推断 | 生成器 |
| 同一指标不同主体、期间或范围 | 简写冲突拒绝；显式选择核实过的 finding 后保留独立身份 | AF 引用及报告集成测试 |
| 其他任务、未确认或未绑定到本章的 finding | 拒绝引用，已有草稿和报告不变 | AF 引用及报告集成测试 |
| 同一 finding 内冲突 | 即使显式选择该 finding 仍拒绝 | AF 引用测试 |
| 更新知识/规则但复用旧版本或降版 | `--previous` 检查拒绝；新版本保留上一输入摘要 | 生成器 |
| 发布后补证、更新规则或产生新报告 | 旧正文及 assurance 摘要不变，审计导出验证摘要 | AF 快照、审计集成测试与浏览器 |
| 正常、异常、临界、缺输入 | 确定性 verdict 可重放；缺输入不默认为合格 | lint/replay 与工具集成测试 |
| 报告可读性及交付 | 必需小节/表头、可验证图表与参考文献；PDF/MD 一致、刷新后版本不变 | 报告门禁与真实账号浏览器验收 |

数值 fixtures 只证明规则运算，不证明跨任务隔离、报告快照或真实模型自主履约；这些能力必须另行完成表中对应层次的测试。跨行业示例用于验证 AF 装配协议，不作为真实监管规范。所有验收记录应注明环境、领域包版本、冻结 revision、报告版本、测试结果和未闭环项；不得将研究稿或受控脚本生成稿标为正式审批结果或无人干预模型交付。
