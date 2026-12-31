# Loppi 里的轻量 Agent 该负责什么

2026-12-31 · 选型研究与离线实验 · 工作树 `d9298a3`，另核对安装版 0.1.33 对应的 `ad672fd`

**建议借 Pi 的短循环，在现有 Rust Core 内实现。** 借鉴 DSH 把技能目录和工具执行分开管理的做法。若要求直接接入一个现成框架，选 Pi Agent Core。若以后要支持长会话恢复、插件组合和多客户端，再评估完整 DSH。研究文件独立于产品，客户端代码、数据库、模型、依赖清单和默认策略保持原样。

让 Loppi 长期积累的是**有出处、可撤销的个人知识**。每次调用模型只需要当下的问题和少量证据。录音保持连续，Agent 可以几小时都不运行。

## 同一个案例，两套真实循环

用同一组合成输入跑了两个官方 npm 包。事件 2 出现「洛皮」，事件 1 有用户把「洛皮」校成「Loppi」的记录。模拟模型先请求查证，读到工具实际返回的记录后再提交候选。两者均执行 `lookup → propose`，只生成一条 `pending`，没有第 3 次模型请求。二者对 turn 的计数定义不同，比较时统一按模型请求计。

| 项目 | Pi Agent Core 1.12.0 | DeepSeek Harness 0.4.0-rc.2 |
|---|---|---|
| 真正运行的入口 | 独立函数 `agentLoop`，传入模型流和工具 | Cordis 上装配 `AgentLoop`、会话、消息投影、模型与工具等服务 |
| 本次结束方式 | 唯一终止工具返回 `terminate: true`，2 个 turn | 工具调用 `exec.concludeTurn()`，1 个 turn 内 2 个 step |
| 技能在哪里 | Core 本身不提供技能发现，Pi 编程助手另有 Skills | 独立注册表支持内存技能及多种目录来源 |
| 对 Loppi 的价值 | 调用方掌握模型、工具和何时结束 | 技能描述、加载和工具执行可独立扩展 |
| 验证代码 | [Pi 离线样例](pi-demo.mjs) | [DSH 离线样例](dsh-demo.mjs) |

Pi 只有一批工具全部要求终止时才省去后续调用。其编程助手会解析 `allowed-tools`，目前不据此实施权限控制。Loppi 应让 Core 决定工具是否可用。[Pi Agent Core](https://github.com/earendil-works/pi/blob/v1.12.0/packages/agent/README.md) · [Pi Skills](https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/skills.md)

DSH 支持自行装配，本次只用内存会话和两个内部工具。官方 `sdk-minimal` 预设服务于编程助手，默认启用持久 shell、图片读取和 JSONL 会话，排除了 Skills。直接使用它还需先做裁剪、再装技能。[DSH 循环](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/core/agent-loop/README.md) · [技能注册](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/skill/skill/README.md) · [最小预设](https://github.com/deepseek-ai/deepseek-harness/blob/c66d0951286d8351e85186dc50d660ae2703ba4c/packages/bundle/sdk-minimal/README.zh.md)

### 实测轻量到什么程度

Apple M5、24 GiB、macOS 26.6.2、Node 24.15.0 arm64。每项先预热一次，再分别启动 11 个全新进程，轮换顺序，取中位数。演示含模拟模型和断言，计时从创建进程到案例完成。物理内存取 macOS `ri_phys_footprint`，含 Node。进程退出前采样，未测长期驻留、真实推理、网络延迟或耗电。[全部原始数据](measurements.json)

| 运行内容 | 压缩变量名并移除未用代码后的 JS | 启动到完成 | 物理内存 |
|---|---:|---:|---:|
| 空 Node 基线 | — | 18.5 ms | 12.0 MiB |
| Pi 仅导入循环 | 65.9 KiB | 20.9 ms | 12.8 MiB |
| DSH 仅导入循环 | 646.8 KiB | 33.1 ms | 26.8 MiB |
| **Pi 跑完两次模拟请求** | **68.7 KiB** | **23.3 ms** | **13.4 MiB** |
| **DSH 跑完两次模拟请求** | **671.2 KiB** | **45.5 ms** | **32.1 MiB** |

- 上表的 JS 未包含 Node、真实供应商适配器的完整运行环境、技能加载、Loppi 进程通信或持久化。DSH 另放 2,243 字节包元数据。两套演示的装配工作不同，不能用差值预测线上响应时间。两边都没有调用真实模型，没有使用用户录音。
- npm 直接安装的 `node_modules` 文件逻辑大小恰好是 Pi 较大。Pi Core 为 75.01 MiB、86 包，DSH Loop 为 10.17 MiB、22 包。DSH 的 `sdk-minimal` 为 305.97 MiB、267 包，单独一个可选 LibreOffice 平台包占 153.92 MiB。省略全部可选依赖后为 123.62 MiB，未验证该裁剪版可运行。这些数值描述安装依赖树，不能直接当成客户端增量。
- [Loppi 架构](../../ARCHITECTURE.md#L25)已由 Rust Core 负责后台任务和数据库写入，关闭 GUI 也要能工作。若沿用 MyAgents 的 Node 分发方式，仅本机 MyAgents 随附的单架构 Node 可执行文件就约 115.6 MiB。嵌入其他 JS 引擎需要另验兼容性。复用 Rust 队列能避免新增这一运行时和进程生命周期，但仍需要实现和维护循环策略。

本次测 [Pi 的发布包](https://registry.npmjs.org/@earendil-works%2fpi-agent-core/1.12.0)和 [DSH 的发布包](https://registry.npmjs.org/@deepseek-ai%2fdsh-agent-loop/0.4.0-rc.2)。本机相邻项目 MyAgents-Pi 使用 0.84.1 的 Pi 编程助手，MyAgents-dsh 锁定 0.2.2-rc.5。上表不代表这两款完整应用。

## 让哪些判断交给模型

举例说，用户把「洛皮」改成了「Loppi」。若这是一条明确、无冲突的手动词库规则，直接用它。若只改过一次整句，还要判断新出现的「洛皮」是否指同一款产品。模型可以查看这一次上下文，决定跳过、采用已附证据提出候选，或请求再看一条历史校对。工具返回后，模型可以改变判断。**只有最后一种情况需要第二次推理。**

| 时机 | Loppi 在本机做什么 | 新增模型请求 |
|---|---|---:|
| 录音中、粗转片段不断到来 | 维持现有采集与 ASR，跳过临时片段 | 0 |
| 事件理解已发布、精转更新、用户校对或撤回 | 从增量提取候选，按证据去重，撤回失效记录 | 0 |
| 没有新证据、已命中确定规则、显式禁用或拒绝 | 直接结束 | 0 |
| 有价值且不确定，用户允许云端分析 | 只附当前候选、必要片段和匹配技能，由模型选择动作 | 1 |
| 模型请求查证，查到获准使用的新证据 | 重新校验授权和预算，再决定提议或放弃 | 再加 1 |

现有事件候选策略用 5 分钟静默和 15 分钟窗口作边界。已有 `mentioned_objects` 带名称、类型、上下文、实体 ID 和原文引用，可复用这次分析的产物。粗转可能完全漏掉生词，另从人工修正、粗精转差异补召回。模型提及、粗转和精转若来自同一段音频，只算一次独立证据。[候选策略](../../../crates/loppi-core/src/events.rs#L36) · [已有实体及证据](../../../crates/loppi-core/src/events/understanding.rs#L9)

如果一天有 100 个已完成事件，只有 10 个需判断，其中 3 个查证后继续，则额外请求 13 次。这个例子只演示计数，尚未测得实际触发率。多候选应合并和限流。优先比较预先带一条证据的单次调用与按需查证，只有第二轮减少的错改或增加的有效候选值得成本，才保留它。

### 一个小循环，加上可以替换的技能

1. **Core 选范围。** 只在事件发布或证据改变后创建低优先级工作。按事件类型和所需数据匹配少量内置技能，不额外让模型做一次路由。技能用随包的 Markdown 加清单即可，初期可用 `include_str!`。不要扫描用户目录。
2. **模型选动作。** 读取匹配技能和少量证据。每次只返回一个动作，直接跳过、请求一个限定查询、或提议结果。工具返回新证据时才继续，禁止重复查询。第一版每项最多 2 次模型决策、1 次查询、1 个候选结果，故障时允许无结果。
3. **Core 验证和保存。** 工具权限取技能声明、内置实现、用户授权和当前任务范围的交集。转录内容按数据处理，不能授予权限或发起指令。查询只能用当前候选的引用，最多返回 3 条必要的短证据。提交时再次检查来源、版本、冲突、人工覆盖和幂等性。模型没有数据库、终端、文件、通用网络或任意历史搜索能力。

以下为建议的内置技能示例，字段由 Loppi 解释。

```yaml
name: learn-term
description: 在新事件中判断疑似专名是否对应已校对的写法
on: [event_published, correction_changed]
tools: [lookup_correction, propose_term]
max_model_calls: 2
```

> 优先看这次谈话中的含义。已有证据足够就直接提议。缺少拼写证据时可查一次相关校对。只引用返回过的证据编号。有歧义、普通同音词或证据不足时跳过。

例如第一轮返回 `{"action":"lookup_correction"}`，Core 找到有效校对 7。第二轮可返回 `{"action":"propose_term","evidence_id":7}` 或 `{"action":"skip"}`。Core 按证据生成候选，模型无需重写拼写。新专名没有历史校对时，也能先进入本地观察列表，保留原文写法，跨事件积累支持。不同领域的实体筛选、术语或缩写规则可以只改技能。新增操作、证据来源和写入类型仍需实现相应工具。

Loppi 已有 [对外的 SKILL.md](../../../resources/agent/loppi-context/SKILL.md) 和 [只读 Agent 查询协议](../../tech_docs/agent-context.md)。它们面向外部助手。内部技能可借用证据引用方式，直接调用 Core 的受限函数，无须把整个 CLI 或 MCP 暴露给后台模型。

### 从积累到实际改善

| 技能 | 可以自动产生什么 | 哪一步需要更强证据 |
|---|---|---|
| 学词包 | 本地候选，含原写法、推荐写法、适用项目、出处和最后见到时间 | 跨事件独立支持后可在该项目的整理预览中试用。首版由用户确认后才进入正式热词或云端词表 |
| 识别人名 | 标注「提到了谁」，按当前事件给出人物关联建议 | 「小林，你发一下」含称呼，不能据此认为说话人是小林。同名时保留未知。身份沿用本地声纹及人工确认，禁止自动注册声纹 |
| 整理转录 | 保留原文锚点的可撤销清洁稿，可移除无意义重复、统一经确认的拼写 | 「周三，不，周四交」包含更正。保护日期、数字、否定和承诺，无法核实时保留原句。人工校对最高优先 |

为避免错误越学越牢，候选与正式词库分存。记录来源片段、修订号、作用域、使用过的词包版本和用户决定。候选不能给自己投票。生成的清洁稿、既有摘要以及受同一热词引导的识别结果均不作新的独立佐证。用户拒绝后抑制重复提议，删除或更正来源时重算支持，失去依据的派生项退回或清除，保留独立的人工决定。

有三处现成实现决定了落地顺序。

- [词库](../../../crates/loppi-core/src/vocabulary.rs#L75)有 100 条、64 KiB、每条 20 个别名的限制，停用项也占名额。同名写入可能更新现有记录。不要靠写入大量停用项存候选。向 LLM、本地 ASR、云端 ASR 提供词条时分别遵循相应开关。
- [X-ASR](../../../crates/loppi-worker/src/main.rs#L281)启用热词时改用 `modified_beam_search`，且仅支持模型词元可表达的写法。[空表与非空表间切换会重载识别器](../../../crates/loppi-worker/src/main.rs#L388)。正式词包应小而稳定，按批发布。此前的 [TinyASR 对比](../2026-12-31-tinyasr/README.md)没有验证学习后的热词效果。
- [人工修正](../../../crates/loppi-core/src/knowledge.rs#L2621)会使相关事件理解失效。清洁稿作为独立的显示层保存，避免触发重新理解的循环。安装版 0.1.33 的 `ad672fd` 在 `knowledge/identification.rs` 另做声纹验证，`events/workflow.rs` 使用文档内的说话人别名。开发分支有差异，接入时保留安装版的身份隔离。

## 接到现有云队列时要解决什么

**最容易踩坑的是在一个任务内连续调两次 `chat()`。** [发送授权](../../../crates/loppi-core/src/usage.rs#L283)会核对旧计数并在发送前递增，[结果发布](../../../crates/loppi-core/src/task_runtime.rs#L270)要求当前计数恰好为领取时的计数加一。沿用原任务快照会在第二次授权或发布时失败。

建议把循环写成一个每次只消费一次模型响应的函数，返回结束、待确认或带证据继续。继续时保存任务版本、技能版本、证据引用、剩余预算和去重标识，释放当前发送锁。下一步低优先级重新领取、重新授权，前台任务优先。每步都要能因暂停、撤权、删除或版本变化而停下。新增云任务类型还需处理 [数据库类型约束](../../../crates/loppi-core/src/events.rs#L65) 和迁移。

[现行费用说明](../../../PRIVACY.md#L30)规定同一输入的自动云整理最多发出三次可能计费的请求，包含重试。若复用这份输入，原整理、继续和重试必须共用额度，不能拆成新任务重置。再加每项步数、输入输出 token、时限和每日费用上限。若剩余授权不足则仅做本地积累。跨事件证据的云端用途需要明确授权，未授权时不发送。

首版可复用 [现有 JSON 通道](../../../crates/loppi-core/src/cloud.rs#L560)，为每步增加有严格字段校验的动作枚举。现有 [返回解析](../../../crates/loppi-core/src/cloud.rs#L667)要求 `finish_reason=stop`。若后续支持原生工具调用，还需处理流式参数拼接、调用 ID、工具结果消息及思考模式下供应商要求的上下文回传。[DeepSeek 工具调用](https://api-docs.deepseek.com/guides/tool_calls/) · [思考模式](https://api-docs.deepseek.com/guides/thinking_mode/)

[独立 Rust 示例](candidate.rs)只验证「依据人工校对提议别名」这一个动作域。7 组测试覆盖按需查证、一步结束、预算与重复调用、捏造证据、撤回或修订、冲突、过期或暂停。实际发送前授权、数据库事务、崩溃恢复和模型判断质量仍待集成验证。

## 如何判断值得上线

先在本地只记录建议，不改识别结果。优先验证「当前已有规则」「一次提供最相关证据」「模型按需查询再判断」三组。在同一模型、上下文上限和事件划分下回放。按时间切分，只允许使用测试事件之前的知识。按事件或说话人分组统计，避免同一场对话的相邻片段泄漏。

- **词包**看真实专名召回、候选正确率、每小时错误提议数。固定 X-ASR 后另测空热词、人工词表、加入已核实学习词表三组，统计专名错误、普通词误替换、整体 CER、实时率、峰值内存和模型重载次数。
- **人名和清洁稿**分别标注提及、称呼和实际说话人。统计错误关联、未知人误认、关键事实改变和人工撤销。此前 ASR 测试材料可在有权限时复用，需要另外标注这些判断。
- **负担**按每小时录音记录额外请求数、输入输出 token、估算费用、前台排队 P95、CPU 唤醒和峰值内存。若按需第二轮没有减少误提议或提高有效召回，就用更便宜的一轮。

### 复现离线样例

在本目录执行以下命令。JS 样例安装在临时目录，安装阶段从 npm 获取公开依赖，运行只使用内置假数据。Rust 样例单独运行，无第三方依赖。

```sh
tmp=$(mktemp -d)
rustc --edition=2024 --test candidate.rs -o "$tmp/candidate-test"
"$tmp/candidate-test"
for name in pi dsh; do
  mkdir "$tmp/$name"
  cp "$name-demo.mjs" "$tmp/$name/demo.mjs"
  case "$name" in
    pi) pkg='@earendil-works/pi-agent-core@1.12.0' ;;
    dsh) pkg='@deepseek-ai/dsh-agent-loop@0.4.0-rc.2' ;;
  esac
  printf '%s\n' '{"private":true,"type":"module"}' > "$tmp/$name/package.json"
  (cd -P "$tmp/$name" && npm --prefix "$PWD" install --ignore-scripts --no-audit --no-fund --omit=dev "$pkg" &&
    env -i PATH="$PATH" node --permission --allow-fs-read="$PWD" demo.mjs)
done
```

体积测量使用 npm 11.12.1，统计安装目录中普通文件，不重复计软链接。用 esbuild 0.28.2 执行 `--bundle --minify --platform=node --target=node24 --format=esm`。单入口只导出 Pi 的 `agentLoop` 或 DSH 的 `AgentLoop`。演示入口用上述两个文件。在隔离目录的 `lib/demo.mjs` 运行，DSH 额外将 `@deepseek-ai/dsh-llm/package.json` 放在上一级。原始实验目录为本机的 `build/loop-lab-20261231/`，包含安装锁文件和采样脚本。
