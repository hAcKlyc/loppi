import {
	type CoarseSegment,
	type CoreResponse,
	core,
	type PreciseSegment,
	type TimelineItem,
} from "./api";
import { entryTime } from "./detail-entry";
import type { DetailHit } from "./TimelineSearch";

type Key = { id: string; started_ms: number };
type Cursor = {
	before: boolean;
	binding: string;
	coarse: Key | null;
	precise: Key | null;
};
type Target = { at_ms: number; hit?: DetailHit };
type WindowPage = {
	before: Cursor | null;
	after: Cursor | null;
	first: Key | null;
	last: Key | null;
	hidden_coarse: string[];
	target: "matched" | "gap" | "cleared" | "replaced" | "pending";
	matched_id: string | null;
};
type Result = CoreResponse & {
	type: "event";
	event: TimelineItem;
	snapshot_version: string;
	cleanup_generation: number;
	window: WindowPage;
};
export type Reading = {
	target: Target;
	pages: Result[];
	before: Cursor | null;
	after: Cursor | null;
	hidden: Set<string>;
	status: WindowPage["target"];
	matched: string | null;
};
export type Direction = "before" | "after";
type Segment = CoarseSegment | PreciseSegment;
export function ordered<T extends Segment>(rows: T[]): T[] {
	return [...new Map(rows.map((s) => [s.id, s])).values()].sort(
		(a, b) =>
			a.started_ms - b.started_ms || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
	);
}

export function visibleRow(list: HTMLElement | null) {
	if (!list || list.clientHeight === 0) return null;
	const { top, bottom } = list.getBoundingClientRect();
	const marker = list
		.querySelector(".transcript-row.is-current, .transcript-row.is-nearby")
		?.getBoundingClientRect();
	const targetInView = marker && marker.bottom > top && marker.top < bottom;
	for (const row of list.querySelectorAll<HTMLElement>(".transcript-row")) {
		const bounds = row.getBoundingClientRect();
		if (bounds.bottom > top && row.dataset.segment)
			return { id: row.dataset.segment, top: bounds.top - top, targetInView };
	}
	return null;
}

export function rowTarget(item: TimelineItem, id: string): Target | undefined {
	const row =
		item.precise_segments.find((s) => s.id === id) ??
		item.coarse_segments.find((s) => s.id === id);
	if (!row) return;
	const { source, started_ms, ended_ms } = row;
	return {
		at_ms: entryTime(item, started_ms),
		hit: {
			kind: "revision" in row ? "precise" : "coarse",
			item_id: id,
			source,
			started_ms,
			ended_ms,
		},
	};
}

export async function readWindow(
	item: TimelineItem,
	target: Target,
	limit: number,
	prior: Reading | null,
	direction?: Direction,
) {
	const scope = item.id
		? { kind: "event", event_id: item.id }
		: {
				kind: "range",
				manual_range_id: item.manual_range_id,
				started_ms: item.started_ms,
				ended_ms: item.ended_ms,
				sources: item.sources,
			};
	const cursor = direction && prior ? prior[direction] : null;
	const result = await core<Result>({
		type: "detail_window",
		query: { scope, ...target, cursor, limit },
	});
	const { window } = result;
	// Never splice pages across a cleanup or a different effective scope.
	const previous = prior?.pages[0];
	const append =
		cursor &&
		previous &&
		result.cleanup_generation === previous.cleanup_generation &&
		result.event.id === previous.event.id &&
		result.event.manual_range_id === previous.event.manual_range_id &&
		result.event.started_ms === previous.event.started_ms &&
		result.event.ended_ms === previous.event.ended_ms &&
		result.event.sources === previous.event.sources &&
		result.event.revision === previous.event.revision;
	// Keep a bounded reading buffer. Each edge has a reverse cursor, so
	// evicted rows remain reachable in both directions.
	const pages =
		append && prior
			? direction === "before"
				? [result, ...prior.pages].slice(0, 6)
				: [...prior.pages, result].slice(-6)
			: [result];
	const reading: Reading = {
		target,
		pages,
		before: pages[0].window.before,
		after: pages[pages.length - 1].window.after,
		hidden: new Set(pages.flatMap((p) => p.window.hidden_coarse)),
		status: window.target,
		matched: window.matched_id,
	};
	const event = {
		...result.event,
		coarse_segments: ordered(pages.flatMap((p) => p.event.coarse_segments)),
		precise_segments: ordered(pages.flatMap((p) => p.event.precise_segments)),
	};
	return { result, reading, event };
}
