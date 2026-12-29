import {
	type CSSProperties,
	type ReactNode,
	useCallback,
	useRef,
	useState,
} from "react";
import {
	audioCoverageLabel,
	dateTitle,
	dayBounds,
	type Moment,
	manualAsrSummary,
	processingLabel,
	type ServiceState,
	type Source,
	type TimeGap,
	type TimelineItem,
	time,
} from "./api";
import { Button, Icon, IconButton, SurfaceButton } from "./Controls";
import { DayMapCursor } from "./DayMapCursor";
import { draftHidden, draftMatches, useDraftIndex } from "./detail-drafts";
import { LoadBoundary } from "./LoadingState";
import { RecordCalendar } from "./RecordCalendar";
import { type DetailHit, TimelineSearch } from "./TimelineSearch";
import {
	cardExcerpt,
	clearedAudio,
	dayMapPoint,
	daySpan,
	liveCard,
	rawOnly,
	retainedAudio,
} from "./timeline-view";

type Props = {
	cleanupKey?: string;
	captureStatus: ReactNode;
	date: Date;
	recordedDays: number[] | null;
	adjacentDays?: { newer: number | null; older: number | null } | null;
	recordingState: ServiceState | null;
	items: TimelineItem[];
	gaps: TimeGap[];
	moments: Moment[];
	momentsError?: string;
	loading: boolean;
	ready?: boolean;
	loadError?: string;
	onRetry?: () => void;
	hideCoarse: boolean;
	onDate: (date: Date) => void;
	onSelect: (item: TimelineItem, at?: number, hit?: DetailHit) => void;
	onCreate: () => void;
	onDrafts?: () => void;
};

const weekdays = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];

function dateInput(date: Date): string {
	const year = date.getFullYear();
	const month = String(date.getMonth() + 1).padStart(2, "0");
	const day = String(date.getDate()).padStart(2, "0");
	return `${year}-${month}-${day}`;
}

function gapReason(reason: string): string {
	switch (reason) {
		case "manual_pause":
			return "已暂停";
		case "schedule_pause":
			return "定时暂停";
		case "storage_limit":
			return "空间不足";
		case "source_disabled":
			return "声音来源已关闭";
		case "source_failure":
			return "录音中断";
		case "interrupted_tail":
			return "录音中断";
		case "sleep_or_clock_gap":
			return "休眠或时钟变化";
		case "machine_sleep":
			return "电脑休眠";
		default:
			return "未记录";
	}
}

export function TimelineView({
	cleanupKey,
	captureStatus,
	date,
	recordedDays,
	adjacentDays,
	recordingState,
	items,
	gaps,
	moments,
	momentsError,
	loading,
	ready = !loading,
	loadError,
	onRetry,
	hideCoarse,
	onDate,
	onSelect,
	onCreate,
	onDrafts,
}: Props) {
	const drafts = useDraftIndex();
	const hasDraft = (item: TimelineItem) =>
		drafts.some((d) => !draftHidden(d) && draftMatches(d, item));
	const [calendarOpen, setCalendarOpen] = useState(false);
	const today = new Date();
	const todayKey = dateInput(today);
	const selectedKey = dateInput(date);
	const [from, to] = dayBounds(date);
	const todayStart = dayBounds(today)[0];
	const dateButton = useRef<HTMLButtonElement>(null);
	const chooseDate = (next: Date) => {
		setCalendarOpen(false);
		onDate(next);
	};
	const stepDate = (day: number | null | undefined) => {
		if (day == null) return;
		chooseDate(new Date(day));
		// The destination can disable the pressed arrow; keep keyboard focus usable.
		dateButton.current?.focus();
	};
	const activeItem = liveCard(items, recordingState, date, today.getTime());
	const closeCalendar = useCallback((restoreFocus = true) => {
		setCalendarOpen(false);
		if (restoreFocus) dateButton.current?.focus();
	}, []);
	const position = (ms: number) =>
		`${Math.max(0, Math.min(100, ((ms - from) / (to - from)) * 100))}%`;
	const sorted = [...items].sort((a, b) => b.started_ms - a.started_ms);
	// The map, search and count always use the same full day projection.
	const [expandedDay, setExpandedDay] = useState<string | null>(null);
	const folded = new Set(
		sorted.filter(
			(item) =>
				item !== activeItem && !hasDraft(item) && rawOnly(item, moments),
		),
	);
	const canFold = hideCoarse && folded.size > 0 && folded.size < sorted.length;
	const expanded = expandedDay === selectedKey;
	const visible =
		canFold && !expanded ? sorted.filter((item) => !folded.has(item)) : sorted;
	const stale = ready && Boolean(loadError);
	const now = today.getTime();
	const statusGaps = gaps.flatMap((gap) => {
		const style = daySpan(gap.started_ms, gap.ended_ms, from, to, now);
		return style
			? [
					{
						...gap,
						started_ms: Math.max(from, gap.started_ms),
						ended_ms: Math.min(to, now, gap.ended_ms),
						style,
					},
				]
			: [];
	});
	const dayMoments = moments.filter(
		(moment) =>
			moment.anchor_ms >= from &&
			moment.anchor_ms < to &&
			moment.anchor_ms <= now,
	);
	const sources: { key: Source; label: string }[] = [
		{ key: "microphone", label: "麦克风" },
		{ key: "system", label: "电脑声音" },
	];

	return (
		<div className="timeline-page">
			<header className="timeline-header" data-tauri-drag-region>
				<div className="date-header calendar-anchor" data-tauri-drag-region>
					{calendarOpen && (
						<RecordCalendar
							date={date}
							days={recordedDays}
							onDate={chooseDate}
							onClose={closeCalendar}
						/>
					)}
					<nav
						className="date-track"
						aria-label="按日期浏览"
						data-tauri-drag-region
					>
						<div className="date-copy">
							<Button
								ref={dateButton}
								data-date={selectedKey}
								type="button"
								className="date-choice date-current"
								aria-current="date"
								aria-label={`${date.getFullYear()}年${dateTitle(date)}，选择日期`}
								aria-haspopup="dialog"
								aria-expanded={calendarOpen}
								onClick={() => {
									setCalendarOpen(!calendarOpen);
								}}
							>
								<strong>{dateTitle(date)}</strong>
							</Button>
							<div className="date-context">
								<span>
									{date.getFullYear() !== today.getFullYear()
										? `${date.getFullYear()}年 · `
										: ""}
									{weekdays[date.getDay()]}
									{selectedKey === todayKey ? " · 今天" : ""}
								</span>
								{selectedKey !== todayKey && (
									<Button
										size="compact"
										className="date-today"
										onClick={() => {
											chooseDate(new Date(todayStart));
											dateButton.current?.focus();
										}}
									>
										回到今天
									</Button>
								)}
							</div>
						</div>
						<div className="date-step-controls">
							<IconButton
								label="下一个有记录的日期"
								tooltip="后一天"
								size="compact"
								className="date-step"
								disabled={adjacentDays?.newer == null}
								onClick={() => stepDate(adjacentDays?.newer)}
							>
								<Icon name="back" />
							</IconButton>
							<IconButton
								label="上一个有记录的日期"
								tooltip="前一天"
								size="compact"
								className="date-step"
								disabled={adjacentDays?.older == null}
								onClick={() => stepDate(adjacentDays?.older)}
							>
								<Icon name="next" />
							</IconButton>
						</div>
					</nav>
				</div>
				{captureStatus}
			</header>

			<section className="day-map" aria-label="当天内容范围与未记录时段">
				<div className="day-map-heading">
					<strong>记录分布</strong>
					<div className="day-map-key">
						<div className="day-map-legend">
							<span>
								<i className="raw" />
								未整理
							</span>
							<span>
								<i className="organized" />
								事件 / 精转范围
							</span>
							<span>
								<i className="gap" />
								未记录
							</span>
						</div>
					</div>
				</div>
				{(ready || !loadError) && (
					<LoadBoundary ready={ready} label="记录分布" rows={2}>
						<div className="day-map-plot">
							{sources.map(({ key, label }) => (
								<div className="day-map-row" key={key}>
									<span className="day-map-source">{label}</span>
									<div className="day-map-track">
										{items
											.filter(
												(item) =>
													item.processing_state !== "moment_only" &&
													(item.sources === "both" || item.sources === key),
											)
											.map((item) => {
												const style = daySpan(
													item.started_ms,
													item.ended_ms,
													from,
													to,
													now,
												);
												if (!style) return null;
												const liveSource =
													item === activeItem &&
													item.recording_sources?.includes(key) &&
													(key === "microphone"
														? recordingState?.microphone_recording
														: recordingState?.system_recording);
												const title = `${time(Math.max(item.started_ms, from))}—${time(Math.min(item.ended_ms, to, now))} · ${item.title || (item.manual_range_id ? "精转范围" : "未整理素材")} · ${label}${liveSource ? " · 正在记录" : ""}`;
												return (
													<SurfaceButton
														key={`${item.id ?? item.manual_range_id ?? "raw"}-${item.started_ms}-${item.sources}`}
														className={`day-map-event ${item.id || item.manual_range_id ? "organized" : "raw"}${liveSource ? " is-recording" : ""}`}
														title={title}
														aria-label={title}
														style={style}
														onClick={(event) => {
															event.currentTarget.focus();
															const bounds =
																event.currentTarget.parentElement?.getBoundingClientRect();
															const point =
																event.detail > 0 && bounds
																	? dayMapPoint(
																			event.clientX,
																			bounds.left,
																			bounds.width,
																			from,
																			to,
																		)
																	: null;
															onSelect(item, point?.at);
														}}
													/>
												);
											})}
										{statusGaps
											.filter((gap) => gap.source === key)
											.map((gap) => (
												<span
													key={`${gap.started_ms}-${gap.reason}`}
													className="day-map-gap"
													style={gap.style}
													title={`${time(gap.started_ms)}—${time(gap.ended_ms)} · ${gapReason(gap.reason)} · ${label}`}
												/>
											))}
									</div>
								</div>
							))}
							{dayMoments.length > 0 && (
								<div className="day-map-moments">
									{dayMoments.map((moment) => {
										const item = sorted.find(
											(entry) =>
												entry.started_ms <= moment.anchor_ms &&
												moment.anchor_ms < entry.ended_ms,
										);
										const label = `${moment.kind === "mark" ? "重点" : moment.kind === "comment" ? "笔记" : "截图"} · ${time(moment.anchor_ms)}`;
										return (
											<SurfaceButton
												key={moment.id}
												className={`day-map-moment ${moment.kind}`}
												style={{ left: position(moment.anchor_ms) }}
												title={label}
												aria-label={label}
												disabled={!item}
												onClick={() => {
													if (item)
														onSelect(item, moment.anchor_ms, {
															kind:
																moment.kind === "mark"
																	? "mark"
																	: moment.kind === "comment"
																		? "note"
																		: "ocr",
															item_id: moment.id,
															source: null,
															started_ms: moment.anchor_ms,
															ended_ms: moment.anchor_ms + 1,
														});
												}}
											/>
										);
									})}
								</div>
							)}
							{selectedKey === todayKey && (
								<div
									className="day-map-now-track"
									style={
										{ "--day-map-now-position": position(now) } as CSSProperties
									}
								>
									<span className="day-map-now" />
									<time
										className="day-map-clock"
										dateTime={today.toISOString()}
										title="当前时间"
									>
										{time(now)}
									</time>
								</div>
							)}
							<DayMapCursor from={from} to={to} />
						</div>
						<div className="day-map-hours">
							<span>00:00</span>
							<span>06:00</span>
							<span>12:00</span>
							<span>18:00</span>
							<span>24:00</span>
						</div>
					</LoadBoundary>
				)}
			</section>

			<div className="section-heading">
				<h2>
					当天记录{" "}
					{ready && !(stale && !sorted.length) && (
						<span className="record-count">{sorted.length}</span>
					)}
					{canFold && (
						<Button
							type="button"
							size="compact"
							tone="quiet"
							className="raw-fold"
							aria-controls="day-records"
							aria-expanded={expanded}
							onClick={() => setExpandedDay(expanded ? null : selectedKey)}
						>
							其中 {folded.size} 段仅原声 · {expanded ? "收起" : "展开"}
						</Button>
					)}
				</h2>
				<TimelineSearch
					key={selectedKey}
					cleanupKey={cleanupKey}
					from={from}
					to={to}
					select={(hit) => {
						const { kind, item_id, source, started_ms, ended_ms, owner } = hit;
						const target = { kind, item_id, source, started_ms, ended_ms };
						const item = owner
							? sorted.find(
									(entry) =>
										entry.id === owner.id &&
										entry.manual_range_id === owner.manual_range_id &&
										entry.started_ms === owner.started_ms &&
										entry.ended_ms === owner.ended_ms &&
										entry.sources === owner.sources,
								)
							: sorted.find(
									(entry) =>
										entry.started_ms < hit.ended_ms &&
										entry.ended_ms > hit.started_ms &&
										(!hit.source ||
											entry.sources === "both" ||
											entry.sources === hit.source),
								);
						if (item) onSelect(item, hit.started_ms, target);
						else
							onSelect(
								{
									id: null,
									manual_range_id: null,
									started_ms: hit.started_ms,
									ended_ms: Math.max(hit.ended_ms, hit.started_ms + 1),
									sources: hit.source ?? "both",
									...owner,
									title: null,
									summary: null,
									revision: null,
									processing_state: "unorganized",
									local_analysis_failures: 0,
									fit_state: null,
									manual_asr_state: null,
									manual_asr_started_ms: null,
									manual_asr_ended_ms: null,
									manual_asr_source: null,
									coarse_segments: [],
									precise_segments: [],
								},
								hit.started_ms,
								target,
							);
					}}
				/>
				<div className="section-actions">
					{onDrafts && drafts.length > 0 && (
						<Button className="draft-count" tone="quiet" onClick={onDrafts}>
							草稿 {drafts.length}
						</Button>
					)}
					<Button
						type="button"
						tone="secondary"
						className="create-event button-with-icon"
						onClick={onCreate}
					>
						<Icon name="plus" /> 新建事件
					</Button>
				</div>
			</div>
			<div className="event-list" id="day-records">
				<LoadBoundary
					ready={ready}
					error={loadError}
					stale={stale}
					retry={onRetry}
					label="当天记录"
				>
					{visible.length === 0
						? !stale && <div className="list-empty">这一天没有记录</div>
						: visible.map((item) => {
								const itemMoments = moments.filter(
									(moment) =>
										moment.anchor_ms >= item.started_ms &&
										moment.anchor_ms < item.ended_ms,
								);
								const count = itemMoments.length;
								const live = item === activeItem;
								const excerpt = cardExcerpt(
									item,
									itemMoments,
									hideCoarse && !live && !item.preview?.text,
								);
								const momentOnly = item.processing_state === "moment_only";
								const raw = rawOnly(item, itemMoments);
								const cleared = clearedAudio(item);
								const hasText = Boolean(item.preview?.text?.trim());
								const waiting = (momentOnly || item.has_moments) && !count;
								const action = momentOnly
									? "查看现场记录"
									: (!item.id || cleared) && hasText
										? "查看转写"
										: !item.id && retainedAudio(item) && !live && !hasText
											? "回听"
											: "查看详情";
								const manualStatus = manualAsrSummary(item);
								const fitIssue =
									item.fit_state &&
									[
										"fit_failed",
										"fit_credentials_unavailable",
										"fit_retrying",
									].includes(item.fit_state)
										? item.fit_state
										: null;
								const processingState = item.processing_state;
								const localIssue = (item.local_analysis_failures ?? 0) > 0;
								const processingIssue = [
									"fit_failed",
									"fit_credentials_unavailable",
									"fit_retrying",
									"asr_failed",
									"partial_asr_failed",
									"analysis_failed",
								].includes(processingState);
								const sourceLabel =
									excerpt.label ||
									(item.processing_state === "moment_only"
										? "时刻记录"
										: item.sources === "both"
											? "双路声音"
											: item.sources === "microphone"
												? "麦克风"
												: "电脑声音");
								return (
									<div
										className="event-line"
										key={`${item.id ?? item.manual_range_id ?? "unorganized"}-${item.started_ms}-${item.ended_ms}-${item.sources}`}
									>
										<time>{time(item.started_ms)}</time>
										<SurfaceButton
											variant="row"
											className={`event-card ${item.id || item.manual_range_id ? "named" : ""} ${live ? "is-recording" : ""}`}
											onClick={(event) => {
												event.currentTarget.focus({ preventScroll: true });
												onSelect(
													item,
													item.started_ms < from ? from : undefined,
												);
											}}
										>
											<div className="event-card-meta">
												<span className="event-card-time">
													{time(item.started_ms)}
													{item.ended_ms - item.started_ms < 60_000 &&
													item.processing_state === "moment_only"
														? ""
														: ` — ${live ? "至今" : item.ended_ms === to ? "24:00" : time(item.ended_ms)}`}
												</span>
												<span className="event-card-source">{sourceLabel}</span>
												{hasDraft(item) && (
													<span className="draft-mark">有草稿</span>
												)}
												{item.workflow?.labels.map((tag) => (
													<span key={tag.id}>{tag.name}</span>
												))}
												{item.workflow?.tag_state === "failed" && (
													<span>打标失败</span>
												)}
												{count > 0 && <span>{count} 条现场记录</span>}
												{waiting && (
													<span>
														{momentsError
															? "现场记录未更新"
															: "正在读取现场记录…"}
													</span>
												)}
												{momentOnly && <span>暂无关联录音</span>}
												{!live && <span className="card-entry">{action}</span>}
												{manualStatus && (
													<span
														className="event-card-task"
														title={manualStatus}
													>
														{manualStatus}
													</span>
												)}
												{localIssue && (
													<span className="event-card-state is-failed">
														部分本地分析失败 · {item.local_analysis_failures} 项
													</span>
												)}
												{fitIssue && fitIssue !== processingState && (
													<span
														className={`event-card-state ${fitIssue === "fit_failed" ? "is-failed" : "is-warning"}`}
													>
														{fitIssue === "fit_failed"
															? "部分整理失败"
															: processingLabel(fitIssue)}
													</span>
												)}
												{(!live || processingIssue) &&
													!raw &&
													!momentOnly &&
													!(
														cleared && processingState === "audio_unavailable"
													) && (
														<span
															className={`event-card-state ${processingIssue ? (processingState.includes("failed") ? "is-failed" : "is-warning") : ""}`}
															title={
																processingState ===
																"fit_credentials_unavailable"
																	? "请重新打开 loppi；若仍失败，请在设置中重新保存云端密钥"
																	: undefined
															}
														>
															{processingLabel(
																processingState,
																item.transcription,
															)}
														</span>
													)}
												{cleared ? (
													<span className="event-card-state is-warning">
														原声已清理
													</span>
												) : (
													audioCoverageLabel(item) && (
														<span
															className="event-card-state is-warning"
															title={audioCoverageLabel(item)}
														>
															录音有缺口
														</span>
													)
												)}
												{live && (
													<span className="event-card-state recording-label">
														正在记录
													</span>
												)}
											</div>
											<h3>
												{item.title ||
													(live
														? "实时记录内容"
														: item.manual_range_id
															? "未命名事件"
															: momentOnly
																? "现场记录"
																: raw
																	? "已保留原声"
																	: hasText
																		? "待整理素材"
																		: itemMoments.length &&
																				!processingIssue &&
																				!localIssue
																			? "现场记录"
																			: "未整理素材")}
											</h3>
											<p
												className={
													excerpt.label ? "" : "event-card-placeholder"
												}
											>
												{raw
													? "暂无转写"
													: waiting && momentOnly
														? "已保存现场记录"
														: cleared && hasText && !item.summary?.trim()
															? item.preview?.text
															: excerpt.text}
											</p>
										</SurfaceButton>
									</div>
								);
							})}
				</LoadBoundary>
			</div>
		</div>
	);
}
