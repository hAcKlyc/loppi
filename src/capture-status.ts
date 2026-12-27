import type { SourceProgress } from "./api";
import type { EntrySnapshot } from "./entry-api";
import { nextScheduleAction } from "./recording-schedule.ts";
import { recyclingStatus } from "./recycling.ts";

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
	const buffering = [state.microphone_progress, state.system_progress].some(
		(p) => p?.stage === "buffering",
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
			detail,
			action: control,
		};
	}
	if (snapshot.appearance === "partial") {
		return {
			tone: "warning",
			label: progress.length ? `仅${sources}录制中` : "部分记录",
			subtitle: savedText || `${sources}仍在记录`,
			detail,
			action: control,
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
		return {
			tone: "paused",
			label: state.paused_intent
				? state.recording_schedule?.paused_by_schedule
					? "定时暂停"
					: "已暂停"
				: "未开始",
			subtitle: state.paused_intent
				? state.recording_schedule?.paused_by_schedule
					? nextScheduleAction(state.recording_schedule)
					: "声音记录已暂停"
				: "准备好后，开始记录",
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
	return {
		tone: "waiting",
		label: buffering ? "正在保存" : "正在连接",
		subtitle: buffering ? "收到采样，等待保存" : "等待声音来源就绪",
		detail,
		action: control,
	};
}
