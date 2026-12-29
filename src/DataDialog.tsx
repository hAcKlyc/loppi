import { save } from "@tauri-apps/plugin-dialog";
import { useLayoutEffect, useRef, useState } from "react";
import {
	type CleanupPreview,
	core,
	dayBounds,
	queueCleanup,
	type Sources,
	userError,
} from "./api";
import {
	Button,
	ChoiceInput,
	DisclosureSummary,
	Modal,
	Select,
	TextInput,
} from "./Controls";
import {
	type CleanupObserver,
	type CleanupSelection,
	completeImpact,
	type DataEntry,
	dateInput,
	differences,
	eventOutcome,
	identityEffect,
	invalid,
	type Mode,
	mainEffect,
	modeName,
	momentSummary,
	type Review,
	rangeText,
	readRange,
	retryReason,
	type Scope,
	sourceName,
	summary,
} from "./cleanup-review";
import { draftCleanupCount } from "./detail-drafts";
import "./data-dialog.css";

function ReviewDetails({ p }: { p: Review }) {
	const all = p.mode === "all_data";
	const i = p.impact;
	const activeJobs = [
		[i.coarse_jobs, "项本地识别"],
		[p.asr_tasks_awaiting_upload, "项待上传精转"],
		[p.voice_extractions_awaiting_audio, "项声纹提取"],
		[i.cloud_jobs - p.asr_tasks_awaiting_upload, "项其他云端任务"],
	] as const;
	const tasks = activeJobs
		.filter(([count]) => count > 0)
		.map(([count, text]) => `${count} ${text}`)
		.join("、");
	const other =
		p.sources === "microphone"
			? "电脑原声"
			: p.sources === "system"
				? "麦克风原声"
				: "";
	const spoken = p.coarse_segments + p.precise_segments;
	const labels = i.events.reduce((n, e) => n + e.labels.length, 0);
	const summaries = i.events.filter((e) => e.summary_invalidated).length;
	return (
		<>
			<section className="data-breakdown">
				<h3>将移除</h3>
				{!!p.audio_blocks && (
					<p>
						所选时段的原声 · 涉及 {p.audio_blocks} 个原文件，合计{" "}
						{(p.audio_bytes / 1048576).toFixed(1)} MB，实际释放空间可能更少。
					</p>
				)}
				{all && (
					<>
						{!!p.moment_count && (
							<p>{momentSummary(p)}，按时间清理，不分声源。</p>
						)}
						{!!(
							spoken +
							i.corrections +
							i.speaker_bindings +
							p.voice_samples
						) && (
							<p>
								{[
									spoken && `${spoken} 句转写（相交即整句移除）`,
									i.corrections && `${i.corrections} 条修正`,
									i.speaker_bindings && `${i.speaker_bindings} 个说话人绑定`,
									p.voice_samples && `${p.voice_samples} 个声纹样例`,
								]
									.filter(Boolean)
									.join("、")}
							</p>
						)}
						{!!p.drafts && <p>另有 {p.drafts} 份未保存草稿将一并清除。</p>}
					</>
				)}
				{tasks && <p>{tasks}将无法继续。</p>}
				{!!i.people.length && (
					<details>
						<DisclosureSummary>
							人物与选区外绑定 · {i.people.length} 位
						</DisclosureSummary>
						{i.people.map((person) => (
							<div className="data-item" key={person.id}>
								<strong>
									{person.name} · {person.removed ? "移除人物" : "保留人物"}
								</strong>
								{!!person.outside_bindings && (
									<span>撤销选区外 {person.outside_bindings} 个自动绑定</span>
								)}
								{!!person.outside_history && (
									<span>移除选区外 {person.outside_history} 条历史绑定</span>
								)}
							</div>
						))}
					</details>
				)}
				{!!i.events.length && (
					<details>
						<DisclosureSummary>
							{i.events.length} 个相关事件
							{labels ? ` · ${labels} 个标签重置` : ""}
							{summaries ? ` · ${summaries} 份摘要失效` : ""}
						</DisclosureSummary>
						{i.events.map((e) => (
							<div className="data-item" key={e.id}>
								<strong>{e.title || "未命名事件"}</strong>
								<span>
									{[
										e.adjacent && "相邻事件",
										e.removed ? "事件移除" : "事件保留",
										e.summary_invalidated && "摘要失效",
									]
										.filter(Boolean)
										.join(" · ")}
								</span>
								{!!e.labels.length && (
									<span>
										重置 {e.labels.length} 个标签 ·{" "}
										{e.labels.map((l) => l.name).join("、")}
									</span>
								)}
							</div>
						))}
					</details>
				)}
				{!!i.runs.length && (
					<details>
						<DisclosureSummary>
							{i.runs.filter((r) => r.completed).length} 份生成结果 ·{" "}
							{i.runs.length} 条运行记录
						</DisclosureSummary>
						{i.runs.map((r) => (
							<div className="data-item" key={r.id}>
								<strong>
									{r.title} · {r.name}
								</strong>
								<span>{r.completed ? "整份移除 · " : ""}运行记录移除</span>
								<span>
									{rangeText(
										{
											from_ms: r.started_ms,
											to_ms: r.ended_ms,
											sources: p.sources,
										},
										"custom",
									)}
								</span>
							</div>
						))}
					</details>
				)}
				{!!i.boundaries.length && (
					<details>
						<DisclosureSummary>
							{i.boundaries.length} 句跨界转写将整句移除
						</DisclosureSummary>
						{i.boundaries.map((s) => (
							<div className="data-item" key={`${s.precise}-${s.id}`}>
								<strong>
									{rangeText(
										{
											from_ms: s.started_ms,
											to_ms: s.ended_ms,
											sources: s.source,
										},
										"custom",
									)}
								</strong>
								<span>
									{sourceName[s.source].replace("仅", "")} ·{" "}
									{s.precise ? "精转" : "本地转写"}
								</span>
							</div>
						))}
					</details>
				)}
			</section>
			<section className="data-breakdown">
				<h3>会保留</h3>
				<p>
					{other && `${other}不变。`}
					{all
						? "保留未命中的独立资料。时间和声源均被完整覆盖时，才会移除命名事件。"
						: "已有文字、截图、笔记、声纹特征、标签和已生成内容均保留。"}
				</p>
			</section>
		</>
	);
}

export function DataDialog({
	date,
	entry,
	onClose,
	onMessage,
	onCleanupWatch,
}: {
	date: Date;
	entry: DataEntry;
	onClose: () => void;
	onMessage: (message: string) => void;
	onCleanupWatch: CleanupObserver;
}) {
	const cleanup = entry.kind === "cleanup";
	const [day] = useState(() => new Date(date));
	const [a, b] = dayBounds(day);
	const [scope, setScope] = useState<Scope>(
		entry.retry ? "custom" : entry.item ? "selection" : "day",
	);
	const [mode, setMode] = useState<Mode>(entry.retry?.mode ?? "raw_audio");
	const [from, setFrom] = useState<number | string>(
		() => entry.retry?.from_ms ?? entry.item?.started_ms ?? a,
	);
	const [to, setTo] = useState<number | string>(
		() => entry.retry?.to_ms ?? entry.item?.ended_ms ?? Math.min(b, Date.now()),
	);
	const [sources, setSources] = useState<Sources>(
		entry.retry?.sources ?? entry.item?.sources ?? "both",
	);
	const [exportPath, setExportPath] = useState("");
	const [exportAudio, setExportAudio] = useState(false);
	const [exportScreenshots, setExportScreenshots] = useState(false);
	const [working, setWorking] = useState(false);
	const [previewing, setPreviewing] = useState(false);
	const [review, setReview] = useState<Review | null>(null);
	const [error, setError] = useState("");
	const [changes, setChanges] = useState("");
	const [stale, setStale] = useState(false);
	const [frozen, setFrozen] = useState<CleanupSelection | null>(null);
	const locked = useRef(false);
	const live = useRef(false);
	const root = useRef<HTMLDivElement>(null);
	const last = useRef("scope");
	const back = useRef<HTMLButtonElement>(null);
	const now = Date.now();
	const chosen = readRange(scope, day, entry, from, to, sources, now);
	const display = review ?? frozen ?? chosen;
	const validation = invalid(display, now);
	const all = mode === "all_data";
	const empty = review && !review.impact.has_content && !review.drafts;
	const timeframe = rangeText(display, scope);
	const scopeName =
		scope === "selection" && entry.item
			? entry.item.title || "未整理时间块"
			: "";
	const focusLast = () =>
		root.current
			?.querySelector<HTMLElement>(`[data-control="${last.current}"]`)
			?.focus();
	useLayoutEffect(() => {
		live.current = true;
		return () => {
			live.current = false;
		};
	}, []);
	useLayoutEffect(() => {
		if (!review) return;
		back.current?.focus({ preventScroll: true });
		const validateTime = () => {
			const age = Date.now() - review.impact.created_ms;
			if (age < 0 || age > 3600000) {
				setStale(true);
				setError("预览已过期或系统时间已变化，请重新查看影响");
			}
		};
		const timer = window.setInterval(validateTime, 1000);
		return () => window.clearInterval(timer);
	}, [review]);

	function edit() {
		setReview(null);
		setFrozen(null);
		setStale(false);
		setError("");
		setChanges("");
		requestAnimationFrame(focusLast);
	}

	async function preview() {
		if (locked.current) return;
		const at = Date.now();
		const range = frozen ?? {
			...readRange(scope, day, entry, from, to, sources, at),
			mode,
		};
		const warning = invalid(range, at);
		if (warning) {
			setError(warning);
			return;
		}
		locked.current = true;
		setPreviewing(true);
		setFrozen(range);
		setError("");
		setChanges("");
		try {
			const response = await core<{
				type: "cleanup_preview";
				id: string;
				preview: CleanupPreview;
			}>({ type: "preview_cleanup", ...range });
			if (!live.current) return;
			const p = response.preview;
			if (!completeImpact(p, range))
				throw Error("无法核对所有影响，暂时不能清理");
			const next = { ...p, drafts: all ? draftCleanupCount(range) : 0 };
			if (review) setChanges(differences(review, next));
			setStale(false);
			setReview(next);
		} catch (cause) {
			if (!live.current) return;
			setStale(true);
			setError(userError(cause));
		} finally {
			locked.current = false;
			if (live.current) setPreviewing(false);
		}
	}

	async function confirm() {
		if (!review || !frozen || locked.current || empty || stale) return;
		const age = Date.now() - review.impact.created_ms;
		if (
			age < 0 ||
			age > 3600000 ||
			(all && draftCleanupCount(frozen) !== review.drafts)
		) {
			setStale(true);
			setError(
				age < 0 || age > 3600000
					? "预览已过期或系统时间已变化，请重新查看影响"
					: "未保存草稿已变化，请重新查看影响",
			);
			return;
		}
		locked.current = true;
		setWorking(true);
		setError("");
		const { token } = review;
		onCleanupWatch(token, "confirming", frozen);
		try {
			const prompt = [
				`${timeframe} · ${sourceName[frozen.sources]} · ${modeName[mode]}`,
				// The native confirmation always supplies its own permanent-loss notice.
				mainEffect(review, ""),
				eventOutcome(review),
				identityEffect(review),
				review.drafts ? `另有 ${review.drafts} 份未保存草稿将被清除` : "",
			]
				.filter(Boolean)
				.join("\n");
			const outcome = await queueCleanup(token, all, prompt);
			onCleanupWatch(token, outcome, frozen);
			if (live.current) onClose();
		} catch (cause) {
			onCleanupWatch(token, "rejected", frozen);
			if (!live.current) return;
			if (!String(cause).includes("cleanup_cancelled:")) {
				setStale(true);
				setError(retryReason(cause));
			}
			requestAnimationFrame(() => back.current?.focus());
		} finally {
			locked.current = false;
			if (live.current) setWorking(false);
		}
	}
	async function exportHistory() {
		if (locked.current || !exportPath.trim()) return;
		const at = Date.now();
		const range = readRange(scope, day, entry, from, to, sources, at);
		const warning = invalid(range, at);
		if (warning) {
			setError(warning);
			return;
		}
		locked.current = true;
		setWorking(true);
		setError("");
		try {
			await core({
				type: "export_range",
				...range,
				include_audio: exportAudio,
				include_screenshots: exportScreenshots,
				destination: exportPath.trim(),
			});
			if (live.current) {
				onMessage("导出已完成");
				onClose();
			}
		} catch (cause) {
			if (live.current) setError(userError(cause));
		} finally {
			locked.current = false;
			if (live.current) setWorking(false);
		}
	}
	async function choosePath() {
		try {
			const path = await save({
				defaultPath: `loppi-${dateInput(a).slice(0, 10)}.tar`,
				filters: [{ name: "loppi 归档", extensions: ["tar"] }],
			});
			if (path && live.current) setExportPath(path);
		} catch (cause) {
			if (live.current) setError(userError(cause));
		}
	}
	return (
		<Modal
			title={cleanup ? (review ? "确认清理影响" : "清理记录") : "导出记录"}
			busy={working}
			onClose={onClose}
		>
			<div className="data-dialog" ref={root}>
				<div className="data-scope">
					{scopeName && <strong>{scopeName}</strong>}
					<span>{timeframe}</span>
					<span>
						{sourceName[display.sources]}
						{cleanup && (
							<>
								{" "}
								· <b className={all ? "data-danger" : ""}>{modeName[mode]}</b>
							</>
						)}
					</span>
				</div>
				{review && (
					<div className={`data-loss${empty ? " is-empty" : ""}`} role="status">
						<strong>{mainEffect(review)}</strong>
						{identityEffect(review) && (
							<strong>{identityEffect(review)}</strong>
						)}
						{!empty && eventOutcome(review) && (
							<span>{eventOutcome(review)}</span>
						)}
					</div>
				)}
				<div className="data-scroll" key={review?.token ?? "edit"}>
					{review ? (
						!empty && <ReviewDetails p={review} />
					) : (
						<fieldset
							className="data-fields"
							disabled={working || previewing}
							onChange={(e) => {
								last.current =
									(e.target as HTMLElement).dataset.control ?? "scope";
								setError("");
								setStale(false);
								setFrozen(null);
							}}
						>
							<div className="data-grid">
								<label>
									范围
									<Select
										value={scope}
										data-control="scope"
										onChange={(e) => setScope(e.target.value as Scope)}
									>
										{entry.item ? (
											<option value="selection">当前记录</option>
										) : (
											<option value="day">时间线所选日期</option>
										)}
										<option value="custom">自定时间</option>
										<option value="all">全部历史</option>
									</Select>
								</label>
								<label>
									声源
									<Select
										disabled={scope === "all" || scope === "selection"}
										data-control="sources"
										value={chosen.sources}
										onChange={(e) => setSources(e.target.value as Sources)}
									>
										<option value="both">双路声音</option>
										<option value="microphone">仅麦克风</option>
										<option value="system">仅电脑声音</option>
									</Select>
								</label>
							</div>
							{scope === "custom" && (
								<div className="data-grid">
									<label>
										开始时间
										<TextInput
											type="datetime-local"
											step="0.001"
											data-control="from"
											value={typeof from === "number" ? dateInput(from) : from}
											onChange={(e) => setFrom(e.target.value)}
										/>
									</label>
									<label>
										结束时间
										<TextInput
											type="datetime-local"
											step="0.001"
											data-control="to"
											value={typeof to === "number" ? dateInput(to) : to}
											onChange={(e) => setTo(e.target.value)}
										/>
									</label>
								</div>
							)}
							{validation && (
								<div className="data-error" role="alert">
									{validation}
									{scope === "custom" && display.to_ms > now && (
										<Button
											type="button"
											tone="quiet"
											onClick={() => {
												setTo(Date.now());
												setError("");
												setFrozen(null);
												last.current = "to";
											}}
										>
											改到现在
										</Button>
									)}
								</div>
							)}
							<p>
								包含开始时刻，不含结束时刻。
								{(scope === "all" || (scope === "day" && b > now)) &&
									`截止时间以${cleanup ? "查看影响" : "导出"}时为准。`}
							</p>
							{cleanup ? (
								<div className="choice-list">
									{(["raw_audio", "all_data"] as const).map((value) => (
										<label
											key={value}
											className={mode === value ? "selected" : ""}
										>
											<ChoiceInput
												type="radio"
												name="cleanup-mode"
												data-control={value}
												checked={mode === value}
												onChange={() => setMode(value)}
											/>
											<span>
												<strong>{modeName[value]}</strong>
												<small>
													{value === "raw_audio"
														? "保留已有文字、笔记、截图、声纹和生成结果"
														: "同时移除相交的整句转写、整份生成结果等资料。截图和笔记按时间清理，不分声源。"}
												</small>
											</span>
										</label>
									))}
								</div>
							) : (
								<>
									<label>
										保存位置
										<div className="export-picker">
											<TextInput
												readOnly
												value={exportPath}
												placeholder="选择保存位置"
											/>
											<Button
												type="button"
												tone="quiet"
												onClick={() => void choosePath()}
											>
												选择…
											</Button>
										</div>
									</label>
									<label className="check-line">
										<ChoiceInput
											type="checkbox"
											checked={exportAudio}
											onChange={(e) => setExportAudio(e.target.checked)}
										/>
										包含原始音频
									</label>
									<label className="check-line">
										<ChoiceInput
											type="checkbox"
											checked={exportScreenshots}
											onChange={(e) => setExportScreenshots(e.target.checked)}
										/>
										包含截图
									</label>
								</>
							)}
						</fieldset>
					)}
				</div>
				{review && !empty && (
					<div className="data-disclosure">
						<p>
							{all
								? "数量按当前内容统计。排队期间补入所选范围的转写和相关生成结果也会清理。"
								: "排队期间补入所选范围的原声也会清理。已有转写和笔记保留。"}
						</p>
						<p>清理不会撤回已发送给服务商的内容，也不会删除导出副本。</p>
					</div>
				)}
				{(error || changes) && (
					<div className="data-error" role="alert">
						{error || changes}
					</div>
				)}
				<div className="data-footer">
					<span>{summary(display, scope, cleanup ? mode : undefined)}</span>
					<div className="modal-actions">
						{review ? (
							<Button
								type="button"
								ref={back}
								tone="quiet"
								disabled={working || previewing}
								onClick={edit}
							>
								返回修改
							</Button>
						) : (
							<Button
								type="button"
								tone="quiet"
								disabled={working}
								onClick={onClose}
							>
								取消
							</Button>
						)}
						{cleanup ? (
							!review || stale ? (
								<Button
									type="button"
									tone="primary"
									disabled={previewing || !!validation}
									onClick={() => void preview()}
								>
									{previewing
										? "正在检查…"
										: stale
											? "重新查看影响"
											: scope === "all"
												? "查看全部历史的影响"
												: "查看影响"}
								</Button>
							) : (
								!empty && (
									<Button
										type="button"
										tone="danger"
										disabled={working}
										onClick={() => void confirm()}
									>
										{all ? "继续确认清除全部数据" : "清除所选原声"}
									</Button>
								)
							)
						) : (
							<Button
								type="button"
								tone="primary"
								disabled={working || !exportPath.trim() || !!validation}
								onClick={() => void exportHistory()}
							>
								导出
							</Button>
						)}
					</div>
				</div>
			</div>
		</Modal>
	);
}
