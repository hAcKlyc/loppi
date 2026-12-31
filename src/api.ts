import { invoke, isTauri } from "@tauri-apps/api/core";

export type Source = "microphone" | "system";
export type Sources = Source | "both";
export type CloudProvider = "llm" | "asr";

const errorLabels: Record<string, string> = {
	audio_unavailable: "没有可重新识别的保留原声",
	task_not_retryable: "任务已变化，请刷新智能分析后重试",
	invalid_schedule: "请选择不同的开始和停止时间",
	range_no_audio: "所选时间没有可精转的原声",
	range_invalid: "请选择有效的精转时间和声音来源",
	invalid_time_range: "请选择有效的时间范围",
	invalid_calendar_range: "请选择有效的日期范围",
	detail_window_changed: "记录范围已变化，请重新定位",
	invalid_transcript_page: "转录分页参数无效，请重新打开详情",
	event_not_found: "事件已删除，请返回时间线重新选择",
	query_timeout: "记录查询超时，请稍后重试",
	read_busy: "记录读取繁忙，请稍后重试",
	db_locked: "记录正在更新，请稍后重试",
	query_failed: "记录查询失败，请查看诊断日志",
	core_transport: "无法读取本地服务响应，请稍后重试",
	revision_conflict: "内容已更新，请重新确认后再试",
	voice_sample_invalid: "声纹样例未更新，请核对最新资料后重试",
	setup_incomplete: "请先完成云端服务设置",
	model_not_ready: "本地语音模型尚未准备好",
	storage_limit: "录音空间已满，请在设置中清理或调整上限",
	source_disabled: "这个声音来源尚未开启",
	source_busy: "声音来源正在切换，请稍后再试",
	playback_unavailable: "原声读取失败，请检查素材或稍后重试",
	playback_exclusion_unavailable:
		"回放保护尚未就绪，请稍后重试，或先暂停电脑声音录制",
	event_detail_unavailable: "事件已变化，请返回时间线重新选择",
	range_detail_unavailable: "这段素材已变化，请重新选择",
	cleanup_preview_invalid: "清理预览已过期，请重新查看影响范围",
	cleanup_invalid: "清理范围已变化，请重新确认",
	cleanup_failed: "清理未完成，请稍后重试",
	cleanup_cancelled: "已取消清除全部数据",
	asr_upload_scope_changed: "当前范围已变化，不能补发原音频",
	asr_submit_account_unverified: "无法确认原精转请求的账号，未补发音频",
	export_failed: "导出未完成，请检查目标位置后重试",
	screenshot_scope_changed: "截图设置已变化，请重新核对后截图",
	system_audio_retry_unavailable: "电脑声音状态已变化，请重新检查",
	screenshot_unavailable: "暂时无法读取这张截图",
	screenshot_failed: "截屏未完成，请重试",
	screenshot_desktop_unavailable:
		"当前桌面无法截图，请解锁 Windows 并保持桌面可见后重试",
	screenshot_window_owner: "截图窗口已变化，请重新打开入口后重试",
	screenshot_timeout: "截屏超时，请重试",
	protocol_version: "应用组件版本不一致，请重新打开 loppi",
	provider_transport: "无法连接云端服务，请检查网络后重试",
	provider_verification_failed: "密钥验证未通过，请检查后重试",
	provider_verification_timeout: "云端验证超时，请稍后重试",
};

export function isEventStale(error: unknown): boolean {
	const message = error instanceof Error ? error.message : String(error);
	return (
		message.startsWith("event_invalid:") &&
		(message.includes("event revision conflict") ||
			message.includes("event not found"))
	);
}

export function userError(error: unknown): string {
	const message = error instanceof Error ? error.message : String(error);
	const code = /^([a-z_0-9]+):/.exec(message)?.[1];
	if (code === "provider_http_401") return "API Key 无效或已失效";
	if (code === "provider_http_402") return "云端账号余额不足，请充值后重试";
	if (code === "provider_http_403") return "API Key 无权使用这项服务";
	if (code === "provider_http_429") return "云端服务请求过多，请稍后重试";
	if (code?.startsWith("provider_http_"))
		return "云端服务暂时无法验证，请稍后重试";
	if (/^(keychain|credential)_save_/.test(message))
		return "无法将密钥保存到系统安全存储，请稍后重试";
	if (/^(keychain|credential)_read_/.test(message))
		return "无法读取系统安全存储中的密钥，请重新打开 loppi；若仍失败，请在设置中重新保存密钥";
	if (code === "reorganization_invalid") {
		if (message.includes("no_coarse_text")) return "这段时间暂无可整理的文字";
		if (message.includes("future_range")) return "请选择已经发生的时间范围";
		return "无法提交整理，请检查名称、时间和声音来源";
	}
	if (code === "event_invalid") {
		if (message.includes("event_completion_future_range"))
			return "结束时间不能晚于当前时间";
		if (message.includes("event_completion_pending"))
			return "这个事件正在重新整理，可在智能分析查看";
		if (message.includes("no_coarse_text"))
			return "这段时间暂无可重新整理的文字";

		if (isEventStale(error)) {
			return "事件已更新，请在时间线查看最新内容后再试";
		}
		return message.includes("overlaps another named event")
			? "时间与已有事件重叠，请调整边界或先编辑已有事件"
			: "事件操作未完成，请检查时间和声音来源";
	}
	return (code && errorLabels[code]) || message.replace(/^Error:\s*/, "");
}

export function processingLabel(
	value: string,
	progress?: TimelineItem["transcription"],
): string {
	if (
		(value === "partial_transcript" || value === "no_transcript") &&
		progress
	) {
		const reasons = [];
		if (progress.empty > 0) reasons.push(`${progress.empty} 段无文字`);
		if (progress.boundary_clipped) reasons.push("边界处文字待核对");
		if (reasons.length) return `精转完成 · ${reasons.join(" · ")}`;
	}
	switch (value) {
		case "raw_audio":
			return "原声已保留";
		case "moment_only":
			return "时刻记录";
		case "unorganized":
			return "未整理";
		case "fitting":
			return "整理中";
		case "pending_fit":
			return "待整理";
		case "fit_failed":
			return "事件整理失败";
		case "fit_credentials_unavailable":
			return "整理受阻 · 无法读取密钥";
		case "fit_retrying":
			return "整理异常 · 等待重试";
		case "analysis_failed":
			return "本地语音分析失败";
		case "settling_asr":
			return "等待事件稳定";
		case "asr_skipped":
			return "按规则跳过精转";
		case "pending_asr":
			return "待精转";
		case "transcribing":
			return "精转中";
		case "asr_failed":
			return "精转失败";
		case "partial_asr_failed":
			return "部分精转失败 · 已完成文字保留";
		case "transcribed":
			return "精转完成";
		case "partial_transcript":
			return "精转完成 · 部分文字不可用";
		case "partial_audio":
			return "音频不完整";
		case "audio_unavailable":
			return "无可用原声";
		case "no_transcript":
			return "精转完成 · 无可识别文字";
		default:
			return "待处理";
	}
}

export function manualAsrLabel(value: string): string {
	switch (value) {
		case "pending":
			return "待精转";
		case "processing":
		case "submitted":
			return "精转中";
		case "complete":
			return "精转完成";
		case "failed":
			return "精转失败";
		case "no_transcript":
			return "无可识别文字";
		default:
			return "精转待处理";
	}
}

export interface RecordingSchedule {
	enabled: boolean;
	start_minute: number;
	stop_minute: number;
	weekday_mask?: number;
	paused_by_schedule: boolean;
	next_at_ms: number | null;
	next_start_ms?: number | null;
	next_action: "start" | "stop" | null;
	error: string | null;
}

export type AttentionKind =
	| "audio_quota"
	| "system_disk"
	| "system_audio"
	| "microphone"
	| "cloud_llm"
	| "cloud_asr"
	| "setup"
	| "models";

export interface SourceProgress {
	stage:
		| "idle"
		| "connecting"
		| "buffering"
		| "saved"
		| "indexing"
		| "no_samples"
		| "save_stalled"
		| "permission_denied";
	saved_until_ms: number | null;
	confirmed_until_ms: number | null;
	active_without_progress_ms: number;
}

export interface ServiceState {
	cleanup_generation?: number;
	recording_schedule: RecordingSchedule;
	revision: number;
	enabled_intent: boolean;
	paused_intent: boolean;
	storage_paused: boolean;
	storage_recoverable?: boolean;
	attention_navigation?: { clicked_ms: number; kind: AttentionKind };
	storage?: {
		system_disk_low: boolean;
		audio_quota_reached: boolean;
		recycle_audio: boolean;
		disk_space_known: boolean;
		can_recycle: boolean | null;
		recycling_phase?:
			| "scanning"
			| "ready"
			| "busy"
			| "deleting"
			| "protected"
			| "unavailable"
			| "failed"
			| "delete_failed"
			| "stale"
			| null;
		recycling_observed_ms?: number | null;
		recycling_stalled?: boolean;
		last_released_ms?: number | null;
		last_released_bytes?: number;
		pending_recycle_bytes: number;
		recycle_delete_failed: boolean;
		recycle_delete_denied?: boolean;
		last_recycled: {
			started_ms: number;
			ended_ms: number;
			committed_ms: number;
			bytes: number;
			physical_deletion_pending: boolean;
		} | null;
	};
	audio_used_bytes: number;
	audio_limit_bytes: number;
	disk_free_bytes: number;
	storage_warning: boolean;
	microphone_enabled: boolean;
	system_enabled: boolean;
	microphone_progress?: SourceProgress;
	system_progress?: SourceProgress;
	microphone_recording: boolean;
	system_recording: boolean;
	microphone_phase:
		| "disabled"
		| "idle"
		| "starting"
		| "recording"
		| "stopping"
		| "unavailable";
	system_phase:
		| "disabled"
		| "idle"
		| "starting"
		| "recording"
		| "stopping"
		| "unavailable";
	capture_blocker:
		| "none"
		| "sources_disabled"
		| "model_not_ready"
		| "setup_incomplete"
		| "query_only"
		| "session_stopped"
		| "maintenance"
		| "storage_limit"
		| "source_unavailable";
	microphone_reason: string | null;
	system_reason: string | null;
	system_permission_recheck?: boolean;
	capture_state:
		| "not_ready"
		| "stopped"
		| "starting"
		| "stopping"
		| "paused"
		| "recording";
	reason: string | null;
}

export interface CoarseSegment {
	id: string;
	source: Source;
	started_ms: number;
	ended_ms: number;
	text: string;
}

export interface PreciseSegment extends CoarseSegment {
	speaker: string | null;
	original_text: string | null;
	corrected: boolean;
	person_id: string | null;
	person_name: string | null;
	person_origin: string | null;
	revision: number;
	speaker_revision: number;
}

export interface TimelineItem {
	workflow?: import("./workflow-api").EventWorkflow;
	completed_ms?: number | null;
	completion_state?: string | null;
	transcription?: {
		total: number;
		complete: number;
		empty: number;
		boundary_clipped: boolean;
		empty_ranges?: { source: Source; started_ms: number; ended_ms: number }[];
	} | null;
	summary?: string | null;
	id: string | null;
	manual_range_id: string | null;
	started_ms: number;
	ended_ms: number;
	title: string | null;
	sources: Sources;
	revision: number | null;
	fit_state: string | null;
	processing_state: string;
	has_audio?: boolean;
	has_moments?: boolean;
	audio_coverage?: {
		source: Source;
		duration_ms: number;
		interval_count: number;
		reasons: string[];
	}[];
	local_analysis_failures?: number;
	manual_asr_state: string | null;
	manual_asr_started_ms: number | null;
	manual_asr_ended_ms: number | null;
	manual_asr_source: Source | null;
	recording_sources?: Source[];
	preview?: { text: string; source: Source; is_precise: boolean } | null;
	coarse_segments: CoarseSegment[];
	precise_segments: PreciseSegment[];
}

export function manualAsrSummary(item: TimelineItem): string | null {
	if (!item.manual_asr_state) return null;
	if (
		item.manual_asr_started_ms == null ||
		item.manual_asr_ended_ms == null ||
		item.manual_asr_source == null
	) {
		return manualAsrLabel(item.manual_asr_state);
	}
	const source = item.manual_asr_source === "system" ? "电脑声音" : "麦克风";
	return `${source} ${time(item.manual_asr_started_ms)}—${time(item.manual_asr_ended_ms)} ${manualAsrLabel(item.manual_asr_state)}`;
}

export interface TimeGap {
	source: Source;
	started_ms: number;
	ended_ms: number;
	reason: string;
}

export type LocalSpeaker = {
	group_id: string;
	segment_id: string;
	name: string;
	anonymous: boolean;
	revision: number;
};

export interface Person {
	id: string;
	display_name: string;
	sample_count: number;
	enrollment_pending?: boolean;
	created_ms: number;
	revision: number;
}

export interface VoiceSample {
	id: string;
	person_id: string;
	source: Source;
	started_ms: number;
	ended_ms: number;
	model_version: string;
	created_ms: number;
	revision: number;
	parts?: { started_ms: number; ended_ms: number }[];
	audio_available?: boolean | null;
}

export interface ReviewItem {
	id: string;
	kind: "text" | "speaker";
	original_segment_id: string;
	source: Source;
	started_ms: number;
	ended_ms: number;
	text: string | null;
	person_id: string | null;
	person_name: string | null;
	revision: number;
}

export interface CloudQueue {
	checking?: boolean;
	progress?: {
		revision: number;
		in_flight: boolean;
		saving: boolean;
		local_saving: boolean;
		ready: number;
		oldest_wait_ms: number | null;
		waiting_input: number;
		deferred: number;
		cooldown_ms: number;
	};
	provider: CloudProvider;
	configured: boolean;
	paused: boolean;
	blocked_reason?: string | null;
	pending: number;
	processing: number;
	failed: number;
}

export interface CloudTask {
	id: string;
	provider: CloudProvider;
	target_kind: string;
	target_id: string;
	source: Source | null;
	sources?: Sources;
	started_ms: number;
	ended_ms: number;
	state: string;
	error_code: string | null;
	manual: boolean;
}

export interface CleanupImpact {
	created_ms: number;
	has_content: boolean;
	coarse_jobs: number;
	cloud_jobs: number;
	corrections: number;
	speaker_bindings: number;
	people: {
		id: string;
		name: string;
		removed: boolean;
		outside_bindings: number;
		outside_history: number;
	}[];
	notes: number;
	events: {
		id: string;
		title: string;
		removed: boolean;
		summary_invalidated: boolean;
		adjacent: boolean;
		labels: { id: string; name: string }[];
	}[];
	runs: {
		id: string;
		event_id: string;
		title: string;
		name: string;
		completed: boolean;
		started_ms: number;
		ended_ms: number;
	}[];
	boundaries: {
		id: string;
		source: Source;
		started_ms: number;
		ended_ms: number;
		precise: boolean;
	}[];
}

export interface CleanupPreview {
	impact?: CleanupImpact;
	token: string;
	mode: "raw_audio" | "all_data";
	from_ms: number;
	to_ms: number;
	sources: Sources;
	audio_blocks: number;
	audio_bytes: number;
	coarse_segments: number;
	precise_segments: number;
	voice_samples: number;
	asr_tasks_awaiting_upload: number;
	voice_extractions_awaiting_audio: number;
	affected_event_count: number;
	affected_events: string[];
	moment_count: number;
	screenshot_count: number;
	overlap_may_remove_whole_sentences: boolean;
	voice_features_retained: boolean;
}

export interface Moment {
	id: string;
	kind: "mark" | "comment" | "screenshot";
	anchor_ms: number;
	created_ms: number;
	captured_ms: number | null;
	text: string | null;
	ocr_text: string | null;
	ocr_state: "complete" | "failed" | null;
	image_summary?: string | null;
	image_transcript?: string | null;
	image_state?: string | null;
}

export type CoreRequest = { type: string; [key: string]: unknown };
export type CoreResponse = { type: string; id: string; [key: string]: unknown };

export async function core<T extends CoreResponse = CoreResponse>(
	request: CoreRequest,
	requestId?: string,
): Promise<T> {
	if (!isTauri()) throw new Error("请在 loppi 桌面应用中查看记录");
	const id = requestId ?? crypto.randomUUID();
	const started = performance.now();
	try {
		const response = await invoke<T>("core_request", {
			request,
			requestId: id,
		});
		if (response.type === "error") {
			throw new Error(`${String(response.code)}: ${String(response.message)}`);
		}
		return response;
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		const code = /^([a-z_0-9]+):/.exec(message)?.[1] ?? "core_transport";
		// Only metadata: never dump request arguments, transcripts or provider bodies.
		console.warn("loppi_core_request_failed", {
			command: request.type,
			request_id: id,
			code,
			duration_ms: Math.round(performance.now() - started),
		});
		throw new Error(
			code === "core_transport" ? `core_transport: ${message}` : message,
		);
	}
}

// Never replay an ambiguous write. A missing ID is sufficient to reconcile
// a lost acknowledgement or a concurrent delete; other failures are visible.
export async function deleteEvent(id: string, revision: number) {
	let stale = false;
	try {
		const result = await core({
			type: "delete_event",
			event_id: id,
			expected_revision: revision,
		});
		if (result.type === "events_changed") return "removed";
	} catch (error) {
		stale = isEventStale(error);
		if (
			!stale &&
			!(error instanceof Error && error.message.startsWith("core_transport:"))
		)
			throw error;
	}
	try {
		await core({ type: "event_detail", event_id: id, offset: 0, limit: 1 });
	} catch (error) {
		if (error instanceof Error && error.message.startsWith("event_not_found:"))
			return "removed";
	}
	return stale ? "stale" : "uncertain";
}

/** A single Core snapshot. The day map and draft resolution can explicitly
 * opt in to additional material, but it is never part of the record list. */
export type TimelineDay = {
	items: TimelineItem[];
	materials: TimelineItem[];
	gaps: TimeGap[];
};

export async function timelineDay(
	from_ms: number,
	to_ms: number,
	scope: "records" | "with-materials" = "records",
): Promise<TimelineDay> {
	const {
		items,
		materials = [],
		gaps,
	} = await core<{
		type: "timeline";
		id: string;
		items: TimelineItem[];
		materials?: TimelineItem[];
		gaps: TimeGap[];
	}>({
		type: "timeline",
		from_ms,
		to_ms,
		include_materials: scope === "with-materials",
	});
	return { items, materials, gaps };
}

export type CalendarDays = { days: number[]; material_days?: number[] };

export function calendarDays(boundaries: number[]): Promise<CalendarDays> {
	return core<CalendarDays & { type: "calendar_days"; id: string }>({
		type: "calendar_days",
		boundaries,
	});
}

type CleanupObservation = {
	type: "cleanup_result";
	id: string;
	accepted: boolean;
	result: CoreResponse | null;
};

export async function cleanupResult(previewToken: string) {
	return core<CleanupObservation>({
		type: "cleanup_result",
		preview_token: previewToken,
	});
}

export async function queueCleanup(
	previewToken: string,
	allData: boolean,
	summary: string,
): Promise<"accepted" | "unknown"> {
	let response: CoreResponse;
	try {
		response = await invoke<CoreResponse>("cleanup_request", {
			summary,
			request: {
				type: "queue_cleanup",
				preview_token: previewToken,
				confirmed_all_data: allData,
			},
		});
	} catch (error) {
		if (!String(error).includes("cleanup_ack_unknown:")) throw error;
		// The result observer already has the token. A lost reply leaves it
		// watching the same confirmation and cannot trigger another request.
		return "unknown";
	}
	if (response.type === "error") {
		throw new Error(`${String(response.code)}: ${String(response.message)}`);
	}
	if (response.type === "cleanup_result") {
		const rejection = (response as CleanupObservation).result;
		if (rejection?.type === "error")
			throw new Error(
				`${String(rejection.code)}: ${String(rejection.message)}`,
			);
	}
	if (response.type !== "accepted" || response.object_id !== previewToken) {
		return "unknown";
	}
	return "accepted";
}

export function dayBounds(date: Date): [number, number] {
	const start = new Date(
		date.getFullYear(),
		date.getMonth(),
		date.getDate(),
	).getTime();
	const end = new Date(
		date.getFullYear(),
		date.getMonth(),
		date.getDate() + 1,
	).getTime();
	return [start, end];
}

export function addDays(date: Date, days: number): Date {
	return new Date(date.getFullYear(), date.getMonth(), date.getDate() + days);
}

export function time(timestamp: number): string {
	return new Intl.DateTimeFormat("zh-CN", {
		hour: "2-digit",
		minute: "2-digit",
		hour12: false,
	}).format(timestamp);
}

export function dateTitle(date: Date): string {
	return `${date.getMonth() + 1}月${date.getDate()}日`;
}

export function audioCoverageLabel(item: TimelineItem): string {
	const reasons: Record<string, string> = {
		machine_sleep: "电脑休眠",
		source_start_gap: "恢复启动",
		source_failure: "录音中断",
		callback_gap: "音频采集丢失",
		interrupted_seal: "音频封存中断",
		interrupted_tail: "录音中断",
		manual_pause: "手动暂停",
		schedule_pause: "定时暂停",
		storage_limit: "空间不足",
		source_disabled: "声源关闭",
		cleared_audio: "原声已清理",
		cleared_all_data: "数据已清理",
		audio_unavailable: "原声不可用",
		sleep_or_clock_gap: "休眠或时钟变化",
	};
	return (item.audio_coverage ?? [])
		.map(
			(c) =>
				`${c.source === "microphone" ? "麦克风" : "电脑声音"}：${c.interval_count} 段录音缺口，共 ${(c.duration_ms / 1000).toFixed(3)} 秒（${c.reasons.map((r) => reasons[r] ?? "其他录音缺口").join("、")}）`,
		)
		.join("；");
}

// Uncertain operations survive drawer recreation within this WebView. Reusing
// the original packet also preserves the receipt fingerprint after a refresh.
const speakerOperations = new Map<
	string,
	{ id: string; request: CoreRequest }
>();
export class SpeakerMutation {
	async submit<T extends CoreResponse = CoreResponse>(
		request: CoreRequest,
	): Promise<T> {
		const {
			expected_revision: _revision,
			target_revision: _target,
			...intent
		} = request;
		const fingerprint = JSON.stringify(intent);
		let operation = speakerOperations.get(fingerprint);
		if (!operation) {
			operation = { id: crypto.randomUUID(), request };
			speakerOperations.set(fingerprint, operation);
		}
		try {
			const result = await core<T>(operation.request, operation.id);
			speakerOperations.delete(fingerprint);
			return result;
		} catch (error) {
			if (!String(error).includes("core_transport:"))
				speakerOperations.delete(fingerprint);
			throw error;
		}
	}
}
