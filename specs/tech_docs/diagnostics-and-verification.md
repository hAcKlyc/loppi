# 诊断与开发验证

## 状态与所有权

Core 仍是唯一业务状态 owner。`loppi diagnose` 通过当前版本配套协议的只读请求，使用 `reads::Pool` 的 3 秒查询快照。SQL 只选择 ID、状态、时间、数量、模型/策略标识和错误码，之后释放快照再读取轮转日志；两者有不同观察时间，报告不承诺跨文件原子快照。它不复制数据库、录音、文字、标题、截图、供应商正文或凭据，也不提交后台任务。

报告是临时投影，不参与调度、重试或 UI 状态裁决。无需维护新的状态库、日志服务器或故障恢复框架。`loppi diagnose` 在 Core 未运行时直接返回错误。`loppi logs` 可直接读取当前数据目录的保留日志，Core 等业务服务保持原状态。协议版本不匹配时应使用与安装包配套的 CLI。

## 0.1.31 声源与模型验证

`microphone_progress` 与 `system_progress` 分别返回当前阶段、最近日志封存时间、当前会话数据库确认时间和清醒应录期间无进展的毫秒数。`callback_frames` 包含拒收帧。`accepted_frames` 只包括通过格式和时钟检查且已进入组装器的输入。`saved_until_ms` 对应已发布的非准备态块，包含有效数字静音。`confirmed_until_ms` 指当前会话入库事务确认的位置，不能用启动初值、上一会话或另一来源代替。最后保存的时间点仍需结合历史缺口判读。

采集诊断增加 `first_lost_frame`、`pcm_bytes`、`descriptor_bytes` 和 `capacity_ms`。首个拒收位置从 0 计，按原始输入帧计数。容量按配置的采样格式计算，短回调还受描述符数量约束。封存队列和入库日志的上限独立。`waiting_resources` 表示模型等待资源并自动重试，缺失和校验失败单列。

仅使用合成数据进行以下回归。真实权限、物理设备恢复、睡眠唤醒和桌面通知展示需在对应平台另验。

```sh
cargo test -p loppi-core --locked -- capture_health:: notices:: source_process:: record:: model_checks:: bundled_model capture:: retry_gaps ingestion:: diagnostics::
cargo test -p loppi-desktop --lib --locked -- entry::tests::
node --test scripts/test_capture_status.mjs scripts/test_onboarding.mjs
```

## 使用

```sh
# 本组件编译身份；不会打开 UI、模型或服务
./target/debug/loppi build-info
./target/debug/loppi-core --build-info
./target/debug/loppi-worker --build-info
./target/debug/loppi-desktop --build-info

# 毫秒 UTC，左闭右开，最多七天；通常按当地一天换算边界
loppi diagnose --from-ms 1792339200000 --to-ms 1792425600000 --output report.json
loppi diagnose --from-ms 1792339200000 --to-ms 1792425600000 --event-id <uuid>
loppi diagnose --from-ms 1792339200000 --to-ms 1792425600000 --job-id <uuid>
loppi logs --from-ms 1792339200000 --to-ms 1792425600000 --capture-span-id <uuid>
```

`--output` 创建 0600 新文件，拒绝覆盖已有目标；不指定时打印 JSON。报告仍有时间、稳定内部 ID 与技术元数据，分享前按受众检查。工具不自动上传。

- `core_build` 来自服务进程编译时身份，`cli_build` 来自当前 CLI。不能拿磁盘新二进制的身份替代旧运行进程。GUI 的 `build_info` command 和 `gui.opened` 日志报告 GUI 自己的身份；worker 支持无模型启动的 `--build-info`。它们并不冒充“诊断时所有进程都已匹配”。
- `cloud_tasks` 按事件通过 candidate links / ASR refs 解析关联物理任务，再与时间、job 条件取交集。失败/待处理优先，最多 1000 条；`cloud_summary` 聚合整个筛选结果。历史关联可保留，不等于当前任务仍可发布。
- `window_local_jobs` 是时间窗内未完成 VAD / 粗转任务；传 job 时也可查已完成任务。每阶段最多 1000 条。`window_local_processing`、`window_capture_coverage` 始终覆盖整个时间窗，不随事件 ID 缩小，避免把某个事件的状态冒充设备总体健康。
- 覆盖按每来源区间并集合并，不能把重叠块重复累计。录制 session 声明区间、封块清单覆盖与仍保留媒体覆盖分开；session 的存在不证明其整个区间采样成功。每来源块/缺口最多各 100,000 行，超过时明确标记下界。尚未封块的活动尾部、空闲、已清理数据及未知时间均可能落入 uncovered，**不能据此直接算漏录率或语音召回**。保留媒体也未在此解码验证；需要音频完整性用 `audit_recording_coverage.py --decode`。
- `window_usage` 按实际调用时刻统计 requests、accepted、已知 token/音频/费用和 incomplete；未知不视为零，不能按音频事件时间归账。
- 队列年龄基于当前未结束任务的创建时间；完成 elapsed 包括排队。云任务 failed_attempts 只在失败时递增，正常轮询不计入；completed_after_failure 统计当前计数仍大于零且已完成的任务。手动重试或迁移重置过的更早失败不可凭该字段还原，需结合保留日志。VAD 的 attempt_counter 是领取次数，coarse 的 attempt_counter 是失败次数，不能混用。
- `logs.retained_from_ms/to_ms` 是当前轮转文件可解析记录的最早/最晚时间，不保证其中没有丢失。`malformed_lines`、`truncated` 和 `logs_available` 分别表示坏行、返回记录截断、日志不可用。最多返回 500 条，但 `matched` 和最多 128 类 `failure_counts` 统计全部匹配记录；分类超限单独标记。事件过滤可联查报告中列出的云任务日志；任务列表截断时事件日志依赖展开也不完整。
- 日志的时间是故障发生时刻，DB 的筛选是任务音频时间范围，历史音频延后处理可能需要扩大日志查询时间窗。VAD 失败的 `context.start_ms/end_ms` 保留领取时的原音频范围，即使该块不在故障发生窗口的 DB 查询结果中，仍可定位处理对象。

## 已保存 ASR 结果的离线发布回放

`diagnostic_tests::replay_oct21_asr_publication` 为显式 ignored 的私有回归：`LOPPI_TEST_DB` 指向 SQLite backup 冻结库，`LOPPI_ASR_RESPONSES` 指向原请求响应目录。测试只在临时数据库副本调用生产解析/映射/发布和迁移，核对 18 个请求、779 个句段、重复发布、事件状态及暂停缺口；不启动采集、不调用云端。私有正文不进入仓库，默认 CI 使用合成回归。调查与安装边界见 [10/21 精转发布失败调查](../research/2026-10-22-asr-publication-failures.md)。

历史日志中的 `provider_unmapped_timing_audio_coverage` 表示旧版以当前原声留存过滤云端文字。当前已删除该过滤；文字可用、原声回放、声纹质量分别核对，不能据声纹不可用推断精转失败。查询远端原 ID 与离线发布是不同操作；普通队列重试遇到远端不存在仍可能重传，不能标成 query-only。

## 日志写法

继续使用已有 `LogEvent`/`LogWorker`。字段为固定代码、UUID 或数值；禁止 `error.to_string()`、转录、请求/响应正文或路径直接进入事件。未知错误降为固定分类。`LogContext` 用 typed 字段，不能用任意 JSON map 加料。

- `speech.vad_complete` 在日志线程汇总为 `vad_completed_summary`（按来源计数，按时冲刷）。故障事件仍逐条保存。汇总不绑定单个 job/session，不据此反推某个 block 已完成。
- `speech.coarse_complete/coarse_failed` 只代表真实本地粗转阶段（当前X-ASR，历史SenseVoice）；清理或重复发布使结果未落库时记录 `coarse_not_published`，不冒充完成或故障；旧版本同名事件曾代表 VAD，分析旧日志须按构建版本和结果model_version区分。`context.count` 为该粗转任务真实的 16 kHz 样本数，便于定位极短尾段；具体权重及采用依据见[ASR评测与选型](local-asr-benchmark.md)。
- IPC 读取超时/断连/超限、无效 JSON、执行异常和写回故障分别使用 `ipc_*` 固定错误码；已解析请求保留原 request/correlation ID，不输出原始异常/请求正文。
- 声纹资源延期为 info，质量不合格或原声不可用只影响当前声纹观察。
- 云响应读超时为 `provider_read_timeout`，其它读异常仍为 `provider_read_failed`；两者沿用原队列退避与查询已提交 ID 的规则。
- 云任务记录 provider、音频范围、尝试次数、单次处理耗时；不完整输出保留固定 finish_reason 分类，JSON 解析失败带行/列和字节数，不保存原输出。`fit_published` 的事件数写 `context.count`，不再冒充 duration_ms。
- 采集失败保留原生阶段/整数错误、来源和已确认帧数；SCK discovery 错误与空显示器列表现在带 native 整数（后者为 -3815），不再只剩 stage 2；时钟保护同时记录 `clock_delta_ms`（观察/硬件时钟减映射时钟），另记录主显示器当时是否休眠。后者只是 [CGDisplayIsAsleep](https://developer.apple.com/documentation/coregraphics/cgdisplayisasleep(_:)) 的只读观察，不等于机器睡眠、不解释全部失败因果，也不控制是否录制。
- 无需给所有成功高频事件逐条打日志；任务完成事实已有数据库。失败去重不跨 job 吞记录，以免下一次调查失去关联。

本地日志使用 `logs/loppi.jsonl` 和四个编号归档，各最多 4 MiB。设置中的「打开日志目录」定位本机记录。读取器隔离坏行与不可读归档，轮转中观察到的结果标为可能不完整。日志工作线程先恢复写入再报告丢弃或写入不可用期间错过的记录。常规状态轮询和不改变状态的 ASR 查询不逐次写入成功日志。慢请求、首次失败、失败原因变化以及最终恢复仍可用于排查。

## 一个验证入口

```sh
npm ci
npm run verify
# 等价；可保存可机器读取的结果
python3 scripts/verify.py --report build/verification.json
# 调试时按变更选择，最终 PR 跑 all
python3 scripts/verify.py --suite static
python3 scripts/verify.py --suite test
python3 scripts/verify.py --suite smoke
```

macOS、Node 24、当前稳定 Rust、Xcode 26.0.1 或更新版本（含 macOS 26 SDK）是前提；发行工具链保持该 SDK 基线，Audio Tap 通过公开的 14.2 API 动态解析，部署最低版本仍为 macOS 13。GitHub Actions 采用相同入口与 [macos-15 runner](https://github.com/actions/runner-images/blob/main/images/macos/macos-15-arm64-Readme.md)。CI 通过 `DEVELOPER_DIR` 选择 runner 已安装的 Xcode 26.0.1，避免默认 Xcode 16.4 头文件缺字段。测试依赖由 package-lock/Cargo.lock 固定，React 交互测试不再依赖开发者 `/tmp` 下手动安装的 jsdom。

历史问题已在 0.1.4 修复：手动模型入口改名为 `scripts/smoke_model_preparation.py`，不再被普通 unittest discovery 导入。下方保留修复记录；当前默认入口以 `scripts/verify.py` / `verify_windows.py` 实际结果为准。

默认门禁包含前端静态检查、Rust workspace check/test、Node 逻辑/React 交互、Python 资源测试、真实 native entry policy、全工作区构建、四组件身份校验、隔离 Core 和诊断导出烟测。macOS 和 Windows 都在并行 Rust 测试结束后单独执行长场景声纹限时测试。默认验证使用合成数据，私有样本测试需手动启用。脚本及 CI 报告明列未覆盖项。

默认门禁复用生产函数的合成最小回归，避免复制一份“模拟处理器”：

| 真实故障结构 | 默认回归 |
| --- | --- |
| VAD 尾段/旧失败块、保留卡住、历史覆盖空洞 | `coarse::tests`、`tests::upgraded*` / retention tests（Rust suite） |
| ASR 跨长静音接缝、真实采集缺口 | `events::tests::asr_windows_cut_long_silence_but_keep_short_pauses_and_real_origins`、`persisted_request_clock_owns_text_while_voice_requires_actual_audio` |
| 暂停意图早于最终封块、迟到/清理分片与旧数据 | `ingestion::tests::confirmed_final_audio_shortens_only_its_session_intent_gaps`、`intent_gap_correction_survives_cleanup_split_and_late_upgrade_journal`、`intent_gap_open_after_confirmed_tail_and_old_gap_migration_are_idempotent` |
| observation 越出 candidate、无效输出无限重试 | `fit_input_intersects_crossing_observations_without_retiming_evidence`、`invalid_fit_output_retries_are_bounded_and_keep_task_identity` |
| 失败日志泄漏正文、查询漏报/错误归因 | `unilogs::tests`、`diagnostic_report::tests`、`cloud::tests::malformed_output_preserves_only_numeric_parser_context`、`scripts/smoke_diagnostics.py` |

真实模型的独立端到端检查需要显式准备公开 WAV、ffmpeg 和已有模型：

```sh
python3 scripts/verify_ingestion_quality.py \
  --core "$PWD/target/debug/loppi-core" --cli "$PWD/target/debug/loppi" \
  --models /private/path/models --wav /private/path/public-speech.wav \
  --output /private/path/ingestion-report.json
```

三种生命周期（正常、迟到封块、异常退出恢复）运行同一生产解码/保留/粗转链，不启用云服务。真实私有失败块回放及查询历史远端请求仍遵循[本机处理验证](local-processing-verification.md)，不能放进默认 CI。浏览器视觉、权限、关屏、睡眠、设备切换及签名安装属于单独发布验收，不因 CI 绿灯自动算通过。

## 构建与迭代流程

每个任务从当前 dev 建独立分支/工作树；一个开发 agent 写一份改动，review agent 只读。PR 写清代码提交、检查证据和实际安装版本，避免“已 merge”被当作“本机已运行”。

`scripts/build_macos.sh` 为 Cargo/Tauri 注入同一个 `LOPPI_BUILD_EPOCH`，读取四个最终二进制的编译身份，任何混合构建直接失败。清单写入 bundle `Contents/Resources/build-info.json` 后再签名。版本包含 SHA、dirty、构建秒、协议版本；dirty 是编译时的工作树状态，不证明构建内容可由 SHA 单独复现。

沿用运行中 build bundle 禁止覆盖的保护。验证只使用隔离数据目录；日常录制运行 `/Applications/loppi.app`。发布仍须整包停止/替换/重新启动并确认运行身份；本 PR 不安装、不重启现有客户端。

LLM 返回 evidence IDs 后让 Core 导出时间看似更简单，但 coarse observation 可覆盖同一段内多个主题，只选择整段 ID 会丢失片段内部毫秒切分；要保留精度仍需额外边界协议。当前继续使用毫秒边界，但发布按字段/事件独立接纳；覆盖和未整理下标不再作为整批准入条件，有限重试只针对整份输出无法解析等任务级失败。

2026-10-22 的 0.1.4 打包检查将上述手动模型入口重命名为 `scripts/smoke_model_preparation.py`，避免普通 unittest discovery 导入需要显式模型目录的脚本。它仍是单独运行的模型烟测，不加入默认离线门禁。

## 2026-10-23 整理结果局部接纳

`invalid_fit_boundary_unorganized/uncovered_speech` 是旧版覆盖协议错误，当前不再产生。旧失败不会自动重跑，但不再阻塞有效事件的自动精转。`malformed_entries_and_metadata_preserve_independent_fields_and_slots`、`omitted_speech_and_any_unorganized_metadata_do_not_reject_useful_events` 验证字段隔离与底层素材保留；`invalid_top_level_and_storage_errors_remain_real_failures` 区分模型字段异常与真正存储失败。

显式 ignored 测试 `snapshot_partial_fit_publication_oct23` 在 `LOPPI_TEST_DB` 的临时副本调用生产发布与规划函数，验证当天两个失败窗口、原声/粗转/精转原文数量和已有付费请求身份。不调用云服务、不写活跃数据库。原供应商响应没有保存，使用合成异常响应，不能声称重放了原模型输出。

## 极短输入与终态失败隔离

合成 X-ASR 输入不含用户音频，使用已经准备的模型目录：

```sh
python3 scripts/smoke_recognizer.py --worker target/debug/loppi-worker --models /path/to/speech-xasr-v1
```

一次 worker 连续处理 0、1、32、1056、2080、3200、16000 样本及短/长交替；另验证初始化和已加载状态的真实父进程退出。Rust 子进程回归验证 watchdog 不调用 atexit。默认门禁的 native capture errors 用受控 SCK discovery 回调验证 NSError/无来源传播，不获取权限或启动采集。

`diagnostic_tests::snapshot_local_failures_do_not_block_event_asr` 需要冻结 `LOPPI_TEST_DB`、逗号分隔的 `LOPPI_TEST_EVENTS` 和只读媒体根 `LOPPI_TEST_MEDIA`。它仅在临时副本运行生产 planner，断言生成的输入非空、媒体存在、重复规划幂等，原有音频/本地失败/文字/云任务所有列不变；不会启动云端队列或发送音频。实际证据见 [10/27 调查与修复](../research/2026-10-28-local-failure-isolation.md)。


## 0.1.13 两机可靠性诊断与验收

Core 在建立日志线程前生成唯一 run_id；LogWorker/UniLogs 共用它，started 只保留带构建身份的一条。resources 模式变化与公开 IOKit 睡眠/完成唤醒写脱敏事件，diagnostics.json 保留当前 power 事实。采集失败事件增加当前容量阈值/可用磁盘、丢帧和排队时长；替换快照不会替代这些故障历史。声纹 backlog 同时包含观察和入库待办的有界下界；oldest_voice_ms 是所抽待办的原音频年龄，voice_last_success_ms 是 ready 观察的最近成功时刻，voice_deferred_reason 表示当前资源准入条件，不冒充故障发生时原因。音质拒绝记录当前解码片段的 RMS 百万分值、削波 ppm 和样本数，不含音频或人物信息。

HTTP 402 与已确认的 401 凭据拒绝在既有 cloud_queues.blocked_reason 表达账号阻塞，独立于用户 paused/configured；明确继续、有效目标的手动重试、成功保存已验证的新配置才解除。账户恢复后自动重排仍当前的账号阻塞失败项，新内容在规划与领取中保持优先，旧任务按剩余处理机会执行。供应商重试由既有 cloud_tasks.retry_failures 保留预算，凭据等待不消耗；网络失败最多 8 次，整份整理输出无效最多 3 次，显式重试重置预算且保留原付费请求身份。LLM 使用有界 SSE 流，忽略思考正文，收到完整终止和结束原因后才进入原发布流程；队列中的 LLM 单次尝试有 15 分钟总预算、60 秒网络超时和 32 MB 的 SSE 传输总量上限。每个数据帧最多 8 MB，拼接的正文、工具 ID、名称和参数合计最多 8 MB。传输量包含思考片段和重复的协议字段。超限时拒绝发布，若未收到用量则按未知记录。故障日志区分 headers/body 阶段与耗时。普通 status/app_opened 客户端在写回时主动断开只记 request_cancelled info；其它执行和写回故障仍保留。

离线 runner 显式传 LOPPI_TEST_PARENT_PID 并使用独立 LOPPI_DATA_DIR，Core 用 kqueue 绑定运行者生命周期；该模式禁止读取/写入 Keychain 与访问正式供应商端点。正式 Login 没有此环境，不改变后台驻留。默认 verify 设置此绑定；手动 runner 同样绑定自身。真实模型和录制验收使用合成数据/隔离副本，付费历史回放仍不自动运行。

前端回归包含真实 App 的同日在途合并、变更时立即失效及串行新快照；原生输出的会话/epoch、旧关闭与取消，以及原有连续播放清理/边界回归。原生 AVAudioPlayer 硬件时钟验证只使用合成静音，不录音、不调用云；无声音设备环境不能据此声称完成真实设备验收。电源消息注入验证 CanSleep/WillSleep 立即确认、不阻止系统休眠、早期 Wake 不恢复、完成 Wake 才恢复。

冻结库的读取基准只复制数据库并移除凭据引用/停用云队列；报告存摘要哈希、数量、时延和构建身份，禁止写出记录正文。范围与最终证据见本轮 devplan 与两机问题合集。


## 资源观测与精转排查

长时资源观测可运行 `zsh scripts/measure_macos.sh 600 /tmp/loppi-process-usage.csv /Applications/loppi.app new /tmp/loppi-resource-report.html`。脚本每分钟记录安装版核心、worker 与界面的实际可执行路径/PID、CPU 累计时间、物理内存足迹、常驻内存、磁盘 IO 和进程能耗计数；允许短暂重叠的 worker，并在重启或进程缺席时留下可追溯样本。报告每 15 次采样自动更新一次，同时生成同名 `.html.json` 摘要；`LOPPI_REPORT_EVERY` 可调整频率。意外停止后以 `resume` 代替 `new` 续写同一个 CSV，先校验表头，不覆盖原曲线。也可用 `python3 scripts/report_macos_resources.py <一个或多个 CSV> --output /tmp/loppi-resource-report.html --summary /tmp/loppi-resource-report.json` 合并重叠采样。报告按 PID 分段显示内存和单核 CPU 曲线、峰值、P95、末值与超过 150 秒的采样空档；空档内的峰值未知。进程能耗计数只能用于同机趋势，不能替代整机电池续航实测。录音覆盖、可回放性与来源缺口仍须以核心状态和媒体清单单独核对。

CLI 的 `transcribe-range` 返回 `range_id` 和 `tasks`；每条任务有可用于 `cloud retry` 的真实 `id`、`source`、起止时间和当前 `state`。双路或长范围可能产生多条任务；无可用原声会返回 `range_no_audio`，不会留下空的精转范围。

精转文字优先保留完整内容与供应商时间：时间能映射到原请求且当前归属有效，就保存文字，允许偶发长静默跨度；VAD、当前原声留存和声纹质量不再导致整段文字丢失。声纹和回放各自检查真实原声。最新修复、证据与安装状态见 [精转失败调查](../research/2026-10-22-asr-publication-failures.md)。

已有事件可以在详情的「音频信息」中重新精转；命令行可运行 `loppi event retranscribe <event-id> <revision>`。新任务按当前云端适配器处理整场可用原声，原有人工修正只在可确认的同一时段自动恢复，其余进入待核对。

### macOS 完成唤醒通知遗漏（2026-11-05）

`native/resources.m` 在既有 `loppi_power_snapshot` 内核对两项只读证据：`kern.wake_abs_time` 晚于本轮 WillSleep 的 `mach_absolute_time()`，且 `State:/IOKit/SystemPowerCapabilities` 是包含 CPU=1、Video=2、Audio=4 的非负整数。前者防止尚未睡眠时旧能力误恢复，后者排除 CPU/网络已运行的 DarkWake。状态查询不持有通知锁；回写必须匹配查询前 generation。恢复递增原 generation，仍由既有采集监督执行，不清除手动暂停、计划停止或容量保护。正常完成唤醒与补偿重复到达时不重复递增。

状态键是 OS 实现约定，不是公共稳定 schema；缺失、类型不符或读取失败保持睡眠，仍等待原通知。源依据：[Apple PowerManagement PMConnection.m](https://github.com/apple-oss-distributions/PowerManagement/blob/main/pmconfigd/PMConnection.m) 的 `SYSTEM_WILL_SLEEP` / `SYSTEM_DID_WAKE` 与 `setSystemSleepStateTracking`，[XNU IOPMrootDomain.cpp](https://github.com/apple-oss-distributions/xnu/blob/main/iokit/Kernel/IOPMrootDomain.cpp) 的 `gIOLastWakeAbsTime`。不调用私有链接符号、不创建电源 assertion。

`test_native_power.m` 替换 OS 读取边界，直接执行生产回调/快照，覆盖遗漏通知、极短睡眠、DarkWake、上一轮能力、读取失败、重复通知及查询期间再次睡眠。自动模拟不等于真实合盖验收；发布前需同一构建验证合盖/开盖自动落盘、DarkWake 不新增采集以及手动/计划/容量暂停不误恢复。

诊断报告的 `logs_available` 表示保留文件可读。在线报告和本机 `diagnostics.json` 的 `log_writer_healthy` 表示当前 Core 的日志写入状态，初始化期间为 `null`。归档仍可读时，此字段也能显示当前写入受阻。

## 0.1.31 隔离验收

只在隔离目录和专用设备采集。记录版本、SHA、构建身份、系统和供电条件，禁止写入内容和凭据。下列工具的结果需与 [RFC §5](../prd/tech_rfc_0.1.31_stability-performance.md) 的采样、故障矩阵和平台要求共同判断。

- 使用 `cargo test -p loppi-core --release --locked recycling::tests::recycling_scale -- --exact --ignored --nocapture` 检查保护前缀、末项解锁及全保护。用 `python3 scripts/verify_recycling.py target/release/loppi-core` 检查满额 IPC 和账目，加 `--files` 创建真实 5 秒合成 Opus 文件。每个临时库约需 1.2 GB，默认各做三轮，每轮检查完整 60 秒，发布测量期间不要同时编译。
- 用同一 LOPPI_BUILD_EPOCH 构建 Core 与协议示例 gui_lifecycle，运行 `python3 scripts/test_upgrade_lifecycle.py`。并发、就绪后断连、已停止、回执丢失和模拟交接与实际升级分开记录。桌面事件测试衡量合成消息至 DOM，原生点击和可见帧需另测。
- 用 `clang scripts/macos_rusage.c -o target/loppi-rusage` 生成采样器。对已经进入相应工况的测试安装包运行 `python3 scripts/verify_residency.py --app "$APP" --scenario hidden --condition "$RIG"`，重定向到单轮 JSON。工况为 disabled、silence、meeting、playback、hidden。RIG 记录同一测试机、供电和热状态，另附电池和温度读数。按原版/候选、候选/原版、原版/候选交错运行，再用 `--compare` 按时间顺序传入各轮文件。以中断唤醒数作为主计数，包唤醒单列。进程归属不完整、进程变更、采样缺口或构建未固定时不得签收。仅用 `--core` 时在临时目录启动查询进程做归因，无法签收整机表现。
- 使用 `python3 scripts/verify_coverage.py --synthetic-hours 8` 复核算法，真实验收须传入预先登记计划与现场核验区间构成的 JSON。按毫秒左闭右开，各来源保留应录、确认、已知缺口和未知时间。与产品 health_7d 分开。长稳还须附空闲段物理足迹、句柄、线程、WAL 检查点、退出与故障恢复时间线。

### 0.1.31 Apple Silicon 短时集成复测

在独立验收工作树下运行。各夹具使用生成的输入与临时目录。设备权限、系统通知到达、服务商协议和签名安装另行验收。

- S2 可用 `python3 -B scripts/verify_continuous_recycling.py "$CORE"` 检查双路合成 Opus 经 Journal 入库及清理。默认 30 分钟。短跑只验证夹具能否运转。
- S3 先完成 macOS debug 和开发包构建。执行 `python3 -B scripts/verify_synthetic_capture.py build --optimized-hash`，再把构建参数换成 `pressure`、`resident`、`episode`、`heal`、`voice` 或 `warning` 分别测量。使用 `python3 -B scripts/verify_synthetic_capture_coverage.py new-window --seconds 180` 复查预登记短窗。单路故障注入先用 `build-faults`，再用 `cycles`、`delays`。不触碰现场声音，保留实钟与生产处理链。具体命令和证据见[短时记录](../research/2026-12-27-0.1.31-mac-integration.md)。
- S4 从 `cargo test --locked -p loppi-core --no-run` 的输出取本次测试可执行文件，传给 `python3 -B scripts/verify_queue_integration.py --broker "$TEST_BIN"`。另加 `--ipc-only` 单测 IPC。使用测试用户界面桥接与本地传输，不能据此确认外部计费。

## Grain 回归与模型对照

用 `cargo test --locked -p loppi-core cloud::` 运行含真实 Grain 的离线用例。检查工具名、分片、重复键、未提交和中断，也要确认预览、超时与用量。业务成功以目标发布记录为准。只收到中间查询结果时即使达到上限也不能发布。

多轮回归在测试中临时注册查询工具。验证不配上限时原生停止、配置上限时没有额外请求、同轮两个查询只计一轮及逐轮回填。可在明确授权后，用已签名的评测二进制运行 `LOPPI_REAL_UNDERSTANDING_ALLOW=1 <core-G> live_dependent_queries_and_native_submit --ignored --nocapture`。真实付费探针只用随机值，要求连续两次依赖查询后提交第二次结果，预期三次发送、三次用量回调。

迁移对照见[离线准备与显式付费回放](../../scripts/grain_eval/README.md)。用相同业务输入比较两侧首发与最终有效交付。旧版无工具调用率，不能把两组格式合格率相减当成工具选择率。
