# 详情、人物与 Agent 读取复测

在 macOS 图形会话的仓库根目录运行。使用项目指定的 Node、Python、Swift 和已配置原生依赖的 Rust 环境。先执行 `npm ci` 并构建当前版本的 release Core。以下脚本只向临时目录写入合成素材。计时完成后保留标准输出以复核构建、原始采样、失败数和分位数。正式对比应在同一机器上串行运行，记录系统版本、电源和并发负载。

```sh
cargo build --locked --release -p loppi-core
python3 scripts/measure_detail_webview.py --core target/release/loppi-core >target/r08-webview.log
python3 scripts/measure_read_windows.py --core target/release/loppi-core >target/r09-ipc.log
cargo test --locked --release -p loppi-core list_history_scale -- --ignored --nocapture >target/r10-history.log
```

每组先预热 5 次，再计 200 次。P95 取升序第 190 项。两份 Python 脚本可用 `--samples 3` 检查环境，短跑结果仅用于诊断。脚本使用临时数据目录和 `serve --on-demand`，确认未启用采集且生命周期禁止采集，再写入合成库。业务进程运行时不直接写库。

## R08 详情可读时间

3 小时的命名事件内放置 1,800 句、每句 6 秒，麦克风与电脑声音交替。真实 WKWebView 加载生产模式 React、样式和 DetailDrawer。测试使用不接收鼠标的半透明非激活面板，让 WebKit 持续提交帧。每轮交替点击普通打开和末尾前 5 秒，关闭并重新挂载详情。首个动画帧须同时满足目标 ID、正文、非零高度、与滚动视口相交，尾部还须命中高亮。只计 `event_detail` 与 `detail_window` 两类详情请求。普通打开 P95 不超过 500 毫秒，末尾定位不超过 1 秒，每次不超过两次详情读取。

测试宿主通过 WKScriptMessageHandler、标准输入输出和真实本机 socket 转发只读请求。测量包括前端调用、Core 查询与页面布局，未包含签名 Tauri 应用外壳及窗口启动。首帧依据浏览器可见布局判断，未测量物理屏幕刷新。

## R09 人物列表

100 人对应 25,000 条有效绑定，200 人对应 50,000 条。每次先读取不同投影，驱逐连接上的单页缓存，再连续读取两次人物列表，区分未命中和热读。计时包括本机 IPC 请求和响应解码。比较每次结果与初始完整列表是否一致，并记录执行计划。每组未命中 P95 不超过 500 毫秒，零超时。

## R10 长范围列表

见 [Agent Context 的验证说明](agent-context.md#验证)。1、7、30 天各测 limit=1 首屏。另记录从第一页到所有游标结束的完整时间，并比较与大页参考结果的条目、顺序和完整范围统计。30 天首屏 P95 不超过 500 毫秒。

## 行为回归

```sh
node --test scripts/test_detail_*.mjs scripts/test_people_reads.mjs scripts/test_recorded_date_navigation.mjs scripts/test_speaker_picker.mjs
cargo test --locked -p loppi-core -- events::detail::tests context::tests knowledge::tests::person_directory_index knowledge::tests::search_ reads::tests
```

重点覆盖挂起定位期间的三轮刷新、双向翻页、同刻多源、部分覆盖、重叠手动精转、跨日长句、改名修订冲突、无消费者 600 秒、清理后迟到响应、跨片事件和 23/25 小时日。

## 搜索的长历史回归

用 `cargo test --release --locked -p loppi-core storage::tests::history_scale_benchmark -- --exact --ignored --nocapture` 核对百万块、16 万余条全文命中和 4,000 条更新的精转。对照时间窄窗与全范围、短词和高频短语、无命中，保留结果顺序、执行计划及耗时。默认池仍执行 3 秒上限。失败样本计入验收。

高频词使用非关联的 FTS5 行号集合。整型行号前的一元加号用于避免由 FTS 驱动回表排序，便于沿时间索引提前结束。命中集合会占用临时空间，按真实命中数单独观测。仅在可见性、粗精去重和分页确定后读取定位所需的拥有者。执行 `cargo test --locked -p loppi-core frequent_phrase_pages` 验证统计变更前后的顺序和边界。
