# loppi 0.1 整体架构

> 本文描述源码中的系统边界。参阅[产品需求](prd/prd_0.1.md)、[核心处理算法](tech_docs/algorithms.md)、[说话人与全局人物](tech_docs/speaker-identity.md)和 [Windows 支持](tech_docs/windows-support.md)。具体平台的运行结果以对应版本的安装验收为准。

## 1. 系统边界与进程

```mermaid
flowchart LR
  subgraph Desktop[用户的桌面设备]
    UI[Tauri 桌面窗口与悬浮窗] -->|版本化本机 IPC| Core[loppi-core 唯一状态 owner]
    CLI[loppi CLI] -->|相同 IPC| Core
    MIC[麦克风] --> CaptureMic[受监督麦克风来源进程]
    SYS[电脑声音] --> CaptureSys[受监督系统声来源进程]
    CaptureMic --> Journal[耐久媒体与恢复日志]
    CaptureSys --> Journal
    Journal --> Core
    Core --> DB[(loppi.sqlite / WAL)]
    Core --> Files[(Opus 原声 / 截图 / 日志)]
    Core -->|有界 stdin/stdout| Worker[loppi-worker 本地模型]
    Core --> KC[系统安全凭据存储]
  end
  Core -->|粗转与时间 / 策略选用的稿件 / 主动新截图| LLM[DeepSeek LLM]
  Core -->|事件或手动精转范围内的音频| ASR[火山 ASR]
```

| 组件 | 代码入口 | 职责与边界 |
| --- | --- | --- |
| GUI | [`src/App.tsx`](../src/App.tsx)、[`src-tauri/src/lib.rs`](../src-tauri/src/lib.rs) | 时间线、详情、队列、人物、设置、菜单栏、托盘和悬浮兔子入口；通过 Tauri command 调用核心，不直接改数据库。主窗口关闭可隐藏，悬浮窗同进程。 |
| CLI | [`crates/loppi-cli/src/main.rs`](../crates/loppi-cli/src/main.rs) | 查询、控制、修订、搜索、导出与清理的完整命令入口；与 GUI 共用请求协议。 |
| 核心 | [`crates/loppi-core/src/main.rs`](../crates/loppi-core/src/main.rs) | 唯一 SQLite 写入者；持有采集监督、时间映射、媒体、两条云队列、声纹任务和权限/容量状态。登录项与按需服务争同一个 owner 锁。 |
| 采集来源 | [`source_process.rs`](../crates/loppi-core/src/source_process.rs)、[`record.rs`](../crates/loppi-core/src/record.rs) | 每个来源以同一签名核心可执行文件的私有子命令运行；持有原生设备、有界缓冲及封块写入。只发布不可变媒体和 core 管理的 ingestion 日志，不访问业务库。 |
| 本地推理 | [`crates/loppi-worker/src/main.rs`](../crates/loppi-worker/src/main.rs) | 轻量 `vad` 与重型 `recognize` 独立进程；`embed` 按需复用 CampPlus。三者共用有界帧协议，父 core 消失退出；只计算，不拥有数据库。 |
| IPC 协议 | [`crates/loppi-protocol/src/lib.rs`](../crates/loppi-protocol/src/lib.rs) | 请求/响应、稳定 ID、预期修订、重复提交标识和协议版本。0.1.34 使用协议 32，业务请求不混用旧版，生命周期检查与交接仍可跨版。只读 Agent 接口见 [Agent Context 契约](tech_docs/agent-context.md)。 |
| macOS 桥接 | [`src-tauri/native/`](../src-tauri/native/privacy.m)、[`crates/loppi-core/native/`](../crates/loppi-core/native/system_audio.m) | 登录项、权限、截图/OCR、系统声 API 等原生操作；业务数据仍由核心裁决。 |
| Windows 桥接 | [`protocol::platform`](../crates/loppi-protocol/src/platform.rs)、[`protocol::ipc`](../crates/loppi-protocol/src/ipc.rs)、Core/GUI 的 `native/windows.cpp` | 本机安全/文件/进程、WASAPI、截图/OCR、资源/电源、播放与托盘。业务 owner 与协议保持共用；细节见 [Windows 支持](tech_docs/windows-support.md)。 |

没有长期运行的 Node 服务，也没有局域网/HTTP 管理接口。模型权重按锁定哈希随安装包提供，只读使用；macOS 放在 LoppiCore.app 资源目录。`.env` 仅供开发，不打进客户端。正式凭据由设置页交给核心验证并存在系统安全存储（macOS Keychain / Windows Credential Manager）。[模型包实现](../crates/loppi-core/src/model_pack.rs)；[云端凭据和请求](../crates/loppi-core/src/cloud.rs)。

## 2. 所有权与数据层

### 2.1 唯一事实源

核心通过受限本机 IPC（macOS Unix socket、Windows 命名管道）接受 GUI/CLI 请求，检查本机对端和版本；Windows 还约束同用户/登录会话并读取实际对端 PID。数据库打开 WAL 模式，只有核心拥有写连接。[启动、锁与 socket](../crates/loppi-core/src/main.rs)位于 `run`、`acquire_owner_lock`、`verify_peer`；请求身份与幂等回执见 `serve_one`、`mutation_receipts`。查询唤起的按需核心不据保存的记录意图偷偷开麦；登录项启动才按本次登录会话的退出标志和持久意图评估采集。

Core 的 `core-start.lock` 仅串行化启动尝试：登录启动在请求旧 owner 让位前持有它，直到取得唯一的 `core.lock`；按需启动发现该门锁被占用就退出，由已有客户端等待实际 owner。门锁与 GUI 的 `lifecycle.lock` 分离，避免 GUI 等待子进程时形成死锁；运行中的 Core 不持有启动门锁。设置轮询保留上一快照和错误，仅对应资源成功响应后清除错误，避免等待与重复失败期间布局跳动。

GUI 首次 IPC 经协议库 `lifecycle` 的会话屏障核对实际 Core 与随包构建身份；`lifecycle.lock` 串行化多个 GUI 的交接。稳定的 `Status` / `Lifecycle` 控制消息不受业务协议版本限制；业务命令仍严格检查。新版先验证随包 helper，再请求旧 owner 优雅交接，等待 `core.lock` 释放（采集线程已 join、本机 IPC 端点已关闭），随后在原目录启动新版并传递原内存采集/正常运行许可。不提供 hear 历史协议 17–19 的适配。更新不降级较新构建，不直接写 SQLite，不强杀或移除活跃 IPC 端点。

显式退出 GUI 先排空本会话 IPC、封闭后续请求，再向现存 Core 发跨版本退出指令并等待 owner 锁释放；没有后台时不为退出而启动一个后台。程序请求退出失败时保留 GUI 并提示实际错误；macOS 原生 terminate（菜单、Cmd-Q、Dock）绕过 ExitRequested，必须在最终 Exit 事件同样执行幂等清理，此阶段系统已决定退出，失败显示实际错误及重新打开后重试的说明，不强杀 Core。关闭主窗口仍只是隐藏窗口。新 Core 的交接不写用户退出标记，正常退出则记录当前登录会话的退出状态。GUI显式打开后，既有AppOpened在Core首次激活时清除该退出标记、提升正常运行与采集许可，恢复保存的记录意图；如启用定时计划则先结算当前窗口。该操作不改enabled_intent、主动暂停或声源选择，不能绕过权限、容量和资源边界；CLI/Agent查询仍不提升许可。首次未选择开始的用户仍须完成原有开始流程。

权威数据在 macOS 位于 `~/Library/Application Support/loppi/`，Windows 位于 `%LOCALAPPDATA%\app.loppi.core`（测试可用 `LOPPI_DATA_DIR` 隔离）。安装程序与 GUI 路由配置另有目录，默认卸载保留 Core 资料：

| 层 | 实际对象 | 性质 |
| --- | --- | --- |
| 物理事实 | `recording_sessions`、`session_clock`、`audio_blocks`、`coarse_segments`、`media_gaps`、`media/*.opus` | 两路声音各自的采样/墙钟映射、已确认封块、粗转与真实缺口；不能被事件标题反写。 |
| 处理事实 | `candidate_windows`、`cloud_queues`、`cloud_tasks`、`asr_inputs`、`event_asr_refs/state`、`precise_segments` | 候选与供应商任务有各自版本；ASR 输入不可变，当前事件通过有效范围引用物理请求；云结果必须通过当前归属与清理范围校验才能发布。 |
| 用户事实 | `named_events`、`manual_ranges`、`moments`、`people`、`speaker_bindings`、`local_speaker_assignments`、`voice_samples`、`text_corrections` | 人工边界、名字、身份和纠错优先；清理会使所选范围失效。 |
| 派生投影 | 日程未整理块、`speaker_groups`、有效身份视图、FTS 搜索、导出内容 | 从当前有效事实重建；不能把投影编号当成人物 ID。 |
| 清理/恢复 | `clear_ranges`、`media_deletion_jobs`、导出/截图/媒体暂存作业 | 先提交逻辑失效，再回收或重写物理文件；迟到任务不得复活清理数据。 |
| 用量统计 | `usage_models`、`usage_prices`、`usage_requests`、`usage_meta` | Core 保存匿名调用身份、不可变价格版本和用量；与任务发布/内容清理解耦，UI 只读每日聚合。未知用量不视为零，费用是公开按量价估算。详见[云用量统计](tech_docs/cloud_usage.md)。 |

表的创建分散在 [`main.rs` 的 `Store::new`](../crates/loppi-core/src/main.rs)、[`events.rs`](../crates/loppi-core/src/events.rs)、[`knowledge.rs`](../crates/loppi-core/src/knowledge.rs)、[`cleanup.rs`](../crates/loppi-core/src/cleanup.rs)、[`moments.rs`](../crates/loppi-core/src/moments.rs)。这是当前模块 owner，而非一份另行维护的模式定义。

容量展示读取 `storage_usage` 常量规模投影；媒体与孤儿的新增、更新、删除由 SQLite 触发器在原事务更新计数，首迁移回填一次。`core_migrations` 将搜索、说话人组、纠错锚点历史回填和完成标记一起提交，失败可重试，不在每次启动扫描全部历史。访问媒体路径、session 样本、待分析和恢复状态使用对应索引。[存储迁移](../crates/loppi-core/src/storage.rs)。

物理删除由 core 的维护线程每批最多取 32 个待办。文件 IO 在 `Store` 锁之外执行，逐文件复用 `cleanup_gate` 保护播放/导出媒体寿命；成功或文件已不存在才确认完成，失败不阻挡后续路径并在下轮重试。逻辑失效与用户清理语义仍由清理事务裁决。当前容量投影仍为原有逻辑媒体口径，未扩张为全部物理临时空间。

精转文字的权威时间轴来自不可变 `asr_inputs`（更早无清单任务使用已记录的任务起点和范围）。`publish_asr` 核对当前任务/清理归属、可还原的输入映射、正时长和请求范围后保存完整供应商文字与时间。VAD、当前原声文件、静默长度、首尾误差、原声占比和重叠量都不裁决文字是否可用；包括补入静默中的结果也保留，接受偶发长时间跨度。原声回放与声纹各自核对真实媒体，文字可用性与这两者独立。没有新增发布状态、队列或重试器。[发布实现](../crates/loppi-core/src/events.rs)；[算法契约](tech_docs/algorithms.md#6-两条云队列与精转)。

Core 的事件流程保存在既有 SQLite 中。`workflow_config` 持有标签、自动精转和策略配置及修订。`event_workflow` 持有标签、人工归属和事件确定范围上的自动判断。`workflow_runs` 记录策略快照、输入指纹和成功结果版本。生成任务使用现有 LLM 队列；等待精转时只持有对应事件的输入依赖。GUI、Agent CLI 和只读 Context 投影共用 Core 的判断。具体契约见 [事件流程 PRD](prd/prd_0.1.25_event-workflow.md)。

### 2.2 双时间坐标

每一路采集有独立来源内采样序号与单调时钟锚点；核心把它们映射为真实 UTC 毫秒。`audio_blocks`、粗/精转、事件、重点/笔记/截图都存真实时刻。文件内偏移和供应商句段的相对毫秒仅用于解码/对齐，入库前必须映射回真实时刻。播放器和详情显示当地钟点，点击真实时刻再由核心寻找对应封块；不能把“从事件开始累计播放的秒数”当作墙钟。[采集时钟](../crates/loppi-core/src/record.rs)、[供应商时间映射](../crates/loppi-core/src/events.rs)、[按真实时间播放](../crates/loppi-core/src/playback.rs)。

睡眠、设备切换、回调断流、来源失败和升级中断都须留下 `media_gaps` 或相应录制状态。两路可能同一时刻并行；静音不写音频，也不把时间轴压短。一个长事件是对连续时间范围的**虚拟引用**，不是把封块物理合并成一个主文件。

## 3. 正常数据流

```mermaid
flowchart TD
  C[两路回调] --> B[48 kHz 单声道短封块与真实时刻]
  B --> R[独立保留判断]
  B --> V[16 kHz 轻量 VAD]
  V --> R
  V --> J[持久 coarse_jobs]
  J --> S[X-ASR 粗转]
  S --> K[候选区间]
  K --> Q1[持久 LLM 队列]
  Q1 --> E[命名事件 / 未整理投影]
  E --> ST[事件稳定 / 只规划未覆盖音频]
  ST --> Q2[持久 ASR 队列与不可变输入映射]
  B --> Q2
  Q2 --> P[精转句段 + 物理请求局部 speaker]
  P --> G[本机同场匿名组]
  P --> VQ[逐句声音质量检查与特征提取]
  B --> VQ
  VQ --> G
  VQ --> I[本机逐句比对]
  L[人物库中的有效样例] --> I
  P --> T[时间线 / 详情 / 搜索 / 导出]
  G --> T
  I --> T
  H[人工归属] --> T
  M[Mark / 评论 / 主动截图] --> T
```

采集、保留、粗转、候选、两条云队列、声纹与 OCR 不是同一个阻塞链。采集热路径不能等待网络或模型；本地计算积压与云端失败由持久状态表达。`analysis_loop`、`coarse_loop`、`cloud_loop`、`voice_loop`、`capture_supervisor` 分别在[核心](../crates/loppi-core/src/main.rs)；事件算法见[核心处理算法](tech_docs/algorithms.md)。

VAD 先事务提交 `coarse_jobs` 的来源/session/16 kHz 样本区间与 `speech_active`，保留判断同时提交，不等待 X-ASR。粗转任务从原有不可变封块重建输入，使用与 VAD 相同的逐块重采样；不新增另一份音频库。每来源独立追踪 worker 游标，重建或不连续时回放该来源最近最多 6 个连续已完成的人声／尚待判定块，已持久化覆盖区间不重复入队；通过已有 coarse_jobs/旧 coarse_segments 的实际覆盖扣除，允许补齐历史失败空洞，不能以 session 的最大结束点代表全部前缀成功。worker 返回独立的 speech_pending 表示仍有未结束话语；它存在时保留尚未确认的开头，待完整区间发表后再裁决最多 6 个连续前块。该边界覆盖原有 20 秒话语上限及起点回看；已关闭区间的样本终点也能结束其之前的等待。已失去 VAD 上下文的历史完整块由现有 maintenance 有界收敛为 `retain_unresolved_v2`，保留媒体和原始语音标志，避免永久阻塞精转；不把尚未确认的声音直接标为人声。worker 丢弃底层 flush 产生的零样本空片段，核心保留严格时间校验。清理使相交待办失效，发布前复核任务当前状态；all_data 墓碑也约束迟到 VAD 区间。空文字/粗转失败不回写为无人声。

### 3.1 资源准入与模型寿命

[`resources.rs`](../crates/loppi-core/src/resources.rs) 是 core 内部的计算预算 owner，不拥有用户录制意图。每秒读取 macOS 内存压力/热状态/低功耗及电源状态、core 与直接子进程 physical footprint、可靠封块进展、最多 1024 项待办的音频秒下界/最老年龄、磁盘和控制延迟。warning 持续 10 秒降载，critical 即刻进入严重状态；健康持续 60 秒进入恢复，再 60 秒恢复正常，避免反复加载模型。

8 GiB 档后台软/严重水位为 768/1024 MiB，≥16 GiB 为 1024/1536 MiB；粗转预留峰值 640 MiB、声纹 256 MiB，两者在低内存档不同时计算。粗转观测超过 768 MiB、声纹超过 384 MiB 或严重压力时，核心通过可取消 RPC 终止并回收该 worker，持久延期不消耗错误次数。输入时长仍独立限制。粗转/声纹空闲 30 秒释放，VAD 空闲 60 秒释放；不周期重启 core。后台水位是采样驱动的工程预算，并非 OS 强制内存上限。

声纹轻量匹配在非 Critical 模式继续；推理仍须通过预算，Constrained/Recovering 以受限速率推进，VAD 长期繁忙时每分钟最多给声纹一个机会，不绕过内存上限。普通输入拒绝不回收健康 worker，只有 RPC/模型故障或取消才回收。

正常情况下两条云 provider 各自一个准入槽，压力下共享一次重任务机会；导出有独立预留和有界等待。VAD 积压时优先人声判断。粗转双来源交替，三个最新机会后保留一个最老机会；历史任务不会一直压在队尾。GUI/WebView、完整回调队列指标和组合态长时测量仍由最终读取/观测批次补齐，不将当前后台预算扩大为全应用内存承诺。

## 4. 采集与生命周期

Windows 休眠起点采用本轮原生 suspend 通知的 Unix 毫秒，suspend 和完成 resume 分别推进采集监督看到的代次。重复通知共享该轮起点。Windows 后台内存计量包含 Core 和当前直接子进程的 private bytes。两平台沿用原资源预算，严重压力解除后可先进入受限档，持续健康后恢复常态。

麦克风和电脑声音各有来源开关、录制 session、封块与缺口。麦克风桥接在 [`microphone.rs`](../crates/loppi-core/src/microphone.rs)；电脑声音在 [`system_audio.rs`](../crates/loppi-core/src/system_audio.rs) 及原生实现。macOS 14.2 及以上在授权预检通过后使用 Core Audio Tap，实时更新公开进程排除列表；其他情况沿用 ScreenCaptureKit，音频采集和探测都注册 Audio 与 Screen 输出，Screen 回调只消费交付、不保留像素。GUI 统一用原生 AVAudioPlayer 输出，复用 ContinuousPlayback 的双块预读/清理/真实时间控制；音频不经过 WebKit GPU。开始播放前，Core 通过来源 Progress 确认当前 GUI 已排除。旧 SCK 快照遇 GUI 身份变化沿用来源监督重建，准备期间回放保持静音。`src-tauri/tauri.conf.json` 当前声明最低 macOS 13.0，不能据此认为所有路径已在 13–25 实测通过。

`capture_supervisor` 每路独立启动/停止并处理睡眠和异常退出。公开 IOKit 睡眠/完成唤醒事实控制暂停期间的重试；早期 Wake/DarkWake 不等于设备可用，单纯灭屏不暂停采集。macOS 原生快照在睡眠标记残留时，用晚于本轮 WillSleep 的内核唤醒时间和 powerd 的 CPU/Video/Audio 完整能力共同补偿遗漏的完成唤醒通知；旧能力、DarkWake、查询失败不解除暂停，代际校验防止旧查询覆盖新睡眠。OS 实现状态键缺失时保留原通知路径，不以等待时长推断唤醒。睡眠前真实缺口与 machine_sleep 区间分开，均接受既有 journal 尾部校正。录制意图、手动暂停、容量暂停、来源开关、系统许可、模型准备及本次登录的完全退出各有独立含义。来源异常后使用有上限退避，恢复前保持真实缺口；另一来源可继续。系统盘与音频配额保持独立保护事实。系统盘高水位连续稳定后，采集监督解除磁盘保护并按当前意图与已结算的计划恢复。循环清理开启时，由既有维护线程回收不存在当前或预期处理依赖的最早原声，容量恢复后可解除配额保护。手动留存模式保持满额暂停与显式恢复。[采集监督](../crates/loppi-core/src/main.rs)、[封块写入](../crates/loppi-core/src/record.rs)。

定时录制由 Core 的 [`schedule.rs`](../crates/loppi-core/src/schedule.rs) 管理：单例 `recording_schedule` 存开关、两个当地分钟、处理游标、时区与暂停原因。其关联的 `recording_schedule_days` 存重复日，按周一至周日的七位掩码表示，旧计划默认全选。两表由同一事务更新。日历计算按开始日筛选，跨午夜的停止归属前一天。`capture_supervisor` 在决定来源启停前，于同一个 Store 写事务中补最近一次遗漏动作并持久化游标。目标已满足也消费边界，不重启 session。手动控制先结算到期动作再应用用户意图；保存新配置只重建未来起点，关闭规则不改变录制。日历按系统时区处理 DST，时区变化仅重建未来边界，时间回拨不回放游标之前的动作。

查询型启动不执行定时动作。正常登录运行或宿主既有状态刷新携带的幂等 `AppOpened` 恢复信号才开启定时结算；Core 区分本实例的正常运行许可与实际采集许可：先打开 GUI 再启用规则只安排未来动作，Core 中断后下一次宿主刷新可重新激活；重复刷新不把设置保存变成即时录制。完整退出期间宿主刷新已停止，不拉起应用。GUI、CLI 保存共用修订与请求回执；不在前端执行计时。定时开始重新评估容量保护，正常录制仍要求满足配置、模型、权限及来源开关；`schedule_pause` 与手动暂停一样先登记停止意图，停止仍走现有尾块封存路径；缺口起点随最终确认原声校正，终点由恢复采集意图关闭。设置显示下一次计划，所有录制入口仍由真实采集快照投影。设置页的规则开关即时提交；录制计划和容量在独立弹窗编辑。`useSettingMutation` 复用原修订/幂等回执提交模式，只有 UI 生命周期内的草稿、busy 和待确认请求，不是配置事实源；未知结果由用户确认同一请求，不新增自动重试或前端计时。

启动只恢复有索引的未完成录制/任务状态，媒体历史遍历已移到 `inventory::Scan`：每轮最多 32 个文件、每个文件单独持有媒体生命周期屏障，文件检查和删除不持有 `Store`。它区分 live / pending-deletion / capture-staging / orphan，按扫描代次分批对账孤儿配额；物理分类是带观察时间的扫描结果，不能冒充瞬时精确磁盘快照。旧版本封块 `sealing` 的恢复仍保留；截图、ASR/导出暂存和旧导出文件恢复由 `recovery::run` 在服务接收请求后分批执行，每步最多 32 项。启动只将旧导出作业标记为 recovering，后台永不领取新 pending 作业；文件 IO 后按原 job/state 确认，失联磁盘在下一轮重试。ASR/导出暂存复用各自唯一资源准入槽排除活跃文件，截图复用 cleanup_gate；不按文件时间猜测所有权。盘点只提供容量计量。存储保护的恢复由采集监督决定，手动暂停与计划仍走原来的意图路径。

`capture::channel` 是预分配的 SPSC 双环缓冲，回调只转换/复制到复用缓冲；输入总排队时长最多约 2 秒、字节上限 8 MiB。归一化与编码/fsync 分线程，待封块通道最多 2 项。来源进程每 250 ms 发非阻塞心跳；core 以 3 秒心跳、45 秒启动、15 秒耐久进度和 10 秒停止截止时间监督，超时只回收该来源。停止信号同时发给两路，监督线程只 join 已结束的来源。父进程死亡后 helper 自行退出；原生 HAL/SCK 的致命错误不能结束核心。真实采样时间优先使用硬件单调时间，墙钟跳变仍切断 session。

[`ingestion`](../crates/loppi-core/src/ingestion.rs) 先同步 prepared 元数据，随后同步并发布 Opus，再同步含长度/hash 的 ready 元数据。每 session 最多 64 个待入库记录；核心按时间顺序、短事务导入，持久回执跨越数据库提交到 journal 删除同步的窗口，避免重复或清理后复活。缺失/损坏媒体保留隔离元数据并记录缺口，暂时性 IO / 重编码失败保留待重试。清理与导入共用媒体屏障；来源继续落盘，迟到块按 session 代次、来源、所选范围及清理提交时刻裁剪，保留未选尾部和操作之后的新录音，因此清理不再全局暂停设备。恢复日志不是第二个业务事实库。

手动暂停、定时停止、容量暂停与来源关闭产生的意图缺口，复用 `media_gaps.source_session_id` 归属当时的来源 session。创建时考虑已确认尾部；最终块或迟到 journal 入库时，与封块/回执同一事务按该 session 的 `last_confirmed_ms` 缩短缺口，关闭区间保持有效边界。历史无归属缺口仅在同源封块明确覆盖起点且 session 唯一时关联；升级迁移及之后的旧 journal 均能校正。清理分片保留归属且不会被重新创建；callback/source-failure 等物理缺口继续各自处理。修正由既有 ingestion owner 完成，不分散到时间线、文字、声纹读取方。

索引日志暂时不可读时，待入库 session 保留在既有轮询中。后台恢复有界检查旧隔离中的 ready 日志，核对已关闭会话、回执、样本重叠、媒体长度和校验和，将可恢复记录交回同一入库路径及清理代次检查。Core 接受退出或接管时，收尾与 owner 锁释放由 Core 自身驱动。

每个 journal 的单发布者在平台发布锁下修改名称（macOS 为目录 inode，Windows 为 `.publication.lock`）；核心仅在枚举最多 128 个名称时尝试共享锁，忙则让出，读取媒体、数据库和推理均在释放目录锁后执行。来源写线程最多等 2 秒，回调不接触该锁。这样获得已发布记录的前缀，不能先分析后来块再补入此前块。journal 未排空时，分析领取必须有相邻块（含数字静音/已清理元数据）、归属同一来源 session 的真实缺口，或匹配代次的清理边界；会话关闭或墙钟已过去 8 秒不能单独证明流结束。media_gaps.source_session_id 表示原始采集归属，与生命周期补尾的 tail_session_id 含义分开，部分清理后两者仍保留。

[Grain 调用入口](../crates/loppi-core/src/cloud/grain.rs)只运行在 Core 内。LLM 队列照常领取任务，按类型带上 Prompt、当前材料和可用工具。整理、重建、重整和截图用原生工具提交，策略正文继续增量预览，凭据验证使用无工具的最小探针。[场景配置](../crates/loppi-core/src/cloud.rs)决定可选的最大轮次。自动整理有可回看的事件且剩余计费额度允许两次请求时，最多 2 轮。其余场景和验证仍为 1 轮。未配置时不安装轮末停止钩子。普通查询由 Grain 执行并回填，正文完成或提交工具返回终止标志后自然结束，无确认请求。到限仍只有查询结果时不发布。同一次运行共用一个预览和发布版本。续轮须匹配上次外发的 active_request，每次外发独立准入、记账。工具回执保留在内存中，业务结果仍由原发布事务写入。

自动整理在原有续接材料之外提供[只读目录](../crates/loppi-core/src/events/recent.rs)。按窗口起点回溯，列出结束时间最近的 5 场事件，排除已删除和本窗已有结果。目录包含临时编号、标题、起止时间和音源。材料充分时直接提交。需要核实指代时，[read_recent_events](../crates/loppi-core/src/cloud/grain/recent.rs) 可按编号一次选读多场。工具通过现有只读连接池读取短快照，核对事件版本，只返回所选事件的摘要片段及同音源范围内首尾各 20 条粗转片段。已确认事件可以回看。目录和摘录不进入发布快照，不能用作新证据编号或额外续接目标。

Cloud 适配器把 Core 借用的凭据、计量器和预览回调留在调用线程。按需处理 Grain 发出的每次请求，共用任务截止时间。适配器按调用 ID 传递工具结果，把同一运行的 Thinking 工具历史回传给 DeepSeek，思考内容不进预览、日志或数据库。没有常驻 Agent、额外的 Tokio Runtime 或新的数据库状态。

云请求复用各自的进程内连接池，凭据逐请求附加。LLM 通过 `reqwest` 读取 SSE。传输总量上限为 32 MB，单帧和累计结果各限 8 MB，现有无查询工具的场景随读随丢思考内容。队列任务单次尝试的总预算为 15 分钟，建立连接、等待响应头和等待读到下一批响应数据各有 60 秒网络限制。响应持续到达时可超过 60 秒，总预算仍继续计时。ASR 通过 `ureq` 共享 60 秒预算，每次请求使用剩余时间（含响应体）。Keychain 和不可取消的系统 IO 可能超出预算。ASR 读取或截止失败时保留原远端请求 ID，退避后先查询原请求。内部 Failure 只携带脱敏代码与 Retry-After 的秒数/HTTP-date 延迟，429（以及带该头的 503）把 provider 冷却下界写回原 cloud_queues，重启仍生效、不改 paused。二次退避附有任务 ID 派生的 0–20% 抖动；每四次领取中三次保留人工优先（其中一次最新优先）、一次按最旧待办，持续人工工作不会饿死历史自动任务。[云客户端](../crates/loppi-core/src/cloud.rs)。

Keychain 访问依赖运行进程与磁盘 bundle 的签名身份一致。发行构建脚本在编译前拒绝覆盖当前正在运行的构建目录 App；日常运行使用独立的 `/Applications/loppi.app` 安装副本。后台读取仍禁止授权弹窗，不复制密钥或放宽 ACL。Core 重启及成功重新保存某 provider 凭据时，复用现有 cloud_tasks 唤醒对应凭据错误的 pending/submitted 任务；保留任务/远端请求 ID、provider 冷却与用户暂停，不重跑已完成或其他失败任务。凭据阻塞及普通重试作为现有任务事实的投影展示，不与“正在记录”互相覆盖。

cloud_queues.blocked_reason 独立表达 402 账号阻塞，用户显式继续/重试或成功重新配置才解除；不会自动重放失败历史，配置可用性与用户 paused 不被冒充。cloud_tasks.retry_failures 只为有限供应商重试预算记账，凭据等待不消耗该预算；总 attempts 仍用于诊断/退避，手动重试重置两者并保留已付费请求身份。transcript_tasks 明列其内容投影列，不使用执行表的 SELECT *。

Windows 使用 CPAL 麦克风与 WASAPI 进程树排除采集；QPC 坐标映射到同一真实时间轴。`IAudioCaptureClient::GetBuffer` 的 QPCPosition 按 100ns 转成 ns，来源不把回调接收时刻冒充采样时刻。原生播放沿用相同 context/epoch 与缓冲协议，输出通过 CPAL。Windows privacy 的 `system_audio` 是实际探测/采集事实，与截图字段分开，锁屏不关闭 WASAPI。截图只接受真实同用户会话/对端 PID 所属的 HWND；GDI/WIC 与独立的受监督离线 OCR 进程复用现有 moments owner。锁屏/未知桌面明确失败，不插入成功现场记录。

Windows 资源桥提供内存负载、进程 private bytes、电源与暂停/恢复代次；没有热传感读数，零仅为中性输入。journal 发布锁是受限普通锁文件；文件 flush 后由 MoveFileExW WRITE_THROUGH 发布，目录检查不伪称 POSIX fsync。Windows Credential Manager 复用原 service/reference 抽象。平台源码、依赖闭包与实测边界见 [Windows 支持说明](tech_docs/windows-support.md)。

Core 的录制计划快照分别提供最近动作和下次开始的绝对时刻。主窗和常驻入口按本地日期显示，不从停止动作推算开始时刻。现有调度器决定启停，重试受理不代表硬件已采集。

日视图的音频可用性与现场记录存在性由 Core 投影。详情笔记和修正的未提交版本仅由主窗内存持有。宿主协调退出确认，Core 提供已提交清理的范围，界面据此移除受影响的草稿。持久化和导出只读取实际提交的数据。

## 5. 外发、修订与清理边界

桌面截图前根据是否配置和队列状态告知用户。桌面宿主保留告知范围，Core 在准备入队时再次核对外发条件。清理预览按执行范围投影具体影响，受理前检查时效与影响变化。受理后固定时间、声源、模式，执行时仍包含同一范围内后到的资料。

循环清理原声复用已有媒体屏障、短事务、清理代次和文件删除日志。只在 Core 正常运行时按块选择最早的合格原声。待本地处理、候选归属未定、精转尚待规划、录入待办及导出正在使用的原声仍保留。提交前重查资格和设置，阅读及播放沿用清理代次。用户查询型启动只收尾已提交的删除。通知由 Core 确认可操作阻断并保存去重标识，macOS 由 Core 登录应用提交，Windows 由已有图形宿主的托盘呈现。主窗口从同一状态读取原因。

用量和队列阻塞保留账户与任务的原身份。恢复分界用任务内容日期给新工作优先，LLM 候选保持必要的前序依赖，已提交 ASR 先按原远端 ID 查询。队列重新接受新任务后，仍有效的旧任务使用剩余机会。

详情的「删除事件」与 CLI 共用 `DeleteEvent`。Core 单事务检查 ID 和修订，保留已删除标记、识别输入的引用关系以及防止自动重建所需的时间和声源，去掉事件的展示内容、独有工作流结果和未完成的相关任务。仍由手动范围或其他事件使用的精转及其人工修订不随之撤销。拆分合并仅复用原有的旧边界退役流程。时间重叠不能证明归属，事件删除不进入范围清理队列，不触发媒体回收或整日清理通知。

时间线等待删除回执时仅按 ID 暂时隐藏该条，保留 Core 快照。成功后从快照移除，再按当前所选日期作废旧读并刷新。明确失败时解除隐藏，版本冲突或响应丢失时按原 ID 只读核实，不重发写入。删除要与精转发送互斥，单次删除的 IPC 等待上限为 70 秒，覆盖精转单次 60 秒的网络期限。此等待不阻塞前台。详情的导出与非事件范围清理就地打开原范围对话框，保留原来的影响预览和确认。

详情「确认事件结束」通过 `ConfirmEventCompletion` 交由 Core 一次事务处理。未改时间时保留已有识别结果，写入 `named_events.completed_ms`，与自然稳定共用 Core 的标签及流程判断。仅命中精转条件时规划缺失覆盖。改时间时在既有 `event_reorganization_requests` 保存目标事件/预期修订，沿同一 LLM 队列使用重整指令和共用的内容规则重新整理，人工时间仅为明确标注来源的参考。成功发布的全部结果与完成事实原子提交，失败保留旧事件。普通自动输入扣除已确认范围并排除续接/linked修改，迟到自动结果仍服从当前完成事实与冲突检查；普通显式重新整理可按最新用户意图修改。完成时间与处理进度分开，GUI只读投影。晚到封块在原入库事务中使相交已确认事件的既有ASR规划版本失效，原刷新器补未覆盖原声，复用物理请求；不增加队列、worker或重试器。普通新建/重整入口不默认写完成事实。


“新建事件”表单通过`ReorganizeEvents`提交一次性用户指示。Core在同一事务保存`event_reorganization_requests`载荷和现有LLM队列的`reorganization`任务；状态只由`cloud_tasks`拥有。名称、大致时间、音源和相关旧事件完整材料作为重整材料提交，手动重整指令与自动窗口指令分别提供，复用事件内容和引用规则，模型明确提出event_id修改、新建及retire_event_ids。共用发布事务检查当前输入、对象/音源权限与最终非重叠后执行；旧人工事件可按此次最新意图重组，新结果不新增人工锁，指示不再参与后续自动整理。ASR继承物理请求引用，只规划未覆盖原声；文字纠错、人物确认、绝对时刻笔记保留。模型退役不调用带永久抑制的人工删除/拆合高层命令。GUI等待时保留旧事件，状态与重试复用处理队列。

- DeepSeek 自动整理任务使用候选区间的粗文字、时间、来源及“检测到人声但无可用文字”等状态，也会使用用户词库、续接上下文和上文所述的只读回看。系统提示词附当前智能标签的模式、ID 和标准。Core 分别校验事件范围、理解及标签，检查冲突、人工优先级及当前任务版本。[`llm_input` / `publish_fit`](../crates/loppi-core/src/events.rs)。
- 自定义策略向同一 LLM 队列提交选定范围的粗转稿或精转稿、时间和音源。仅精转稿带 `speaker` 字段，按当前稿件中的分组首次出现顺序编号，无可见分组时为 `null`。正文保持原样，人物姓名和稳定 ID 不填入该字段。策略 Prompt 与 Markdown 输出要求进入系统指令，转录作为材料。等精转的运行尚未占用 LLM 任务。Core 在内存中保存当前生成尝试的有界正文，详情页按运行和游标读取增量。流正常结束后，Core 校验当前范围与输入并发布完整 Markdown 版本。
- 火山 ASR 只见被判定或人工指定需精转的音频；事件稳定后按来源及编码时长上限建持久任务，新物理请求保持连续时间坐标；不超过一分钟且有完整同源无人声证据的空档按真实时长编码静默，超过上限、未知、采集或清理缺口分开请求，不再插入压缩接缝；旧持久输入和远端请求 ID 不变。当前适配器是 `volc.seedasr.auc`，请求 speaker 信息、分句及 `ssd_version=300`。Keychain 的 LLM/ASR 凭据分别设置、分别暂停队列。[`cloud.rs`](../crates/loppi-core/src/cloud.rs)。
- 用户从已确认人物的精转句段主动添加声纹样例。单纯归属、改名和自动命中都不入库。本机沿用 CAM++，每句单独比较，一份合格样例即可支持匹配。最高余弦相似度须至少为 `0.72`，有其他候选人物时须至少领先 `0.15`。人工归属优先，证据不足时不填姓名。未命中的新查询向量在判定事务中删除。
- 已配置 LLM 时，用户新保存的截图通过同一个持久 LLM 队列直接发送原图，输出中文摘要与完整 Markdown 转录。仅 `save_capture` 创建 `screenshot` 任务；配置或启动不回填历史。暂停、恢复、失败重试、用量统计沿用现有任务机制。原图和本地 OCR 始终保留；`moments.image_summary/image_transcript` 原子发布并更新搜索，任务状态从 `cloud_tasks` 派生。读图/上传持有既有 LLM outbound gate，网络不持有 Store；只清原声不取消截图任务，全部数据清理后不能发布迟到结果。详情按需刷新待处理记录，Markdown 禁止 HTML、远程图片及活动链接。
- 人物列表、声纹特征不因上述云任务外发。云 speaker 标签只在单个物理 ASR 请求内有意义；本机负责同场合组和跨事件人物匹配。[说话人文档](tech_docs/speaker-identity.md)。
- 人工改事件范围、标题、句段文字或人物时检查对象当前修订；迟到云结果必须核对目标版本。人工文字以独立修订保存，重转后无法唯一映射的放入待核对。[`events.rs`](../crates/loppi-core/src/events.rs)、[`knowledge.rs`](../crates/loppi-core/src/knowledge.rs)。
- 清理前先生成带范围/模式/内容签名的预览；`清除原始音频`保留文字和已提取的声纹特征，`清除全部数据`还删除范围内的文字、动作、关联声纹样例等并要求额外确认。逻辑墓碑先生效，再处理共享封块和物理删除。[`cleanup.rs`](../crates/loppi-core/src/cleanup.rs)。

GUI 确认时 Core 验证预览并持久受理，固定范围、模式和声源。维护循环等待既有 outbound 屏障后取得 `cleanup_gate`，在范围内重新读取执行时材料。清理、候选失效与成功回执同事务提交，未完成的受理在下次启动继续。旧同步入口共用执行路径。导出逐块在媒体屏障内核对并读取源数据，编码与目标 TAR 数据写入在锁外；最终文件同步在锁外完成，清理范围复核与发布 rename 仍在同一短屏障内，目录同步在发布后释放屏障再执行。rename 本身仍是平台文件操作，不宣称任意挂载故障下绝对无等待。

所有回放、搜索与导出只读取当前有效投影。导出在核心生成受限归档，不把媒体目录路径交给 UI/CLI；搜索索引仅是派生数据，不作为内容存在性的裁判。[`playback.rs`](../crates/loppi-core/src/playback.rs)、[`knowledge.rs`](../crates/loppi-core/src/knowledge.rs)、[`archive.rs`](../crates/loppi-core/src/archive.rs)。

读取使用固定八个只读连接，每次请求持有一个短 WAL 快照，获取与 SQL 共用 3 秒预算；progress handler 在 SQLite 执行中取消超时查询，退出即回滚释放快照。每连接最多缓存一页、4 MiB，按该连接的 data_version 失效，压力下清空；缓存不是修订权威。详情修订按 256 行批量取得纠错/人物/声纹依据，组修订分页计算，还包括成员当前所属的事件或手动范围及版本。拆分、合并或绑定变化导致组修订不符时，须刷新后再提交整组操作。短词走时间索引，长词先探测最多 4096 个 FTS postings：常见词按时间流式校验 FTS，稀有词用 FTS 直接定位，最终可见性/去重/分页语义相同。音频范围读取通过带媒体路径／语音活动条件的 source + ended_ms 部分索引定位相交块，避免先扫描来源全部历史；来源掩码以 CASE/IN 集合表达，规避 SQLite 的 OR 分支选回旧 started_ms 索引。

GUI 上下文刷新合并在途请求，仅前台聚焦时周期刷新。时间线主内容成功即展示，现场记录失败独立提示；初次空日的自动定位仍等待日期和现场记录事实。普通首屏沿用原详情接口。详情响应的 snapshot_version 由 Core run、只读连接序号和 SQLite data_version 组成，仅用于识别同一连接的读快照。搜索、重点、时间点或已滚动到深处的详情刷新使用 `detail_window`。精转搜索保留实际事件或手动转写的归属 ID、来源和区间，允许打开被其他事件覆盖的手动转写。Core 在目标附近按开始时间与 ID 取粗转、精转的双向页面，跨页粗转是否隐藏依据完整范围内同来源的精转覆盖。目标时刻只命中粗转时保留该句。窗口每次保留最多六页，按可见行恢复滚动。切换读连接、持续写入或刷新会重读当前窗口，翻页游标绑定范围、目标及清理代次。详情和现场记录独立返回，初次定位期间的多次刷新合并为一次后续读取。

人物列表与打开的归属选择器共用一次在途读取。没有消费者时停止定时读取，有消费者时随前台恢复、人物操作和学习状态变化更新，定时刷新仅在窗口可见并聚焦时执行。按 `(person_id,id)` 查询有效和待复核绑定的部分索引保持原有排序与修订。首次请求失败允许重试，后续失败保留明确标示的上次结果，清理后作废旧目录及在途响应，保留用户输入和最初编辑修订。详情通过 `detail_valid` 核对与当前范围相交的全部数据清理。纯音频回收不销毁详情，音频本身仍须逐步复核可用性。测试与计时见[读取专项复测](tech_docs/read-performance.md)。

转录合并和静态行正文只依赖内容/编辑状态，播放时钟只更新位置和选中态。连续播放由 [`src/playback.ts`](../src/playback.ts) 通过 PlaybackAudio/NativeAudio facade 管理单一原生渲染会话：一个网络/解码请求、至多当前和下一段两个 5 秒缓冲，按音频时钟接续，UI 计时只更新绝对时刻。切位置、来源、关闭或本页发起清理立即停止并淘汰旧代次，迟到结果不能发声；下一块预取失败时保留已排程的当前音频，到边界再报告读取错误；整段无媒体仍按原规则跳到下一可用时刻。跨客户端清理通过既有 ingestion 清理 generation 检测：chunk 附可选 generation，播放期间以最多一个在途 playback_valid 只读请求检查相交清理（约每 300ms 加 IPC 延迟），命中即停止并释放缓冲。校验失败安全停止；无 generation 的旧 core 响应保持单块播放，不预取。不会把清理与实时发声虚构为零延迟跨进程原子操作。交互入口不变。

日期导航用各素材的起止时间索引寻找邻日，时间线和现场记录各自显示读取结果。日视图和缺口查询接受最长 25 小时的当地日。详情和清理代次来自同一只读快照，普通偏移量分页期间代次变化会从首批重读当前范围，按时间定位则重新读取目标窗口。

## 6. 构建与分发形态

应用更新由 GUI 原生宿主的 `updater` 模块负责，Core 不检查网络版本或管理安装。宿主维护启动、半小时检查和失败重试的到期时间，系统唤醒和窗口恢复复核同一个到期时间。后台和手动检查共用会话内串行操作、已验签匿名临时文件和状态快照，固定读取 GitHub Releases 的 latest.json。主窗口只订阅状态和发送显式操作；下载验签完成后仅在左下角侧边栏显示绿色重启更新按钮，点击时版本必须与已下载对象一致，不弹窗且不重新联网。Tauri 校验包签名和签名版本后，才调用既有 quit_gui_core 等待录音封存及 owner 退出，再安装并重启。更新失败由 resume_gui_core 重新打开会话屏障，下一次 IPC 重新核对 Core 身份，不建立第二个录音 owner。前端无 updater 插件安装权限，仅通过宿主命令操作。最终 App 公证并装订后生成 Mac 更新归档；Windows 使用已完成的 NSIS 安装包。三平台清单与仓库发布流程见[应用内更新](../docs/updates.md)。

Mac 常驻入口由原生状态项、完整面板 `menu` 和独立的悬浮窗口 `float` 组成。Windows 保留原生托盘与一个 `float` 窗口。[`EntryRuntime`](../src-tauri/src/entry.rs)每 5 秒单飞查询 core 状态，主窗口和入口订阅同一快照；动作唤醒刷新，动画不查询核心。刷新锁只覆盖 IPC 与快照归并，必须在窗口可见性查询和事件发布前释放；退出在主线程排空该锁，不能与等待主线程的窗口调用形成互等。[结构化来源诊断](../crates/loppi-core/src/diagnostics.rs)从实际采集、意图、启动/停止和阻断条件推导，UI 不解析原因文本。异常全部停止只在会话内轻提醒一次，完整正常恢复后重新启用提醒。

时间线日期右侧 [`CaptureStatus`](../src/CaptureStatus.tsx)复用该快照的 appearance/control 与 `EntryRequests`/`entry_action` 控制路径，不另建查询或录音 owner。App 保存完整快照，按 sequence 接受事件/初始读取/显式刷新；[`capture-status`](../src/capture-status.ts)仅映射文案与展示，不从错误文字推断原因。`useCaptureControl`仍在App会话中保存原请求/反馈，时间线切页卸载角色展示不丢待确认ID；真实启停由后续快照裁决。三处录音/暂停/等待/部分/中断都使用entryAppearance与同一个Rabbit，不再保留首页私有睡眠分支；本地桥接请求失败只显示错误，不伪造宿主快照。展示随页面卸载停动画，不测音量。控件不在其它页面显示。

[`entry.m`](../src-tauri/native/entry.m) 在主线程持有一个 NSStatusItem。静态姿势和辅助名称来自同一份快照。点击时记录按钮的屏幕坐标及前台目标，在该屏下展。收起时移出面板，旧屏幕顶部没有触发区。两个窗口只注册一组鼠标监听与一个退出协调入口。Windows 以原生选择事件唤起当前入口，保留托盘右键和通知路径。

宿主将偏好与当前展开来源分开维护。Mac 的 v1 `top` 和 `floating` 分别表示关闭、开启额外的桌面兔子，Windows 沿用原义。位置、模式和截图确认仍由 GUI 串行更新，测试目录位于 `LOPPI_DATA_DIR/gui`。宿主按窗口标签投影快照，每次主动开合、切换或失去锚点都会使旧会话失效。[快捷面板](../src/FloatingWidget.tsx) 只调整本窗口的有效布局。评论自动聚焦依赖本次打开意图、布局就绪和系统键盘确认，失焦或切换后不回抢。评论草稿及初始锚点仅留在当前面板的内存中。

两个平台均由原生手势区分点击和拖动。Mac 累计位移达到 7 pt 后拖动，释放时吸附最近的工作区边缘。Windows 使用系统移动循环。拖动只保存落点，单击只切换紧凑菜单。标记由菜单中的「重点」单独触发。鼠标经过仅影响命中穿透，不发起动作。

入口动作各保留一个稳定 UUID 与原负载；宿主还保留该槽的最后已确认响应，直到新 UUID 替换，避免 WebView 丢失回复后用新修订重建控制请求。保存与暂停槽独立，草稿仅在真实确认后清空。Mac 截图传入 menu 和 float 两个独立窗口的 ID，保留系统菜单栏图标。Core 使用 ScreenCaptureKit 一次排除两窗，以 socket 同 UID 和实际 peer PID 校验排除目标；macOS 13 使用短 SCStream，14+ 使用 SCScreenshotManager。`anchor_ms` 保留触发时刻，CLI 默认为当前时刻且无窗口排除；PNG/OCR/回执仍走原 moments 路径。截图与同步 OCR 在调用栈持有的私有临时目录完成，之后才取得媒体屏障并发布到 screenshots；发布复用 ingestion 清理代次与 clear_ranges 判断计算期间是否发生相交的全部数据清理。临时目录不参与截图孤儿扫描，正常返回由原临时资源所有权释放。

[`Rabbit`](../src/Rabbit.tsx)读取统一v2 atlas，以低频计时播放；96px清单格子由用户确认的双竖耳/趴睡生图素材及派生呼吸/眨眼/回应帧组成，主窗、展开面板和悬浮兔子共用素材与 clip。尺寸由清单定义，不硬编码旧48px裁切；隐藏/减少动态效果停计时，canvas 后备尺寸跟随显示大小与像素比，加载失败显示当前状态的静态素材。I4 方形源图与平台图标分别保存。具体平台的显示效果以实机验收为准。


前端是 React/TypeScript/Vite，Tauri 2 在 macOS 使用 WKWebView、Windows 使用 WebView2；主窗口与透明悬浮窗共用样式 token，产品视觉规则见 [DESIGN.md](DESIGN.md) 与 [`src/tokens.css`](../src/tokens.css)。`src-tauri/tauri.conf.json` 将签名登录项与 CLI 放入 `.app`；本机核心和推理 worker 不应因 GUI 关闭而丢失采集状态。[`build_macos.sh`](../scripts/build_macos.sh) 构建并签名各组件；[`package_macos.sh`](../scripts/package_macos.sh) 生成 `.dmg`、送公证、装订并检查 Gatekeeper。

页面与弹窗共用 [`Controls.tsx`](../src/Controls.tsx) 和 [`controls.css`](../src/controls.css) 中的控件。列表行和播放键用 `SurfaceButton` 保留父布局，主要操作用 `Button`。时间线和人物选择共用 `SearchInput`，清空后焦点回到输入框。表单保留原生输入、选择和键盘行为。原生 `dialog` 负责顶层模态，公共 `Dialog` 管理键盘序列与焦点。人物选择器挂在当前对话框内，按触发位置和窗口尺寸定位，内部列表可单独滚动。页面只持有临时状态，保存、请求去重与回放沿用各自的处理路径。

安装包按锁文件提供模型，不含开发机密钥、`.env` 或真实录音。各平台的签名、公证及安装情况见对应版本的发布附件与验收记录。

## 7. 观察与验收

`unilogs` 将各模块的结构化、脱敏事件写到受限滚动 JSONL；日志不是状态事实，也不包含原音频、正文、截图、向量或密钥。[日志实现](../crates/loppi-core/src/unilogs.rs)。日志查询和诊断读取共享有界文件读取器，与写队列分离。`loppi logs` 可在 Core 退出时直接查本机记录。核心每秒覆盖写入一个 `diagnostics.json`（不 fsync、不作为恢复事实），包含 run/PID、压力模式/转换次数、后台 footprint 峰值、积压秒数下界、带观察时间的容量与物理扫描、WAL 字节数；采集回调只更新固定原子计数，记录回调/丢失帧、ring 高水位、消费/可靠落盘年龄、回调耗时与封块直方图，成功和正常报错退出均发送最终计数（强杀无法补发）；控制事务和 ingestion 锁等待/提交也使用固定桶。诊断不保存音频、正文或凭据。

资源采样默认 1 秒，可显式短测 100–250 ms；进程清单最多每秒更新，生命周期更短的进程仍可能遗漏。按精确 bundle 路径识别本体与 helper，WebView 通过 launchd resource coalition 与已确认 desktop 关联，不能按 WebKit 进程名全算。PID 加出生时间防止重用后拼接曲线；支持旧系统 rusage 回退，缺失能耗为 0 表示不可用。原始 CSV 轮转上限约 320 MiB、诊断流约 96 MiB，分钟报告保留每进程峰值，meta 记录同时采样总量（不是不同时间峰值之和）。进程存活或内存平台并不能替代音频覆盖、可回放和缺口检查。[`measure_macos.sh`](../scripts/measure_macos.sh)、[`report_macos_resources.py`](../scripts/report_macos_resources.py)。隔离录制结束后可用 [`audit_recording_coverage.py`](../scripts/audit_recording_coverage.py) 对显式时间范围分别核对清单／仍保留媒体的缺口与重叠，逐块验证路径和可选解码帧数；一次只解码一块，不能据此推断语音召回或参考音频一致。

说话人质量验收要分别测量匿名分段、已登记者的正确归属和漏认、未登记者的误认，以及录音期间的资源占用。合成夹具能检查选择、撤销和队列行为，无法证明真人识别效果。

资源准入在普通推理边界让位：等待超过 1 秒、策略允许且释放当前空闲驻留后满足峰值预算的另一个模型可促使空闲模型卸载；活动推理不因公平性被中断。无任务、模型未就绪或被压力策略延期的任务不能占住让位权，低内存机器也不会被反复抢占的粗转饿死声纹。

从 0.1.32 升级到 0.1.33 时，所有原本有效的声纹样例继续使用，包括旧版随人工归属自动收录的样例。升级保留既有人工和自动归属，不恢复已撤销的样例。旧版 Core 对新增任务和保留规则的支持不同。需要回退时先停止所有组件，恢复匹配版本的一致数据库与媒体备份，避免让旧版 Core 直接处理新版数据目录。

诊断遵循相同 owner 边界：当前协议的 `Diagnose` 使用 Core 的只读快照与共享日志档案读取器，生成脱敏、有界的临时报表，不新增持久状态或调度入口。构建身份、日志字段、覆盖口径、统一验证和安装门禁见[诊断与开发验证](tech_docs/diagnostics-and-verification.md)。

## 单页首次设置（2026-10-20）

首次 GUI 路由由 Tauri 的 `onboarding.json` 管理（app_config_dir；隔离运行时为 `LOPPI_DATA_DIR/gui`），仅含 schema_version 与 completed，原子受限写入。缺失时以 Core 的 enabled_intent 或双供应商已配置迁移既有用户；损坏显式恢复，不能根据历史空白重置。完成会重新读取 Core 模型、来源、双云和原生权限，保存元数据后进入首页，不写 Start/Resume、登录项或录制计划。CLI 不依赖 GUI 标记。

`SetupGroups` 在设置和首次页面共用模型/来源操作；`refreshContext` 仍是 GUI 观察入口。`CloudKeyInput` 保留未保存草稿在组件内，`setup.ts` 仅在当前 WebView 保存未确认请求 ID。云配置使用既有稳定 ID 与 mutation_receipts，`CloudConfigurationReceipt` 是只读查询；失败回执也记录，不因传输失败自动重复供应商验证。凭据只由 Core 验证并交给系统安全存储。设置页并列显示两个云服务，独立弹窗显式验证并保存；首次引导也只在激活验证按钮时提交，失焦、回车和完成引导均不代为验证。

必要语音模型在启动校验或显式安装后通过 Governor 的 Coarse 预算准入，以现有 AnalysisClient 运行 VAD 和 X-ASR 合成静音加载检查；每次各有 30 秒请求上限，退出回收子进程，不建立业务录音或发云请求。ModelState 提供 checking/downloading/installing/verifying/loading/ready/failed 和分组件错误。CampPlus 独立失败不阻断完成。模型安装按锁定包体和解包文件预算加 2 GiB 录音余量检查磁盘；废弃暂存清理、完整包复用，未完成下载重新开始。

权限刷新不发起授权或试录；显式点击由宿主串行授权。Tap marker 仅表示曾完成前台准备，UI 不将其当作当前永久 TCC 授权。上线证据仍以单页首次设置 PRD 的签名新用户和平台验收为准。

候选分析窗口采用 15 分钟上限与 5 分钟安静等待；持久窗口起点和既有成员范围保留，参数变化不触发历史付费重跑。LLM 输出由 Core 按字段和事件接纳：坏摘要增量保留有效旧值（无旧值则空），坏标题沿用旧值或通用标题，非法时间或同响应同源重叠在写入前拒绝整窗；无效来源或已有事件冲突仍只跳过该事件；不再以完整覆盖、未整理下标、事件数量拒绝整批。未覆盖内容保留为未整理素材，响应遗漏不能删除已有事件。原始JSON重复键在Value转换前拒绝，非法输出复用已有有界重试；终态整理失败不阻塞有效事件的自动精转；存储错误、任务版本、清理墓碑和人工优先级保持原有语义。转录完成统计与空结果回听范围从当前 `transcript_tasks` 派生，前端不维护第二份任务状态。入库目录锁竞争通过 IO 错误类型交给原有轮询，不当作文件故障记录告警。

事件理解与原窗口拟合共用 LLM 请求及发布事务。`named_events.understanding_json` 保存带稳定粗转引用的 topics、key_points、mentioned_objects，summary 保持独立文本列且不设字数硬限制。旧理解随下一窗口输入，引用下标每次重新映射；模型返回结构增量及摘要句子增量；摘要句编号由现有字符串临时派生，数据库仍只存完整文本。Core 默认保留未修改旧条目和摘要句子，事实修订update必须引用当前窗证据；摘要compress可凭目标旧证据合并缩短旧句，不能改事实；输入提供派生长度和900字符写作预算（产品目标800–1000、容差1100），数据层不截断。合并后持久化完整快照，不增加调用或持久状态。Core 检查引用归属、范围、来源和输入快照；人工纠错、边界修改、全部数据清理统一失效摘要/结构，只清原声则保留。没有额外调度任务、全局实体 owner、缓存或 GUI 协议扩展；迁移不回填历史付费任务。详见[事件理解算法](tech_docs/algorithms.md#52-llm-拟合)与[交付契约](prd/prd_0.1.6_event-understanding.md)。

本地粗转自2026-10-25采用固定X-ASR离线INT8（2026-06-03），新包为speech-xasr-v1、旧speech-v1保留；模型准备仍由原Core入口与Governor管理，结果按实际model_version归属，不重写历史。具体权重、20例评测集、五配置效果/成本及采用边界见[本地ASR评测与选型](tech_docs/local-asr-benchmark.md)。

从 0.1.34 开始，Core 的时间线仍保留按真实区间和声源切分的明细，供分布图、详情和搜索使用。主列表以事件 ID、手动范围、现场记录、草稿或实时采集事实为准。事件 ID 表示已成事件，completed_ms 另表用户确认结束的时刻。候选状态按文字与来源判定，不把整理失败传给每个重叠的无文字区间。本地分析完毕且整窗没有可用文字时，未关联事件、没有主动请求的自动候选可就地结清，保留原声及原任务尝试记录。后续证据更新通过输入哈希重新规划。

启动握手共用 30 秒预算，连接成功不等于任务已开始受理。GUI 可复用并发启动的同版 Core，退出和交接仍须确认持锁者释放。普通按需启动可取消。已发起版本交接时沿用同一截止时间收完交接回执并核验新后台，再由退出流程发送显式退出，避免跳过录制意图的落盘。Core 初始化与恢复阶段共享自启动起 25 秒的数据库锁等待期限，恢复完成后还原常态事务与超时。更新与退出立即暂停入口刷新，在主线程收回 Mac 播放输出，更新读完本地包后才冻结 Core 会话。重新连接、更新失败或取消退出时，主窗口只接受新一代的录制观察。退出失败后继续使用仍只观察，原有抽屉可手动重新播放。主窗口以可见页面的读取代次和单次在途请求合并手动、聚焦及有限自动补读，仅补读纯查询。首次绘制、身份核验、激活和首屏数据就绪分别记录。GUI 的 logs/startup.jsonl 仅作本地诊断，独立于 Core 的业务日志，队列满可丢弃，不能用于判断录制是否已开始。

时间线投影中的现场标记只归入相邻所有素材之间的真实空隙；未封块尾部的 mark/comment/screenshot 不吞并既有未整理素材，不扩大声源或录制范围。前端 liveCard 忽略 moment_only 项，标记不能替代活跃音频卡。

事件处理状态只由当前精转计划与任务结果派生；`TimelineItem.audio_coverage` 独立报告缺失音频。Core 在同一只读快照中按事件完整范围与声源读取缺口、缺失语音块和清理墓碑，精确到毫秒求区间并集，返回各声源的缺口段数、时长和原因集合。时间线跨日卡片仍展示整个事件的处理与覆盖信息；详情与列表一致。缺口不会压过完成、空结果、失败或边界裁剪状态；没有可处理任务仍为音频不可用。字段为可选新增投影，无迁移、付费重跑或平行恢复调度；旧客户端忽略未知字段，旧 Core 不返回字段时 GUI 不虚构覆盖结论。

### 人物确认的短事务与后台投影

手动归属默认应用于本场同一说话人。「加入声纹样例」只提交当前单句，写入 `voice_enrollments`。Core 在写事务中核对句段修订与人工绑定，解码、推理和全库评分在共享写锁外执行。发布前再核对候选、绑定和库代次。删除样例会推进库代次，新版产生的过期自动归属先隐藏，再按句重算。升级保留的历史自动归属单独关联，删除最后一份有效样例会撤销该人物的历史自动归属。详见[人工确认与后台计算的事务边界](tech_docs/speaker-identity.md#人工确认与后台计算的事务边界)。

## 0.1.31 运行边界

- [回收](../crates/loppi-core/src/recycling.rs)在维护线程维护有序游标。每片最多 64 行或 50 毫秒。写连接的临时触发器记录最早失效范围，事务失败会一起撤销。读快照先释放，再按导出、整理、精转、声纹、清理和 Store 顺序复验。逻辑失效与待删入同一事务，物理删除回执另记。状态读取只用上次观测。历史盘点遇到已入账且不需修正的文件跳过写事务。全保护尾页核查用已有分析、恢复和留存三个部分索引查空队列，避免每片重复扫描带媒体的历史行。
- [采集进度](../crates/loppi-core/src/capture_health.rs)按来源分别观测，控制层继续拥有意图和退避。原声与缺口仍由现有入库路径确认。[模型检查](../crates/loppi-core/src/model_checks.rs)区分临时资源压力与安装问题。通知沿用持久状态，桌面入口保留定期兜底刷新。
- 队列在发出前复查最新许可，释放写锁后等待网络。用量与任务状态见[云端用量](tech_docs/cloud_usage.md)。详情窗口按命中身份读取，清理后作废旧投影。人物按消费者加载，外部 Agent 字段及游标见[读取契约](tech_docs/agent-context.md)。
- [协议协调](../crates/loppi-protocol/src/lifecycle.rs)负责后台身份、交接和退出屏障。[桌面宿主](../src-tauri/src/lifecycle.rs)串行化退出、核查、继续和更新。阻塞等待在 UI 线程外。可取消退出先暂停入口刷新，核查不拉起进程，继续时只读取状态。强制系统退出单独收尾。macOS 在当前 Tao 委托缺少 applicationShouldTerminate: 时补充用户退出回调。带系统原因的 Quit Apple Event 沿用原生收尾，普通退出异步交给同一协调器。若宿主升级后更换委托类或自行实现该方法，需重新验证此路径。
- [资源调度](../crates/loppi-core/src/resources.rs)在受限状态只为积压至少 10 秒的本地粗转缩短等待。接电、非低电量模式、采集和 VAD 正常、请求及写锁无明显阻塞、磁盘和总量有余时，单纯 Fair 热状态允许间隔 1 秒。内存警告时仅限已驻留且有有效占用读数的语音模型，实测总占用距软限至少 128 MiB 才允许同样的 1 秒间隔。模型重检需要新建进程，已有语音进程或排队的语音任务时延后重检，检查本身永远按冷加载预算申请。首次调度直接取系统快照，避免周期采样前短暂忽略严重压力。其他受限路径仍为 5 秒。重模型互斥、峰值预算和 Critical 停止规则保持不变。
- 音频封块时，若同一回调被分到相邻两块且两次取整导致后一块起点早于前一块终点恰好 1 毫秒，就使用已封块终点。跨回调边界、正向缺口和较大时钟偏移保留原始时间。覆盖率工具不做填补。


## 0.1.34 记录和素材的读取边界

- Core 在一次读取快照中通过 `events::project_timeline` 产生两组互斥的数据。记录由未删除的命名事件、有依据的手动范围或实际现场记录构成。备用的原始范围仅在明确请求时返回。事件结束、转录就绪、队列状态和音频覆盖各自独立，不作为主动保存意图。列表不写库，不迁移或回收历史数据。
- GUI 从同一应答取记录和地图素材，只在本地叠加当次草稿及活动录制尾部。时间线协议的 `items` 永远是记录。月历用相同事件、有效手动范围、现场锚点建立记录日索引，另传可选的纯素材日，前后记录导航只用前者。
- CLI 与 MCP 共用 `context::list`。记录在游标与条数预算前确定，独立现场记录按引用列出，不重复发出承载它的空卡片。显式请求 `include_materials` 时才将原始范围并入 Agent 结果，游标绑定该参数。摘要只读事件。检索、范围详情与文字导出按有效原文或人工修订读取，保留未形成事件的文字。记录日、录音时长、任务状态、费用和清理预览各有独立含义。
- 新增消费入口须明确读取记录、原文还是原始素材，复用相应投影。在 `context/tests.rs` 和 `scripts/smoke_agent_context.py` 核对空日、混合日、显式原声与分页，再以隔离桌面核对展示和地图。外部工具参见 [Agent 契约](tech_docs/agent-context.md)。
