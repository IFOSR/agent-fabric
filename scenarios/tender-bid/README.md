# tender-bid 示例场景

这是一个**可复制的垂类示例**，不是默认启用场景。当前默认场景是
`scenarios/bank-credit-research`。

演示目标：把招标文件拆成技术、商务、合规 three parts，由主 Agent 组织三个专业子 Agent
生成投标文件初稿；不自动投标、不代替商务决策。

## 复制为你的场景

```bash
pnpm scenario:new -- --id=my-tender --name="我的投标场景"
# 或直接复制本目录后修改 scenario.yaml/prompts/knowledge/templates
```

然后：

1. 修改 `scenario.yaml` 的 id/version/roles/tools/checkpoints；
2. 修改 `prompts/` 中的角色说明；
3. 替换 `knowledge/`、`templates/`、`samples/`；
4. 在 `deploy/af.config.yaml` 的 `policies.roleTools` 登记新角色；
5. 运行校验：

```bash
pnpm scenario:validate -- --scenario=scenarios/my-tender
```

6. 把 `deploy/af.config.yaml` 的 `scenario.dir` 改为新目录，重启 AF。

完整步骤见 [场景接入指南](../../docs/scenario-onboarding.md)。

> 样例材料均为演示数据，不代表真实招标项目或企业。
