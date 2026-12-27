import {
	type CleanupImpact,
	type CleanupPreview,
	dayBounds,
	type Sources,
	type TimelineItem,
	userError,
} from "./api";

export type Range = Pick<CleanupPreview, "from_ms" | "to_ms" | "sources">;
export type Mode = CleanupPreview["mode"];
export type CleanupSelection = Range & { mode: Mode };
export type CleanupObserver = (
	token: string,
	phase: "confirming" | "accepted" | "unknown" | "rejected",
	selection: CleanupSelection,
) => void;
export type Review = CleanupPreview & { impact: CleanupImpact; drafts: number };
export type Scope = "day" | "selection" | "custom" | "all";
export type DataEntry = {
	kind: "cleanup" | "export";
	item?: TimelineItem;
	retry?: CleanupSelection;
};

export const modeName = { raw_audio: "只清原声", all_data: "清除全部数据" };
export const sourceName = {
	both: "双路声音",
	microphone: "仅麦克风",
	system: "仅电脑声音",
};
const pad = (v: number) => String(v).padStart(2, "0");

export function dateInput(ts: number) {
	const d = new Date(ts);
	if (!Number.isFinite(d.getTime())) return "";
	return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}${d.getMilliseconds() ? `.${String(d.getMilliseconds()).padStart(3, "0")}` : ""}`;
}

// datetime-local has no offset. Keep each untouched endpoint as an instant,
// including the second occurrence of a time during a DST rollback.
function parseLocal(value: string | number, original?: number) {
	if (typeof value === "number") return value;
	if (original !== undefined && dateInput(original) === value) return original;
	if (!value) return Number.NaN;
	const ts = new Date(value).getTime();
	// Date normalizes skipped DST hours. Do not silently change the selection.
	return dateInput(ts).slice(0, 16) === value.slice(0, 16) ? ts : Number.NaN;
}

export function readRange(
	scope: Scope,
	date: Date,
	entry: DataEntry,
	from: string | number,
	to: string | number,
	sources: Sources,
	now: number,
): Range {
	if (scope === "all") return { from_ms: 0, to_ms: now, sources: "both" };
	if (scope === "selection" && entry.item) {
		return {
			from_ms: entry.item.started_ms,
			to_ms: entry.item.ended_ms,
			sources: entry.item.sources,
		};
	}
	if (scope === "day") {
		const [a, b] = dayBounds(date);
		return { from_ms: a, to_ms: Math.min(b, now), sources };
	}
	return {
		from_ms: parseLocal(from, entry.retry?.from_ms ?? entry.item?.started_ms),
		to_ms: parseLocal(to, entry.retry?.to_ms ?? entry.item?.ended_ms),
		sources,
	};
}

export function invalid(range: Range, now: number) {
	const { from_ms, to_ms } = range;
	if (
		!Number.isSafeInteger(from_ms) ||
		!Number.isSafeInteger(to_ms) ||
		from_ms < 0
	)
		return "请填写有效的本地时间";
	if (to_ms <= from_ms) return "结束时间必须晚于开始时间";
	if (to_ms > now) return "结束时间不能晚于现在";
	return "";
}

const dayLabel = (value: string) => value.slice(0, 10).replace(/-/g, "/");
function offsetIfRepeated(ms: number, local: string) {
	const offset = new Date(ms).getTimezoneOffset();
	const repeated = [-86400000, 86400000].some((delta) => {
		const alternate = new Date(ms + delta).getTimezoneOffset();
		return (
			alternate !== offset &&
			dateInput(ms + (alternate - offset) * 60000) === local
		);
	});
	if (!repeated) return "";
	const absolute = Math.abs(offset);
	return ` UTC${offset > 0 ? "-" : "+"}${pad(Math.floor(absolute / 60))}:${pad(absolute % 60)}`;
}

export function rangeText(range: Range, scope: Scope) {
	const a = dateInput(range.from_ms);
	const b = dateInput(range.to_ms);
	if (!a || !b) return "请选择有效的时间范围";
	const endTime = b.slice(11) + offsetIfRepeated(range.to_ms, b);
	if (scope === "all") return `全部历史 · 截至 ${dayLabel(b)} ${endTime}`;
	if (scope === "day" && b.endsWith("T00:00:00")) {
		return `${dayLabel(a)} 00:00 至 ${dayLabel(b)} 00:00`;
	}
	return `${dayLabel(a)} · ${a.slice(11)}${offsetIfRepeated(range.from_ms, a)} 至 ${dayLabel(a) === dayLabel(b) ? "" : `${dayLabel(b)} `}${endTime}`;
}

export function summary(range: Range, scope: Scope, mode?: Mode) {
	const d = new Date(range.from_ms);
	const text =
		scope === "day"
			? `${d.getMonth() + 1} 月 ${d.getDate()} 日`
			: scope === "selection"
				? "当前记录"
				: scope === "all"
					? "全部历史"
					: "自定时间";
	return `${text} · ${range.sources === "both" ? "双路" : sourceName[range.sources]}${mode ? ` · ${modeName[mode]}` : ""}`;
}

// Missing fields from older Core versions and partially read responses must
// never turn an unknown loss into a zero count.
export function completeImpact(
	p: CleanupPreview,
	expected: CleanupSelection,
): p is CleanupPreview & { impact: CleanupImpact } {
	const i = p?.impact;
	return (
		!!p?.token &&
		!!i &&
		p.mode === expected.mode &&
		p.sources === expected.sources &&
		p.from_ms === expected.from_ms &&
		p.to_ms === expected.to_ms &&
		typeof i.has_content === "boolean" &&
		[
			i.created_ms,
			i.coarse_jobs,
			i.cloud_jobs,
			i.corrections,
			i.speaker_bindings,
			i.notes,
			p.audio_blocks,
			p.audio_bytes,
			p.coarse_segments,
			p.precise_segments,
			p.voice_samples,
			p.asr_tasks_awaiting_upload,
			p.voice_extractions_awaiting_audio,
			p.moment_count,
			p.screenshot_count,
		].every((n) => Number.isSafeInteger(n) && n >= 0) &&
		i.notes + p.screenshot_count <= p.moment_count &&
		Array.isArray(i.people) &&
		i.people.every(
			(person) =>
				typeof person.id === "string" &&
				typeof person.name === "string" &&
				typeof person.removed === "boolean" &&
				[person.outside_bindings, person.outside_history].every(
					(n) => Number.isSafeInteger(n) && n >= 0,
				),
		) &&
		Array.isArray(i.events) &&
		i.events.every(
			(e) =>
				typeof e.id === "string" &&
				typeof e.title === "string" &&
				typeof e.removed === "boolean" &&
				typeof e.summary_invalidated === "boolean" &&
				typeof e.adjacent === "boolean" &&
				Array.isArray(e.labels) &&
				e.labels.every((l) => typeof l.name === "string"),
		) &&
		Array.isArray(i.runs) &&
		i.runs.every(
			(r) =>
				typeof r.id === "string" &&
				typeof r.event_id === "string" &&
				typeof r.name === "string" &&
				typeof r.title === "string" &&
				typeof r.completed === "boolean" &&
				r.ended_ms > r.started_ms,
		) &&
		Array.isArray(i.boundaries) &&
		i.boundaries.every(
			(b) =>
				(b.source === "microphone" || b.source === "system") &&
				b.ended_ms > b.started_ms &&
				typeof b.precise === "boolean",
		)
	);
}

function short(str: string) {
	const text = str.replace(/[\r\n\t]+/g, " ").trim();
	return text.length > 36 ? `${Array.from(text).slice(0, 36).join("")}…` : text;
}

const countLabels = (p: Review) =>
	p.impact.events.reduce((n, e) => n + e.labels.length, 0);
const completed = (p: Review) => p.impact.runs.filter((r) => r.completed);
export function identityEffect(p: Review) {
	const people = p.impact.people;
	if (!people.length) return "";
	const removed = people.filter((person) => person.removed);
	const bindings = people.reduce((n, person) => n + person.outside_bindings, 0);
	const history = people.reduce((n, person) => n + person.outside_history, 0);
	return [
		removed.length &&
			(removed.length === 1
				? `移除人物「${short(removed[0].name)}」`
				: `移除 ${removed.length} 位人物`),
		bindings && `撤销选区外 ${bindings} 个自动绑定`,
		history && `移除选区外 ${history} 条历史绑定`,
	]
		.filter(Boolean)
		.join("，");
}

export function momentSummary(p: Review) {
	const notes = p.impact.notes;
	const marks = p.moment_count - notes - p.screenshot_count;
	const moments = [
		p.screenshot_count && `${p.screenshot_count} 张截图`,
		notes && `${notes} 条笔记`,
		marks && `${marks} 个标记`,
	];
	return moments.filter(Boolean).join("、");
}

export function mainEffect(
	p: Review,
	fallback = "所选资料将永久移除，清理后无法恢复",
) {
	const { events, runs } = p.impact;
	if (!p.impact.has_content && !p.drafts) return "所选范围没有可清理的内容";
	if (p.mode === "raw_audio") {
		if (!p.audio_blocks) return "没有可回听的原声，依赖它的待处理任务将停止";
		const minutes = (p.to_ms - p.from_ms) / 60000;
		const duration =
			Number.isInteger(minutes) && minutes < 60
				? `这 ${minutes} 分钟`
				: "所选时段";
		return `${duration}的${sourceName[p.sources].replace("仅", "")}原声将无法回听或重新转写`;
	}
	const results = completed(p);
	const lost = events.filter((e) => e.removed).length;
	const labels = countLabels(p);
	const first =
		results.find((r) => r.started_ms < p.from_ms || r.ended_ms > p.to_ms) ??
		results[0];
	const labelLoss = labels ? `重置 ${labels} 个标签` : "";
	const effects: string[] = [];
	if (first) {
		const total =
			results.length === 1
				? `1 份${short(first.name)}`
				: `${short(first.name)}等 ${results.length} 份生成结果`;
		const name = results.every((r) => r.event_id === first.event_id)
			? `整场《${short(first.title)}》的 `
			: "";
		effects.push(`移除${name}${total}`);
	} else if (runs.length) effects.push(`移除 ${runs.length} 条运行记录`);
	if (labelLoss) effects.push(labelLoss);
	if (lost) effects.push(`移除 ${lost} 个事件`);
	const summaries = events.filter(
		(e) => e.summary_invalidated && !e.removed,
	).length;
	if (!effects.length && summaries)
		effects.push(`使 ${summaries} 个事件的摘要失效`);
	if (!effects.length && p.impact.boundaries.length)
		effects.push(`移除 ${p.impact.boundaries.length} 句跨出所选时间的完整转写`);
	if (!effects.length && p.moment_count)
		effects.push(`按时间移除 ${momentSummary(p)}，不分声源`);
	return effects.length ? `会${effects.join("，并")}` : fallback;
}

export function eventOutcome(p: Review) {
	if (p.mode === "raw_audio") return "";
	const primary = completed(p)[0];
	const kept = p.impact.events.filter((e) => !e.adjacent && !e.removed);
	if (kept.length === 1 && (!primary || primary.event_id === kept[0].id))
		return "该事件仍保留";
	if (kept.length) return `${kept.length} 个事件仍保留`;
	return "";
}

export function retryReason(error: unknown) {
	const message = error instanceof Error ? error.message : String(error);
	if (message.includes("cleanup preview changed")) {
		const parts = [
			["workflows", "生成结果或运行记录"],
			["labels", "事件标签"],
			["summaries", "摘要或跨界转写"],
			["tasks", "识别任务"],
			["people", "人物或选区外绑定"],
		]
			.filter(([key]) => message.includes(key))
			.map(([, name]) => name);
		return `${parts.join("、") || "所选资料或任务"}已变化，请重新查看影响`;
	}
	if (/fresh preview|preview expired/.test(message))
		return "预览已过期或系统时间已变化，请重新查看影响";
	return userError(error);
}

export function differences(before: Review, after: Review) {
	const counts = (p: Review) => [
		p.audio_blocks,
		p.coarse_segments + p.precise_segments,
		p.moment_count,
		completed(p).length,
		p.impact.runs.length,
		countLabels(p),
		p.impact.events.filter((e) => e.summary_invalidated).length,
		p.impact.corrections,
		p.impact.speaker_bindings,
		p.impact.people.filter((person) => person.removed).length,
		p.impact.people.reduce(
			(n, person) => n + person.outside_bindings + person.outside_history,
			0,
		),
		p.voice_samples,
		p.impact.coarse_jobs +
			p.impact.cloud_jobs +
			p.voice_extractions_awaiting_audio,
		p.drafts,
	];
	const labels = [
		"原声文件",
		"转写",
		"时刻记录",
		"生成结果",
		"运行记录",
		"标签",
		"失效摘要",
		"修正",
		"说话人绑定",
		"移除人物",
		"选区外绑定",
		"声纹样例",
		"任务",
		"草稿",
	];
	const old = counts(before),
		next = counts(after);
	const changed = labels.flatMap((name, index) =>
		old[index] === next[index]
			? []
			: [`${name} ${old[index]} → ${next[index]}`],
	);
	const oldNames = before.impact.runs.map((r) => r.name);
	const nextNames = after.impact.runs.map((r) => r.name);
	const oldTags = before.impact.events.flatMap((e) =>
		e.labels.map((l) => l.name),
	);
	const nextTags = after.impact.events.flatMap((e) =>
		e.labels.map((l) => l.name),
	);
	for (const [name, oldValues, newValues] of [
		["生成结果", oldNames, nextNames],
		["标签", oldTags, nextTags],
		[
			"人物",
			before.impact.people.map((p) => p.name),
			after.impact.people.map((p) => p.name),
		],
	] as const) {
		if (oldValues.length !== newValues.length) continue;
		const index = oldValues.findIndex((v, n) => v !== newValues[n]);
		if (index >= 0)
			changed.push(
				`${name}「${short(oldValues[index])}」→「${short(newValues[index])}」`,
			);
	}
	return changed.length
		? `影响已更新 · ${changed.join("，")}`
		: "已重新核对，数量未变。请确认最新的内容和影响";
}
