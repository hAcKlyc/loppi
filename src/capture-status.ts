import type { EntrySnapshot } from "./entry-api";
import { pausedSchedule } from "./recording-schedule.ts";

export type CaptureTarget = "system" | "microphone" | "schedule";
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
	issues?: ("microphone" | "system")[];
	systemPermission?: boolean;
	plan?: ReturnType<typeof pausedSchedule>;
};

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
	const detail = snapshot.detail ?? "";
	const control = snapshot.control;
	const sources = [
		state.microphone_recording && "麦克风",
		state.system_recording && "电脑声音",
	]
		.filter(Boolean)
		.join(" · ");
	if (snapshot.appearance === "listening") {
		return {
			tone: "recording",
			label: "正在记录",
			subtitle: sources,
			detail,
			action: control,
		};
	}
	if (
		snapshot.appearance === "partial" ||
		(snapshot.appearance === "interrupted" && !state.storage_paused)
	) {
		const partial = snapshot.appearance === "partial";
		const issues = (["microphone", "system"] as const).filter(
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
			label: partial ? `仅${sources}记录中` : "记录中断",
			subtitle: systemPermission
				? (issues.includes("microphone") ? "麦克风暂不可用 · " : "") +
					permission
				: issues.length
					? `${issues.map((source) => (source === "system" ? "电脑声音" : "麦克风")).join("、")}暂不可用`
					: "检查权限或声音设备",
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
				: state.storage?.audio_quota_reached &&
						state.storage.recycle_audio &&
						!state.storage.recycle_delete_failed &&
						state.storage.can_recycle !== false
					? "等待循环清理释放空间"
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
	const starting =
		state.system_phase === "starting"
			? "电脑声音"
			: state.microphone_phase === "starting"
				? "麦克风"
				: "";
	return {
		tone: "waiting",
		label: sources ? `仅${sources}记录中` : "正在启动",
		subtitle: starting ? `${starting}正在连接` : "等待声音来源就绪",
		detail,
		action: control,
	};
}
