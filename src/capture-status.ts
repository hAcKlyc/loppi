import type { SourceProgress } from "./api";
import type { EntrySnapshot } from "./entry-api";
import { pausedSchedule } from "./recording-schedule.ts";
import { recyclingStatus } from "./recycling.ts";

export const sourceNames = {
	microphone: "麦克风",
	system: "电脑声音",
} as const;
const audioSources = ["microphone", "system"] as const;
export type CaptureSource = (typeof audioSources)[number];
export type CaptureTarget = CaptureSource | "schedule";
export type CaptureStatusAction =
	| "pause"
	| "resume"
	| "start"
	| "settings"
	| "retry";
export type CaptureStatusView = {
	tone: "recording" | "paused" | "waiting" | "warning";
	label: string;
	subtitle: string;
	detail: string;
	action: CaptureStatusAction | null;
	issues?: CaptureSource[];
	saved?: string;
	indexing?: CaptureSource[];
	systemPermission?: boolean;
	plan?: ReturnType<typeof pausedSchedule>;
};

const savedClock = new Intl.DateTimeFormat("zh-CN", {
	hour: "2-digit",
	minute: "2-digit",
	second: "2-digit",
	hourCycle: "h23",
});

export function sourceStatus(progress?: SourceProgress) {
	switch (progress?.stage) {
		case "connecting":
			return "正在连接";
		case "buffering":
			return "收到采样，等待保存";
		case "saved":
			return progress.saved_until_ms
				? `已保存到 ${savedClock.format(progress.saved_until_ms)}`
				: "已保存";
		case "indexing":
			return "音频已保存，时间线更新中";
		case "no_samples":
			return "未收到有效采样，正在重试";
		case "save_stalled":
			return "保存进度停滞，正在重试";
		case "permission_denied":
			return "录制权限已关闭";
		default:
			return "";
	}
}

// The host already projects real capture into appearance/control. This only
// supplies readable main-window copy; it does not infer state from error text.
export function captureStatusView(
	snapshot: EntrySnapshot | null,
	now = Date.now(),
): CaptureStatusView {
	const state = snapshot?.state;
	if (!state || snapshot?.error) {
		return {
			tone: "waiting",
			label: snapshot?.error ? "状态待确认" : "正在连接",
			subtitle: "暂时无法确认记录状态",
			detail: "重新连接后确认当前状态，不会自动开始录音",
			action: "retry",
		};
	}
	const progress = [
		state.microphone_enabled && sourceStatus(state.microphone_progress)
			? `麦克风 · ${sourceStatus(state.microphone_progress)}`
			: "",
		state.system_enabled && sourceStatus(state.system_progress)
			? `电脑声音 · ${sourceStatus(state.system_progress)}`
			: "",
	].filter(Boolean);
	const detail = [snapshot.detail, ...progress].filter(Boolean).join("\n");
	const control = snapshot.control;
	const sources = [
		state.microphone_recording && "麦克风",
		state.system_recording && "电脑声音",
	]
		.filter(Boolean)
		.join(" · ");
	const saved = [
		state.microphone_recording
			? state.microphone_progress?.saved_until_ms
			: null,
		state.system_recording ? state.system_progress?.saved_until_ms : null,
	].filter((time): time is number => typeof time === "number" && time > 0);
	const savedText = saved.length
		? `已保存到 ${savedClock.format(Math.min(...saved))}`
		: "";
	const singleSource = progress.length
		? `仅${sources}录制中`
		: `仅${sources}记录中`;
	const indexing = audioSources.filter(
		(source) =>
			state[`${source}_enabled`] &&
			state[`${source}_recording`] &&
			state[`${source}_progress`]?.stage === "indexing",
	);
	if (snapshot.appearance === "listening") {
		return {
			tone: "recording",
			label: savedText
				? state.microphone_recording && state.system_recording
					? "双路录制中"
					: `${sources}录制中`
				: "正在记录",
			subtitle: savedText || sources,
			indexing,
			detail,
			action: control,
		};
	}
	if (
		snapshot.appearance === "partial" ||
		(snapshot.appearance === "interrupted" && !state.storage_paused)
	) {
		const partial = snapshot.appearance === "partial";
		const issues = audioSources.filter(
			(source) =>
				state[`${source}_enabled`] &&
				state[`${source}_phase`] === "unavailable",
		);
		// Device diagnostics can contain private or localized text. Use the Core flag.
		const permission = "电脑声音录制授权需要重新验证";
		const systemPermission =
			issues.includes("system") && state.system_permission_recheck === true;
		return {
			tone: "warning",
			systemPermission,
			label: partial ? singleSource : "记录中断",
			subtitle: issues.length
				? issues
						.map((source) => {
							if (source === "system" && systemPermission) return permission;
							const name = sourceNames[source];
							const reason = sourceStatus(state[`${source}_progress`]);
							return reason ? `${name} · ${reason}` : `${name}暂不可用`;
						})
						.join(" · ")
				: "检查权限或声音设备",
			saved: savedText,
			indexing,
			detail,
			issues,
			action: partial ? control : issues.length ? null : "settings",
		};
	}
	if (snapshot.appearance === "interrupted") {
		return {
			tone: "warning",
			label: state.storage?.system_disk_low
				? state.storage.disk_space_known
					? "系统盘空间不足"
					: "磁盘状态未知"
				: state.storage?.audio_quota_reached
					? "音频配额已满"
					: state.storage_paused
						? "空间不足"
						: "记录中断",
			subtitle: state.storage?.system_disk_low
				? "空间稳定恢复后自动续录"
				: state.storage?.audio_quota_reached
					? recyclingStatus(state.storage)
					: state.storage_paused
						? "清理空间后继续"
						: "检查权限或声音设备",
			detail,
			action: "settings",
		};
	}
	if (snapshot.appearance === "sleeping") {
		if (state.storage_paused && state.storage_recoverable) {
			return {
				tone: "paused",
				label: "已暂停",
				subtitle: "空间已恢复，可继续记录",
				detail,
				action: control,
			};
		}
		const plan = state.paused_intent
			? pausedSchedule(state.recording_schedule, now)
			: undefined;
		return {
			tone: "paused",
			label: !state.paused_intent
				? "未开始"
				: state.recording_schedule?.paused_by_schedule
					? state.recording_schedule.enabled
						? "已按计划暂停"
						: "已暂停"
					: "已手动暂停",
			subtitle: plan?.subtitle ?? "准备好后，开始记录",
			plan,
			detail,
			action: control,
		};
	}
	if (
		state.microphone_phase === "stopping" ||
		state.system_phase === "stopping"
	) {
		return {
			tone: "waiting",
			label: "正在暂停",
			subtitle: "等待声音记录停止",
			detail,
			action: null,
		};
	}
	if (state.capture_blocker === "maintenance") {
		return {
			tone: "waiting",
			label: "正在整理",
			subtitle: "处理完成后恢复记录",
			detail,
			action: null,
		};
	}
	if (["query_only", "session_stopped"].includes(state.capture_blocker)) {
		return {
			tone: "paused",
			label: "尚未开始",
			subtitle: "继续记录这一刻",
			detail,
			action: control,
		};
	}
	if (
		["model_not_ready", "setup_incomplete", "sources_disabled"].includes(
			state.capture_blocker,
		)
	) {
		return {
			tone: "waiting",
			label: "尚未就绪",
			subtitle: "在设置中完成准备",
			detail,
			action: "settings",
		};
	}
	const buffering = audioSources.filter(
		(source) =>
			state[`${source}_enabled`] &&
			state[`${source}_progress`]?.stage === "buffering",
	);
	const starting =
		state.system_phase === "starting"
			? "电脑声音"
			: state.microphone_phase === "starting"
				? "麦克风"
				: "";
	return {
		tone: "waiting",
		label: sources ? singleSource : buffering.length ? "正在保存" : "正在启动",
		subtitle: buffering.length
			? `${buffering.map((source) => sourceNames[source]).join("、")}收到采样，等待保存`
			: starting
				? `${starting}正在连接`
				: "等待声音来源就绪",
		saved: savedText,
		indexing,
		detail,
		action: control,
	};
}
