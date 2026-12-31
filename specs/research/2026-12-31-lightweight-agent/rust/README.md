# Rust 里有多接近 Pi 的 Agent Loop？

2026-12-31 · Loppi 选型补充 · [前一轮 Pi 和 DSH 实验](../README.md)

**建议先用 `grain-agent-core` 验证词包学习。** 它把 Pi 的核心循环移植成了可单独引用的 Rust 库。用真实库跑通了查证、交还控制权、恢复、提议和停止。它还处在 beta 阶段，正式接入前应把它放在一个很薄的内部接口后面，确保可以替换。当前没有修改 Loppi 的产品代码和 Cargo 依赖。

## 官方与社区

Pi 官方公开的 [v1.12.0 循环](https://github.com/earendil-works/pi/blob/v1.12.0/packages/agent/src/agent-loop.ts) 是 TypeScript。截至调研时，未找到官方维护的等价 Rust crate。作者 Mario Zechner 的 [Rust 重写议题](https://github.com/earendil-works/pi/issues/4609#issuecomment-4469796411)在首条评论里明确说是玩笑。官方另有用 Rust 写的 [djs](https://github.com/earendil-works/djs)，负责执行 codemode 脚本。

有两个问题值得分开讨论。

- **为什么 Pi 仍用 TypeScript？** 作者 [写过浏览器兼容、类型生成与多供应商 SDK 的考虑](https://mariozechner.at/posts/2025-11-30-pi-coding-agent/)。没有找到他否定 Rust 或解释为何不维护第二套核心的明确说法。我的判断是，保持扩展兼容和两套实现行为一致会增加维护成本。社区版 [lassejlv/pi-rs](https://github.com/lassejlv/pi-rs) 为了直接加载原有扩展，内嵌 QuickJS，另做 TypeScript 转换和 Node API 兼容。Loppi 的文本技能与内置工具没有这个要求。
- **为什么看起来缺少极简 Rust 库？** 有些项目以完整终端助手发布，有些把循环放在工作区的子包中，名字也未必包含 Pi。维护者描述了写短循环之后的实际工作。[yoagent 设计文档](https://yologdev.github.io/yoagent/design-philosophy.html)列出断流、工具超时、取消和上下文管理。[Rig 团队](https://github.com/0xPlaygrounds/rig/discussions/1924)发现流式与非流式两条路径出现行为偏差，后来合并成可单步驱动的状态机。这些是维护实例，不足以推断整个 Rust 生态的数量或动机。

## 哪些项目值得看

| 选择 | 适合它的场景 | 对 Loppi 的约束 |
|---|---|---|
| [Grain Agent Core](https://github.com/grainbook/grain-agent/tree/37e39aa198cdac7483c3527c0498ea6cf6987324/grain-agent-core) 0.0.1-beta3，MIT | 只要 Pi 风格的循环、工具、消息和钩子 | 7 项直接依赖。模型可注入。默认并行，参数验证默认放行。须自己限制单动作、校验参数、加载技能 |
| [Clark Agent](https://github.com/clark-labs-inc/clark-agent) 0.4.0，Apache-2.0 | 已有模型接入，需要流式事件和工具钩子 | 10 项直接依赖。空流及部分错误会退避重试，必须在真正发送前检查余额与取消 |
| [Rig AgentRun](https://github.com/0xPlaygrounds/rig/blob/v0.47.2/tests/fixtures/agent_run_stepper/src/main.rs#L152-L198) 0.47.2 | 宿主每一步都要决定发请求、执行工具或挂起 | 状态可序列化，关闭默认功能仍含 rig-core、rig-memory。未完成的请求重发不消耗 max_turns，需独立计费控制 |
| [yoagent](https://github.com/yologdev/yoagent) 0.28.4 | 想复用较多供应商适配或通用工具 | 功能和依赖面更广，和 Core 已有 HTTP 调用职责重叠 |
| [nowa/ri](https://github.com/nowa/ri) | 可参考 Pi 的行为兼容测试和多供应商移植 | [直接依赖 rusqlite 0.32](https://github.com/nowa/ri/blob/main/crates/ri-agent-core/Cargo.toml)，Loppi 用 0.41.1。单独建立只含两套版本约束的 Cargo 工程，复现了 libsqlite3-sys 的 [links 冲突](https://doc.rust-lang.org/cargo/reference/resolver.html#links) |

[Grain 的发布记录](https://crates.io/crates/grain-agent-core/versions) 显示本次测试版本于 2026-05-26 发布。查阅 [GitHub 仓库信息](https://api.github.com/repos/grainbook/grain-agent) 时，最近推送为 2026-06-01，4 颗星。能用已有实现验证设计，尚无充分依据承诺长期维护或与当前官方版完全兼容。

## 实际运行了什么

[Grain 样例](grain.rs)和 [Clark 样例](clark.rs)都运行真实 Rust 循环。模拟模型看到「洛皮」后调用本地工具，收到另一事件校对成「Loppi」的记录，再引用编号 7 提议一个待确认的候选。对话与证据全部合成，无模型服务、录音或真实数据库。

| 测试 | 实际观察 |
|---|---|
| Grain 正常运行 | 2 次模型调用，lookup → propose，工具要求结束，无第 3 次 |
| Grain 跨轮恢复 | 第一次查证结束时返回，内存中将消息转成 JSON 字节，再反序列化并重建上下文。继续后只增加 1 次模型调用，结果同上 |
| Grain 宿主模拟撤权 | 第 1 轮后宿主放弃续跑，共 1 次请求，没有候选。尚未连接真实授权系统 |
| Clark 正常运行 | 2 次模型调用，结果同上 |
| Clark 空响应 | 模拟模型始终返回空流，库发起第 3 次尝试时由样例主动取消。这是实验的停止点，库中没有设这个次数上限 |

对应源码包括 Grain 的 [轮末停止](https://github.com/grainbook/grain-agent/blob/37e39aa198cdac7483c3527c0498ea6cf6987324/grain-agent-core/src/agent_loop.rs#L476-L495)、[继续执行](https://github.com/grainbook/grain-agent/blob/37e39aa198cdac7483c3527c0498ea6cf6987324/grain-agent-core/src/agent_loop.rs#L256-L272)、[默认校验](https://github.com/grainbook/grain-agent/blob/37e39aa198cdac7483c3527c0498ea6cf6987324/grain-agent-core/src/types.rs#L374-L379)，以及 Clark 的[重试逻辑](https://github.com/clark-labs-inc/clark-agent/blob/63b7f83e232cf3556dd9a48f17c845a467f6ab8b/src/run.rs#L583-L655)和 Rig 的[轮数定义](https://github.com/0xPlaygrounds/rig/blob/v0.47.2/crates/rig-agent/src/run/mod.rs#L805-L821)。

## 普通工具如何结束任务

**直接使用 Grain 的 `AgentTool`。** 示例中的 [propose 工具](grain.rs#L101) 在接受校对证据后返回 `terminate = Some(true)`。模型只给业务参数，无需提供停止标志。改成提议人名或提交整理稿，只需替换注册的工具和提示词。循环无需判断工具名，也无需定义单独的 Submit 类型。

模型没有请求工具时，若无后续排队消息，循环自然结束。请求了工具时，[Pi](https://github.com/earendil-works/pi/blob/v1.12.0/packages/agent/README.md) 和 [Grain](https://github.com/grainbook/grain-agent/blob/37e39aa198cdac7483c3527c0498ea6cf6987324/grain-agent-core/src/agent_loop.rs#L1140-L1150) 会在整批工具都要求终止时省去后续模型调用。未提交、取消、断流都可能结束循环。要求交付的任务只有获得有效业务回执才算完成。没有候选时可以成功提交空列表。

使用原版 Grain 0.0.1-beta3 跑了 [10 组离线测试](end_tests.rs)，全部通过。未改动框架源码，未连接产品数据库或真实模型。

| 情况 | 实测结果 |
|---|---|
| 普通工具提交成功，或模型直接返回纯文本 | 两者均可自然结束。只有前者有成功工具回执 |
| 参数中多了 `stop`，模型随后纠正 | 示例工具的明确校验拒绝首次调用，框架将错误送回模型，第二次正确提交成功 |
| 连续请求未知工具 | 框架返回工具错误，示例配置的轮数钩子在第 2 轮结束 |
| 同批出现提交和查询，或两次提交 | 原生串行模式仍会执行同批所有工具。混合批次继续调用模型，两次提交都能执行成功 |
| 同批多个调用、截断或拒答中夹带工具 | 通过 [before_tool_call 钩子](end_tests.rs#L102) 限制为一次完整调用，执行前全部拦截 |
| 模型报告取消、流提前关闭、流一直不返回 | 前两者均可收到 AgentEnd 和 Ok，末条分别为 Aborted 和 Error。挂起的流由测试宿主超时收回 |

每轮单工具是本实验的简化策略。生产环境还需用任务及版本保证跨重试幂等，不能仅依赖同一轮内的检查。测试使用内存回执，未验证数据库提交、跨进程重放或真实网络取消。

## 体积与运行开销

Apple M5、24 GiB、macOS 26.6.2、rustc 1.98.1。独立可执行程序使用 `opt-level=s`、单 codegen unit、thin LTO 和 strip。每项预热 1 次后轮换 11 次取中位数。耗时从创建进程到退出，峰值物理内存由另一次相同运行的 macOS `/usr/bin/time -l` 采集。[原始数据](measurements.json)

| 程序 | 文件大小 | 启动到退出 | 峰值物理内存 |
|---|---:|---:|---:|
| Rust 空程序 | 315.4 KiB | 1.56 ms | 0.95 MiB |
| Grain 连续执行 | 760.0 KiB | 1.76 ms | 1.03 MiB |
| Grain 存储并恢复 | 同一程序 | 1.70 ms | 1.05 MiB |
| Clark 连续执行 | 816.7 KiB | 1.80 ms | 1.17 MiB |

这组数据只说明小程序可以很轻，包含模拟模型、工具、Tokio 和断言。没有测真实推理、长期内存或产品二进制增量。两种 Grain 模式的微小时间差不足以说明恢复更快。上一轮 Node 测试测到输出就绪，内存采样方式也不同，不能拿两表计算加速倍数。

另外复制了 Core、协议层的 Cargo 清单及原锁文件到独立目录，用空入口在 macOS 上解析 `cargo tree -e normal,build`。按包名和版本去重，基线与实际工作区 `cargo tree -p loppi-core --frozen` 的对应依赖相同。含 Core 本身共 207 项。加入 Grain 后 217 项，Clark 226 项，yoagent 232 项，Rig 238 项。后两项关闭默认功能，仅验证依赖解析。具体增删明细在原始数据的 `cargo_tree`，数量不能直接换算成包体或维护成本。

## 给 Loppi 的接入建议

1. Skill 保持为随包的 Markdown。只给当前任务注册有权调用的工具。重用现有 JSON 通道，在 [LlmStream 适配器](https://github.com/grainbook/grain-agent/blob/37e39aa198cdac7483c3527c0498ea6cf6987324/grain-agent-core/src/stream.rs#L44-L68)中把一个合法动作转换成一个工具调用，拒绝同轮多个动作。串行执行本身不能限制动作数量。
2. 每轮结束交还控制权。由 [Loppi 授权逻辑](../../../../crates/loppi-core/src/usage.rs#L283)决定能否再发一次，不能在一个已领取的任务快照里重复发送。[发布检查](../../../../crates/loppi-core/src/task_runtime.rs#L270)会核对领取后的计数。重试也消耗发送额度。
3. 生产环境仅持久化版本号、必要证据引用和剩余预算。恢复前重查证据、暂停及授权状态。样例为验证恢复使用了完整合成消息。词包先在后台只生成建议，和一次性提供证据的单轮策略比较正确率、错误提议和费用。

在本文所在目录用 `sh run.sh` 可复跑两个库的五个用例及 Grain 的十组结束行为测试。脚本在系统临时目录编译，首次构建可能要从 crates.io 获取公开依赖，退出时删除临时工程。锁定了两个循环库版本，其他传递依赖按执行环境解析。脚本复现功能和文件大小，不重新采样性能。
