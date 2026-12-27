import { invoke, isTauri } from "@tauri-apps/api/core";
import { useSyncExternalStore } from "react";
import { type CoreRequest, core, type Sources, type TimelineItem } from "./api";
import type { DetailHit } from "./TimelineSearch";

type Scope = { from_ms: number; to_ms: number; sources: Sources };
export type ReturnPoint = {
	item: TimelineItem;
	at: number;
	tab: string;
	playbackSource: Sources;
	transcriptSource: "best" | "coarse";
	editing: string | null;
	scrollTop: number;
	readAt?: number;
	readHit?: DetailHit;
	readOffset?: number;
	notesTop: number;
};
export type DetailDraft = {
	key: string;
	item: TimelineItem;
	value: string;
	at: number;
	previousAt?: number;
	generation?: number;
	cursor?: [number, number];
	sentence?: {
		id: string;
		revision: number;
		start: number;
		end: number;
		source: Sources;
	};
	submission?: { id: string; request: CoreRequest; uncertain: boolean };
};

// Main WebView lifetime only. Never keep a copy of a transcript, preview or
// image in the draft's navigation metadata.
export function locationItem(item: TimelineItem): TimelineItem {
	return {
		...item,
		coarse_segments: [],
		precise_segments: [],
		summary: null,
		preview: null,
		workflow: undefined,
	};
}
export function noteKey(item: TimelineItem) {
	return `note:${item.id ?? item.manual_range_id ?? `${item.started_ms}:${item.sources}`}`;
}
export function contains(item: TimelineItem, at: number) {
	return item.started_ms <= at && at < item.ended_ms;
}
export function sameSource(a: Sources, b: Sources) {
	return a === "both" || b === "both" || a === b;
}
export function draftMatches(d: DetailDraft, item: TimelineItem) {
	if (d.item.id) return d.item.id === item.id;
	if (d.item.manual_range_id)
		return (
			d.item.manual_range_id === item.manual_range_id && contains(item, d.at)
		);
	return (
		!item.id &&
		!item.manual_range_id &&
		contains(item, d.at) &&
		sameSource(d.item.sources, item.sources)
	);
}

// A receipt may arrive after the same time range already accepts new writing.
// Only suspend the versions present when the cleanup was requested. New drafts
// are reconciled against the Core's committed generation, never a time guess.
type Pending = { scope: Scope; affected: Set<DetailDraft> };
const pending = new Map<string, Pending>();
type CleanupListener = (ranges: Scope[]) => void;
const cleanupListeners = new Set<CleanupListener>();
export function intersectsCleanup(item: TimelineItem, ranges: Scope[]) {
	// Notes are source-independent. Include sentences crossing an event boundary.
	return ranges.some(
		(r) =>
			(r.from_ms < item.ended_ms && r.to_ms > item.started_ms) ||
			[...item.precise_segments, ...item.coarse_segments].some(
				(s) =>
					sameSource(s.source, r.sources) &&
					s.started_ms < r.to_ms &&
					s.ended_ms > r.from_ms,
			),
	);
}
let observedGeneration: number | undefined;
export function onCleanup(fn: CleanupListener) {
	cleanupListeners.add(fn);
	return () => {
		cleanupListeners.delete(fn);
	};
}
export function invalidateCleanupReads(ranges: Scope[]) {
	if (!ranges.length) return;
	for (const fn of cleanupListeners) fn(ranges);
}
export function observeGeneration(generation: number) {
	// A detail read can notice the new clock before the tombstone read.
	// Never advance our verified cursor past unseen all-data ranges.
	if (observedGeneration === undefined && !checking)
		observedGeneration = generation;
	else if (observedGeneration !== undefined && generation > observedGeneration)
		void verifyDrafts(true);
}
let unverified = false;
let records: DetailDraft[] = [];
let indexRevision = 0;
const indexSnapshot = () => indexRevision;
// Static timeline cards and transcript rows do not need the text of each keystroke.
// Editors subscribe separately, and index changes include cleanup visibility.
export function useDraftIndex() {
	useSyncExternalStore(subscribe, indexSnapshot, indexSnapshot);
	return records;
}
const listeners = new Set<() => void>();
function subscribe(fn: () => void) {
	listeners.add(fn);
	return () => {
		listeners.delete(fn);
	};
}
export const getDrafts = () => records;
export function useDrafts() {
	return useSyncExternalStore(subscribe, getDrafts, getDrafts);
}
function publish(next: DetailDraft[], indexChanged = true) {
	if (indexChanged) indexRevision++;
	const change = Boolean(next.length) !== Boolean(records.length);
	records = next;
	if (change && isTauri()) {
		// The host only needs one bit to intercept Quit, never user input.
		void invoke("set_draft_guard", { active: records.length > 0 }).catch(
			() => {},
		);
	}
	for (const notify of listeners) notify();
}
export function putDraft(d: DetailDraft) {
	const index = records.findIndex((v) => v.key === d.key);
	if (index < 0) publish([...records, d]);
	else {
		const old = records[index];
		for (const job of pending.values()) {
			if (job.affected.delete(old)) job.affected.add(d);
		}
		publish(
			records.map((v) => (v.key === d.key ? d : v)),
			old.at !== d.at ||
				old.item.id !== d.item.id ||
				old.item.manual_range_id !== d.item.manual_range_id ||
				old.item.sources !== d.item.sources ||
				old.submission !== d.submission,
		);
	}
}
export function forgetDraft(d: DetailDraft) {
	if (records.includes(d)) publish(records.filter((v) => v !== d));
}
export function isCurrent(d: DetailDraft) {
	return records.includes(d) && !draftHidden(d);
}

function affected(d: DetailDraft, scope: Scope) {
	const s = d.sentence;
	return s
		? sameSource(s.source, scope.sources) &&
				s.start < scope.to_ms &&
				s.end > scope.from_ms
		: d.at >= scope.from_ms && d.at < scope.to_ms;
}
export function draftCleanupCount(scope: Scope) {
	return records.filter((d) => affected(d, scope)).length;
}
export function draftHidden(d: DetailDraft) {
	return (
		(unverified && d.generation != null) ||
		[...pending.values()].some((job) => job.affected.has(d))
	);
}
export function trackDraftCleanup(
	token: string,
	scope: Scope | null,
	phase: "pending" | "complete" | "rejected" | "unknown",
) {
	const job = pending.get(token);
	if (phase === "pending" || phase === "unknown") {
		if (!job && scope)
			pending.set(token, {
				scope,
				affected: new Set(records.filter((d) => affected(d, scope))),
			});
	} else {
		pending.delete(token);
		if (phase === "complete") {
			// Legacy callers without a pending observation already have a final scope.
			const removed =
				job?.affected ??
				new Set(scope ? records.filter((d) => affected(d, scope)) : []);
			publish(records.filter((d) => !removed.has(d)));
			return;
		}
	}
	publish([...records]);
}

// The Core's ingestion clock covers CLI cleanup too. Advance verified snapshots
// in place so an in-flight acknowledgment still refers to the same input.
let checking: Promise<boolean> | undefined;
export function verifyDrafts(checkClock = false) {
	if (checking) return checking;
	const candidates = records.filter((d) => d.generation != null);
	if (!candidates.length && !checkClock) return Promise.resolve(true);
	checking = (async () => {
		let generation = Math.min(
			observedGeneration ?? Number.MAX_SAFE_INTEGER,
			...candidates.map((d) => d.generation as number),
		);
		if (generation === Number.MAX_SAFE_INTEGER) generation = 0;
		try {
			for (;;) {
				const result = await core<{
					id: string;
					type: "draft_clears";
					generation: number;
					ranges: (Scope & { generation: number })[];
				}>({ type: "draft_clears", generation });
				if (
					!Array.isArray(result.ranges) ||
					!Number.isSafeInteger(result.generation) ||
					result.generation < generation
				)
					throw Error();
				const previous = observedGeneration;
				observedGeneration = Math.max(previous ?? 0, result.generation);
				if (previous != null)
					invalidateCleanupReads(
						result.ranges.filter((r) => r.generation >= previous),
					);
				const kept = records.filter(
					(d) =>
						d.generation == null ||
						d.generation < generation ||
						!result.ranges.some(
							(r) => r.generation >= (d.generation as number) && affected(d, r),
						),
				);
				for (const d of kept) {
					if (
						d.generation != null &&
						d.generation >= generation &&
						d.generation < result.generation
					)
						d.generation = result.generation;
				}
				const more =
					result.ranges.length === 128 && result.generation > generation;
				if (unverified !== more || kept.length !== records.length) {
					unverified = more;
					publish(kept);
				}
				if (!more) return true;
				generation = result.generation;
			}
		} catch {
			if (!unverified && candidates.length) {
				unverified = true;
				publish([...records]);
			}
			return false;
		} finally {
			checking = undefined;
		}
	})();
	return checking;
}

export async function saveDraft(d: DetailDraft, request: CoreRequest) {
	if (!isCurrent(d) || (d.submission && !d.submission.uncertain)) return;
	const packet = d.submission ?? { id: crypto.randomUUID(), request };
	const submitted = { ...d, submission: { ...packet, uncertain: false } };
	putDraft(submitted);
	try {
		const result = await core(packet.request, packet.id);
		if (!records.includes(submitted)) return;
		const visible = !draftHidden(submitted);
		forgetDraft(submitted);
		if (visible) return result;
	} catch (error) {
		if (!records.includes(submitted)) return;
		const visible = !draftHidden(submitted);
		const uncertain = String(error).includes("core_transport:");
		putDraft({
			...submitted,
			submission: uncertain
				? { ...submitted.submission, uncertain: true }
				: undefined,
		});
		if (!visible) return;
		if (uncertain) throw Error("正在核对保存结果，请确认上次提交");
		throw error;
	}
}
