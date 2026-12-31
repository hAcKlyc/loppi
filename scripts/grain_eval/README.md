# Flash 配对回放

在本仓库的独立工作树中执行。A 从迁移前的提交解包。G 复用这一提交的工程文件，覆盖当前工作树的 Core 源码、Core 清单和锁文件。正式结果以合并前的 95bae92 为 A，复现实验时应签出完成本次合并的 dev/0.1.35 提交，避免混入后续业务修改。注入测量代码的临时目录在编译后删除，正式构建没有回放入口。脚本依赖 macOS、系统黑体、Python 3.12、Pillow 13 和本仓库的 Rust 开发环境。

## 默认离线

使用有授权的历史配对集 private 目录，包含 cases、fixtures 和 runs。无需原始音频。不要把私有数据、逐次输出、临时数据库或签名的测试可执行文件加进版本库。样本组成见 [PRD](../../specs/prd/prd_0.1.36_grain-llm-migration.md)，判定规则见 [rubric.md](rubric.md)。

```sh
umask 077
export GRAIN_OUT="$PWD/build/grain-local"
uv run --python 3.12 --with Pillow==13.0.0 scripts/grain_eval/fixtures.py "$AUTHORIZED_PRIVATE" "$GRAIN_OUT/cases"
python3 scripts/grain_eval/build.py 95bae92 A G
python3 scripts/grain_eval/run.py --root "$GRAIN_OUT" --jobs 12
```

构建工具使用本机 Cargo 缓存。先按项目开发指南准备两侧依赖。用新目录做一轮独立实验。离线运行按真实领取路径比较所有主样本和连续回放首窗和两例无需改动对照的输入，后继窗口依赖各自实际发布的上文。执行器用临时数据库重建样本，精转为本地固定稿，截图来自脚本绘制的 PNG。队列的原重试和计量逻辑不变。

## 明确授权后才外发

使用同一个已配置的 Flash 连接。测试程序只从已有配置读取连接引用，由 Core 读取系统托管的凭据。不要把密钥放进脚本或命令行。macOS 需要具备原 Core 凭据访问能力的本地签名身份。

```sh
for arm in A G; do
  codesign --force --timestamp=none --options runtime --identifier app.loppi.core --sign "Developer ID Application" "$GRAIN_OUT/core-$arm"
done
python3 scripts/grain_eval/run.py --root "$GRAIN_OUT" --jobs 12 --allow-paid
python3 scripts/grain_eval/score.py "$GRAIN_OUT"
```

完整运行预计 768 次首次发送（764 次计划请求及两例双侧无需改动对照），另计按需回看后的提交请求和自动重试。运行器仅对明确允许的子进程设置 LOPPI_REAL_UNDERSTANDING_ALLOW=1。可用 `--only e13 e14` 或 `--repeat 1` 选择子集，用 `--structured` 限制为四类工具和连续回放。每个配对内部顺次执行。重启时跳过目录中已有的结果，含失败。队列仍处于等待重试时，脚本把已记录的费用保存为 .partial。若进程在请求发出后、落盘前中断，先核对费用，避免重复发送。切勿并行写相同结果目录。

## 评分

score.py 生成本地 packets.json，用去除组别的随机外观编号展示落库内容。对照 cases 中必保事实、禁止错误和真实输入，人工复核同义表达、明显改义及误判。将复核写入同目录 review.json，键为材料编号，值为对象。空对象表示复核通过，miss 是从 1 开始的遗漏事实序号，errors 为明确语义错误分类，flags 可修正格式误判。只用短分类代码，切勿填入原文。所有未经复核的已交付结果会阻止导出。

```sh
python3 scripts/grain_eval/score.py "$GRAIN_OUT" --export "$GRAIN_OUT/aggregate"
```

observations.csv 按样本、遍次和版本配对。attempts.csv 按窗口与请求展开。同一次尝试（attempt）中的回看和提交分属不同轮（turn），lookup 标记回看，called 标记提交。once 仍指每窗只发一次即成功，正常回看不计入重试。wire、done、first、called、validated、executed、us 均是相对该窗口就绪的微秒数，sent_ms 为用量记录的发出时刻。连续回放的任务级时长按窗口求和，工具阶段总数应从逐尝试表读取。metrics.json 按场景汇总，时延只取两侧均成功的对。金额按固定空闲价格估算，成本包括失败与自动重试。发布报告前核对样本数、哈希、窗口数、费用和脱敏字段。
