import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useId, useRef, useState } from "react";
import { AnalysisOverview } from "./AnalysisOverview";
import { AudioStorageSettings } from "./AudioStorageSettings";
import {
	type CloudProvider,
	type CloudQueue,
	type CloudTask,
	core,
	dateTitle,
	dayBounds,
	type PreciseSegment,
	type ReviewItem,
	type ServiceState,
	type TimelineItem,
	time,
	userError,
} from "./api";
import { CloudServiceSettings } from "./CloudServiceSettings";
import {
	Button,
	Icon,
	IconButton,
	SegmentedOptions,
	SettingRow,
	SurfaceButton,
	Switch,
	TabPanel,
	Tabs,
} from "./Controls";
import type { CaptureTarget } from "./capture-status";
import type { CleanupObserver, DataEntry } from "./cleanup-review";
import { queueNote } from "./cloud-queue";
import { taskNeedsRecognition, taskStatus } from "./cloud-task-status";
import { DataDialog } from "./DataDialog";
import {
	type EntryMode,
	type EntrySnapshot,
	getEntrySnapshot,
} from "./entry-api";
import { LoadBoundary, LoadingSkeleton } from "./LoadingState";
import { desktopPlatform } from "./platform";
import { RecordingScheduleSettings } from "./RecordingScheduleSettings";
import { recognitionServices } from "./recognition-services";
import { ModelPreparation, SourcePreparation } from "./SetupGroups";
import { SoftwareUpdate } from "./SoftwareUpdate";
import type { ModelState, PrivacyStatus } from "./setup";
import { UsageStatisticsView } from "./UsageStatistics";
import type { AppUpdate } from "./useAppUpdate";
import { type WorkflowSection, WorkflowSettings } from "./WorkflowSettings";

type Mutation = (
	request: { type: string; [key: string]: unknown },
	success: string,
) => Promise<boolean>;

function taskRange(task: CloudTask): string {
	const started = new Date(task.started_ms);
	const ended = new Date(task.ended_ms);
	const date = `${started.getMonth() + 1}/${started.getDate()}`;
	const endDate =
		started.toDateString() === ended.toDateString()
			? ""
			: `${ended.getMonth() + 1}/${ended.getDate()} `;
	const sources = task.sources ?? task.source;
	const source =
		sources === "both"
			? " · 双路声音"
			: sources === "microphone"
				? " · 麦克风"
				: sources === "system"
					? " · 电脑声音"
					: "";
	return `${date} ${time(task.started_ms)}—${endDate}${time(task.ended_ms)}${source}`;
}

export function QueueView({
	initialSection,
	queuesReady = true,
	queuesError,
	tasksReady = true,
	tasksError,
	reviewsReady = true,
	reviewsError,
	queues,
	tasks,
	reviews,
	busy,
	onRefresh,
	onMutate,
	onSettings,
}: {
	initialSection?: WorkflowSection;
	queues: CloudQueue[];
	queuesReady?: boolean;
	queuesError?: string;
	tasksReady?: boolean;
	tasksError?: string;
	reviewsReady?: boolean;
	reviewsError?: string;
	tasks: CloudTask[];
	reviews: ReviewItem[];
	busy: boolean;
	onRefresh: () => Promise<void>;
	onMutate: Mutation;
	onSettings: (provider: CloudProvider) => void;
}) {
	const [taskProvider, setTaskProvider] = useState<CloudProvider | null>(null);
	const [section, setSection] = useState<"queue" | WorkflowSection>(
		initialSection ?? "queue",
	);
	const tabsId = useId();
	const pageTop = useRef<HTMLElement>(null);
	const heading = useRef<HTMLHeadingElement>(null);
	useEffect(() => {
		void taskProvider;
		pageTop.current?.scrollIntoView({ block: "start" });
		// Move focus after the event dialogs finish restoring theirs.
		queueMicrotask(() => heading.current?.focus({ preventScroll: true }));
	}, [taskProvider]);
	const [statisticsRefresh, setStatisticsRefresh] = useState(0);
	const [activeReview, setActiveReview] = useState<string | null>(null);
	const [candidates, setCandidates] = useState<PreciseSegment[]>([]);
	const [finding, setFinding] = useState(false);
	const [reviewError, setReviewError] = useState("");
	const findCandidates = async (review: ReviewItem) => {
		setActiveReview(review.id);
		setCandidates([]);
		setReviewError("");
		setFinding(true);
		try {
			const [from_ms, to_ms] = dayBounds(new Date(review.started_ms));
			const timeline = await core<{
				type: "timeline";
				id: string;
				items: TimelineItem[];
			}>({
				type: "timeline",
				from_ms,
				to_ms,
			});
			const found: PreciseSegment[] = [];
			for (const item of timeline.items.filter(
				(entry) =>
					entry.id &&
					entry.started_ms < review.ended_ms + 60_000 &&
					entry.ended_ms > review.started_ms - 60_000,
			)) {
				for (let offset = 0; ; offset += 200) {
					const detail = await core<{
						type: "event";
						id: string;
						event: TimelineItem;
					}>({
						type: "event_detail",
						event_id: item.id,
						offset,
						limit: 200,
					});
					found.push(...detail.event.precise_segments);
					if (
						detail.event.precise_segments.length +
							detail.event.coarse_segments.length <
						200
					)
						break;
				}
			}
			const range = await core<{
				type: "event";
				id: string;
				event: TimelineItem;
			}>({
				type: "range_detail",
				started_ms: Math.max(0, review.started_ms - 60_000),
				ended_ms: review.ended_ms + 60_000,
				sources: review.source,
				offset: 0,
				limit: 200,
			});
			found.push(...range.event.precise_segments);
			setCandidates(
				[
					...new Map(
						found
							.filter(
								(segment) =>
									segment.source === review.source &&
									segment.started_ms < review.ended_ms + 60_000 &&
									segment.ended_ms > review.started_ms - 60_000,
							)
							.map((segment) => [segment.id, segment]),
					).values(),
				].sort((a, b) => a.started_ms - b.started_ms),
			);
		} catch (error) {
			setReviewError(userError(error));
		} finally {
			setFinding(false);
		}
	};
	const resolve = async (review: ReviewItem, segmentId: string | null) => {
		if (
			await onMutate(
				{
					type: "resolve_review",
					item_id: review.id,
					target_segment_id: segmentId,
					expected_revision: review.revision,
				},
				"核对已完成",
			)
		) {
			setActiveReview(null);
			await onRefresh();
		}
	};
	const providerTasks = tasks.filter((task) => task.provider === taskProvider);
	return (
		<section className="page-container recognition-page" ref={pageTop}>
			{taskProvider && (
				<Button
					className="recognition-back"
					onClick={() => setTaskProvider(null)}
				>
					<Icon name="back" />
					返回智能分析
				</Button>
			)}
			<div
				className={taskProvider ? "page-heading" : "page-heading analysis-top"}
				data-tauri-drag-region
			>
				<h1 ref={heading} tabIndex={-1}>
					{taskProvider
						? `${recognitionServices[taskProvider].title}任务明细`
						: "智能分析"}
				</h1>
				{!taskProvider && <AnalysisOverview />}
			</div>
			{!taskProvider && (
				<Tabs
					id={tabsId}
					label="智能分析页面"
					value={section}
					items={[
						{ value: "queue", label: "处理队列" },
						{ value: "labels", label: "事件分析·场景标签" },
						{ value: "automation", label: "流程与策略" },
					]}
					onChange={(value) => {
						if (value === section) return;
						setSection(value);
						if (value === "queue") {
							setStatisticsRefresh((revision) => revision + 1);
							void onRefresh();
						}
					}}
					className="recognition-tabs"
				/>
			)}
			<TabPanel
				tabsId={tabsId}
				value="queue"
				selected={taskProvider ? "details" : section}
				inert={taskProvider !== null || section !== "queue"}
			>
				{queues.some((q) => q.progress?.local_saving) && (
					<p className="queue-blocked" role="status">
						本地分析结果等待保存，写入恢复后自动继续。
					</p>
				)}
				<div className="queue-grid">
					{(["llm", "asr"] as const).map((provider) => {
						const queue = queues.find((item) => item.provider === provider);
						const queueReady = queuesReady && queue !== undefined;
						// A provider block does not change the user's pause intent.
						const setPaused = (paused: boolean) => {
							if (!queue?.configured || busy || queue.checking || !queueReady)
								return;
							void onMutate(
								{
									type: "set_cloud_paused",
									...(queue.progress
										? { expected_revision: queue.progress.revision }
										: {}),
									provider: queue.provider,
									paused,
								},
								paused ? "队列已暂停" : "队列已继续",
							);
						};
						const queueError =
							queuesError ||
							(queuesReady && !queue ? "未返回该服务的队列状态" : undefined);
						return (
							<div className="panel-card recognition-card" key={provider}>
								<div className="panel-header">
									<div>
										<h2>{recognitionServices[provider].title}</h2>
										<p>{recognitionServices[provider].description}</p>
										{queue && queueNote(queue) && (
											<p role="status">{queueNote(queue)}</p>
										)}
									</div>
									<div className="recognition-actions">
										{(queueReady || !queueError) && (
											<LoadBoundary
												ready={queueReady}
												label={`${recognitionServices[provider].title}开关`}
												rows={1}
												compact
											>
												{queue && (
													<Switch
														label={recognitionServices[provider].title}
														checked={queue.configured && !queue.paused}
														disabled={
															busy || !queue.configured || queue.checking
														}
														onChange={() => setPaused(!queue.paused)}
													/>
												)}
											</LoadBoundary>
										)}
										<IconButton
											label={`${recognitionServices[provider].title}设置`}
											onClick={() => onSettings(provider)}
										>
											<Icon name="settings" />
										</IconButton>
									</div>
								</div>
								{queueReady &&
									queue &&
									(!queue.configured || queue.blocked_reason) && (
										<p className="queue-blocked" role="status">
											{!queue.configured
												? "尚未配置"
												: queue.blocked_reason === "provider_http_402"
													? "余额不足。充值后继续，符合条件的任务会自动补跑"
													: "处理受阻，请检查服务配置后继续"}
											{queue.configured &&
												queue.blocked_reason &&
												!queue.paused && (
													<Button
														tone="quiet"
														size="compact"
														disabled={busy || queue.checking}
														onClick={() => setPaused(false)}
													>
														恢复处理
													</Button>
												)}
										</p>
									)}
								<div className="queue-counts">
									<LoadBoundary
										ready={queueReady}
										error={queueError}
										retry={() => void onRefresh()}
										label="队列状态"
										rows={1}
										compact
									>
										{queue && (
											<>
												<span>
													{queue.pending}
													<small>待处理</small>
												</span>
												<span>
													{queue.processing}
													<small>处理中</small>
												</span>
												<span>
													{queue.failed}
													<small>失败</small>
												</span>
											</>
										)}
									</LoadBoundary>
									<div className="recognition-task-link">
										<Button
											size="compact"
											aria-label={`${recognitionServices[provider].title}任务明细`}
											onClick={() => {
												setTaskProvider(provider);
												void onRefresh();
											}}
										>
											任务明细
										</Button>
										{provider === "asr" &&
											reviewsReady &&
											reviews.length > 0 && (
												<small>{reviews.length} 条待核对</small>
											)}
									</div>
								</div>
							</div>
						);
					})}
				</div>
				<div className="recognition-statistics">
					<UsageStatisticsView refresh={statisticsRefresh} />
				</div>
			</TabPanel>
			{(["labels", "automation"] as const)
				.filter((value) => value !== section)
				.map((value) => (
					<TabPanel
						key={value}
						tabsId={tabsId}
						value={value}
						selected={section}
					/>
				))}
			<WorkflowSettings
				section={taskProvider || section === "queue" ? null : section}
				tabsId={tabsId}
				onSection={setSection}
			/>
			{taskProvider && (
				<>
					<div className="section-heading">
						<h2>任务</h2>
					</div>
					<div className="panel-card list-panel">
						<LoadBoundary
							ready={tasksReady}
							error={tasksError}
							retry={() => void onRefresh()}
							label="任务"
						>
							{providerTasks.length === 0 ? (
								<div className="list-empty">暂无任务</div>
							) : (
								providerTasks.map((task) => (
									<div className="task-row" key={task.id}>
										<div>
											<strong>
												{task.target_kind === "reorganization"
													? "用户发起的事件整理"
													: task.target_kind === "screenshot"
														? "图片理解"
														: task.target_kind === "workflow"
															? "生成内容"
															: recognitionServices[task.provider].title}{" "}
												· {taskRange(task)}
											</strong>
											<p
												className={
													task.state === "failed"
														? "task-state-failed"
														: undefined
												}
												title={task.error_code ?? undefined}
											>
												{taskStatus(task)}
											</p>
											{taskNeedsRecognition(task) && (
												<p>将用保留原声重新识别，产生新的识别用量</p>
											)}
										</div>
										{task.state === "failed" && (
											<Button
												type="button"
												tone="quiet"
												disabled={busy}
												onClick={() =>
													void onMutate(
														{ type: "retry_cloud_task", task_id: task.id },
														taskNeedsRecognition(task)
															? "已加入重新识别队列"
															: "任务已重新排队",
													)
												}
											>
												{taskNeedsRecognition(task) ? "重新识别" : "重试"}
											</Button>
										)}
									</div>
								))
							)}
						</LoadBoundary>
					</div>
					{taskProvider === "asr" && (
						<>
							<div className="section-heading">
								<h2>待核对</h2>
								{reviewsReady && (
									<span className="review-count">{reviews.length} 条</span>
								)}
							</div>
							<div className="panel-card list-panel">
								<LoadBoundary
									ready={reviewsReady}
									error={reviewsError}
									retry={() => void onRefresh()}
									label="待核对记录"
								>
									{reviews.length === 0 && (
										<div className="list-empty">没有待核对的修正</div>
									)}
									{reviews.map((review) => (
										<div className="review-row" key={review.id}>
											<div>
												<strong>
													{review.kind === "text" ? "文字修正" : "人物归属"} ·{" "}
													{time(review.started_ms)}
												</strong>
												<p>{review.text || review.person_name || "原归属"}</p>
											</div>
											<Button
												type="button"
												tone="quiet"
												onClick={() => void findCandidates(review)}
											>
												核对
											</Button>
											{activeReview === review.id && (
												<div className="review-candidates">
													{finding && (
														<LoadingSkeleton
															label="正在查找当前句段"
															rows={2}
														/>
													)}
													{reviewError && (
														<span className="inline-error">{reviewError}</span>
													)}
													{!finding &&
														!reviewError &&
														candidates.length === 0 && (
															<span>没有可对应的精转句段</span>
														)}
													{candidates.map((segment) => (
														<SurfaceButton
															variant="row"
															key={segment.id}
															onClick={() => void resolve(review, segment.id)}
														>
															<time>{time(segment.started_ms)}</time>
															<span>{segment.text}</span>
														</SurfaceButton>
													))}
													<SurfaceButton
														variant="row"
														className="review-dismiss"
														onClick={() => void resolve(review, null)}
													>
														{review.kind === "text"
															? "放弃这条文字修正"
															: "放弃这条人物归属"}
													</SurfaceButton>
												</div>
											)}
										</div>
									))}
								</LoadBoundary>
							</div>
						</>
					)}
				</>
			)}
		</section>
	);
}

export function SettingsView({
	update,
	queuesReady = true,
	loadErrors = {},
	date,
	state,
	queues,
	selection,
	privacy,
	loginStatus,
	models,
	onStatus,
	onContext,
	onCleanupWatch,
	onMessage,
	cloudProvider,
	captureTarget,
}: {
	update?: AppUpdate;
	date: Date;
	state: ServiceState | null;
	queues: CloudQueue[];
	queuesReady?: boolean;
	loadErrors?: Partial<
		Record<"queues" | "models" | "privacy" | "login" | "state", string>
	>;
	selection: { kind: "export" | "cleanup"; item: TimelineItem } | null;
	privacy: PrivacyStatus | null;
	loginStatus: number | null;
	models: ModelState | null;
	busy: boolean;
	onStatus: () => Promise<void>;
	onContext: () => Promise<void>;
	onCleanupWatch: CleanupObserver;
	onMutate: Mutation;
	onMessage: (message: string) => void;
	cloudProvider?: CloudProvider | null;
	captureTarget?: { row: CaptureTarget };
}) {
	const settingsRoot = useRef<HTMLElement>(null);
	const focusedTarget = useRef<typeof captureTarget>(undefined);
	const captureRowReady = !!state && !!privacy;
	useEffect(() => {
		if (!captureTarget || focusedTarget.current === captureTarget) return;
		if (captureTarget.row !== "schedule" && !captureRowReady) return;
		const row = settingsRoot.current?.querySelector<HTMLElement>(
			`[data-capture-target="${captureTarget.row}"]`,
		);
		if (!row) return;
		focusedTarget.current = captureTarget;
		row.scrollIntoView({ block: "center" });
		row.focus({ preventScroll: true });
	}, [captureTarget, captureRowReady]);
	const [entryMode, setEntryMode] = useState<EntryMode | null>(null);
	const [entryError, setEntryError] = useState("");
	const [entryReload, setEntryReload] = useState(0);
	const [switchingEntry, setSwitchingEntry] = useState(false);
	const [switchingLogin, setSwitchingLogin] = useState(false);
	useEffect(() => {
		void entryReload;
		let disposed = false;
		const subscription = listen<EntrySnapshot>(
			"loppi-entry-snapshot",
			(event) => {
				if (!disposed) {
					setEntryMode(event.payload.mode);
					setEntryError("");
				}
			},
			{ target: "main" },
		);
		setEntryError("");
		void getEntrySnapshot()
			.then((snapshot) => {
				if (!disposed) setEntryMode(snapshot.mode);
			})
			.catch((cause) => {
				if (!disposed) setEntryError(userError(cause));
			});
		return () => {
			disposed = true;
			void subscription.then((unlisten) => unlisten());
		};
	}, [entryReload]);
	const changeEntryMode = async (mode: EntryMode) => {
		setSwitchingEntry(true);
		try {
			await invoke("entry_mode", { mode });
			setEntryMode(mode);
		} catch (error) {
			onMessage(userError(error));
		} finally {
			setSwitchingEntry(false);
		}
	};
	const [dataEntry, setDataEntry] = useState<DataEntry | null>(selection);

	return (
		<section className="page-container settings-page" ref={settingsRoot}>
			<div className="page-heading" data-tauri-drag-region>
				<h1>设置</h1>
			</div>
			<h2>通用</h2>
			<div className="panel-card setting-panel">
				{update && <SoftwareUpdate update={update} />}
				<LoadBoundary
					ready={entryMode !== null}
					error={entryError}
					retry={() => setEntryReload((v) => v + 1)}
					label={
						desktopPlatform() === "windows" ? "兔子的位置" : "显示悬浮兔子"
					}
					rows={1}
				>
					{desktopPlatform() === "macos" ? (
						<SettingRow
							title="显示悬浮兔子"
							description="在桌面额外显示可拖动的快捷入口"
							action={
								<Switch
									label="显示悬浮兔子"
									checked={entryMode === "floating"}
									disabled={switchingEntry}
									onChange={() =>
										void changeEntryMode(
											entryMode === "floating" ? "top" : "floating",
										)
									}
								/>
							}
						/>
					) : (
						<SettingRow
							title="兔子的位置"
							description="切换入口，保留当前倾听状态"
							action={
								<SegmentedOptions
									label="常驻入口模式"
									value={entryMode ?? "top"}
									options={[
										{
											value: "top",
											label: "系统托盘",
										},
										{ value: "floating", label: "悬浮兔子" },
									]}
									disabled={switchingEntry}
									onChange={(mode) => void changeEntryMode(mode)}
								/>
							}
						/>
					)}
				</LoadBoundary>
				<LoadBoundary
					ready={loginStatus !== null}
					error={loadErrors.login}
					retry={() => void onContext()}
					label="登录时启动"
					rows={1}
				>
					<div className="setting-row">
						<div>
							<div className="setting-heading">
								<strong>登录时启动</strong>
								<span className="setting-status" aria-live="polite">
									{switchingLogin
										? "正在应用…"
										: loginStatus === 1
											? "已开启"
											: loginStatus === 2
												? "需要在系统设置中批准"
												: "未开启"}
								</span>
							</div>
							<p>登录电脑后自动启动 loppi</p>
						</div>
						<Switch
							label="登录时启动"
							checked={loginStatus === 1 || loginStatus === 2}
							disabled={switchingLogin || loginStatus === null}
							onChange={async () => {
								setSwitchingLogin(true);
								try {
									await invoke(
										loginStatus === 1 || loginStatus === 2
											? "unregister_login_item"
											: "register_login_item",
									);
									await onContext();
								} catch (error) {
									onMessage(userError(error));
								} finally {
									setSwitchingLogin(false);
								}
							}}
						/>
					</div>
				</LoadBoundary>
			</div>
			<h2>录制</h2>
			<div className="panel-card setting-panel">
				<SourcePreparation
					state={state}
					privacy={privacy}
					error={loadErrors.privacy || loadErrors.state}
					onRefresh={async () => {
						await Promise.all([onContext(), onStatus()]);
					}}
				/>
			</div>
			<RecordingScheduleSettings
				state={state}
				refresh={onStatus}
				error={loadErrors.state}
			/>
			<h2>识别与整理</h2>
			<div className="panel-card setting-panel">
				<ModelPreparation
					models={models}
					error={loadErrors.models}
					onRefresh={onContext}
				/>
				<LoadBoundary
					ready={queuesReady}
					error={loadErrors.queues}
					retry={() => void onContext()}
					label="云端配置"
					rows={2}
				>
					{(["llm", "asr"] as const).map((provider) => (
						<CloudServiceSettings
							key={provider}
							provider={provider}
							queue={queues.find((queue) => queue.provider === provider)}
							refresh={onContext}
							locate={cloudProvider === provider}
						/>
					))}
				</LoadBoundary>
			</div>
			<h2>存储与数据</h2>
			<div className="panel-card setting-panel">
				<AudioStorageSettings
					state={state}
					error={loadErrors.state}
					refresh={onStatus}
				/>
				<div className="setting-row">
					<div>
						<strong>导出记录</strong>
						<p>导出 {dateTitle(date)} 的文字和选定音频</p>
					</div>
					<Button
						type="button"
						tone="quiet"
						onClick={() => setDataEntry({ kind: "export" })}
					>
						导出
					</Button>
				</div>
				<div className="setting-row">
					<div>
						<strong>清理记录</strong>
						<p>默认只清所选日期的原声，确认前可查看影响</p>
					</div>
					<Button
						type="button"
						tone="quiet"
						onClick={() => setDataEntry({ kind: "cleanup" })}
					>
						清理
					</Button>
				</div>
			</div>
			{dataEntry && (
				<DataDialog
					date={date}
					entry={dataEntry}
					onClose={() => setDataEntry(null)}
					onMessage={onMessage}
					onCleanupWatch={onCleanupWatch}
				/>
			)}
		</section>
	);
}
