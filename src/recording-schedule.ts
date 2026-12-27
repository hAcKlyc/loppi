import type { RecordingSchedule } from "./api";

export const SCHEDULE_WEEKDAYS = ["一", "二", "三", "四", "五", "六", "日"];
export const ALL_SCHEDULE_WEEKDAYS = 0x7f;

export function scheduleTime(minute: number): string {
	return `${String(Math.floor(minute / 60)).padStart(2, "0")}:${String(minute % 60).padStart(2, "0")}`;
}
export function scheduleMinute(value: string): number | null {
	if (!/^([01]\d|2[0-3]):[0-5]\d$/.test(value)) return null;
	const [hour, minute] = value.split(":").map(Number);
	return hour * 60 + minute;
}
export function scheduleSummary(schedule: RecordingSchedule): string {
	const mask = schedule.weekday_mask ?? ALL_SCHEDULE_WEEKDAYS;
	const days =
		mask === ALL_SCHEDULE_WEEKDAYS
			? "每天"
			: mask === 0x1f
				? "周一至周五"
				: mask === 0x60
					? "周末"
					: `周${SCHEDULE_WEEKDAYS.filter((_, index) => mask & (1 << index)).join("、")}`;
	const stop = schedule.stop_minute < schedule.start_minute ? "次日 " : "";
	return `${days} · ${scheduleTime(schedule.start_minute)}–${stop}${scheduleTime(schedule.stop_minute)}`;
}
export function nextScheduleAction(schedule?: RecordingSchedule): string {
	if (!schedule?.enabled) return "定时录制未启用";
	if (schedule.error) return "暂时无法确定下次时间，请检查系统时间";
	if (schedule.next_at_ms == null) return "正在读取下次时间";
	const at = new Date(schedule.next_at_ms);
	return `下一次 ${at.toLocaleString("zh-CN", { weekday: "short", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hour12: false })} ${schedule.next_action === "start" ? "开始" : "停止"}录制`;
}

// Format the Core's next start in the local calendar. Never approximate it
// from a stop, a weekday mask, or a fixed number of hours across a DST change.
function localPlanTime(ms: number, now: number) {
	const at = new Date(ms);
	const today = new Date(now);
	const tomorrow = new Date(now);
	tomorrow.setDate(today.getDate() + 1);
	const date =
		at.toDateString() === today.toDateString()
			? "今天"
			: at.toDateString() === tomorrow.toDateString()
				? "明天"
				: `${at.getFullYear() === today.getFullYear() ? "" : `${at.getFullYear()} 年 `}${at.getMonth() + 1} 月 ${at.getDate()} 日（周${SCHEDULE_WEEKDAYS[(at.getDay() + 6) % 7]}）`;
	return `${date} ${scheduleTime(at.getHours() * 60 + at.getMinutes())}`;
}

export function pausedSchedule(schedule?: RecordingSchedule, now = Date.now()) {
	if (schedule?.enabled == null)
		return { subtitle: "计划状态待确认", check: true };
	if (!schedule.enabled) return { subtitle: "定时录制已关闭" };
	const start =
		schedule.next_start_ms ??
		(schedule.next_action === "start" ? schedule.next_at_ms : null);
	if (
		schedule.error ||
		start == null ||
		start <= now ||
		!Number.isFinite(new Date(start).getTime())
	) {
		return { subtitle: "计划仍开启 · 下次自动开录时间待确认", check: true };
	}
	const stop = schedule.next_action === "stop" ? schedule.next_at_ms : null;
	const when = localPlanTime(start, now);
	return {
		subtitle: `下次自动开录 ${when}`,
		when,
		stop:
			stop != null && stop > now && stop < start
				? `${localPlanTime(stop, now)} 计划停止，届时保持暂停`
				: undefined,
	};
}
