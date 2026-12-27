import { invoke } from "@tauri-apps/api/core";
import type { ServiceState } from "./api";
export type EntryMode = "top" | "floating";
export type RabbitState =
	| "listening"
	| "sleeping"
	| "waiting"
	| "partial"
	| "interrupted";
export interface EntrySnapshot {
	sequence: number;
	state: ServiceState | null;
	error: string | null;
	mode: EntryMode;
	appearance: RabbitState;
	detail: string | null;
	control: "pause" | "resume" | "start" | null;
	notice: { id: number; message: string } | null;
}
// Both WebViews show the host's projection; a failed observation stays awake.
export const entryAppearance = (snapshot: EntrySnapshot | null): RabbitState =>
	snapshot?.error ? "waiting" : (snapshot?.appearance ?? "waiting");
export interface EntryGeometry {
	width: number;
	height: number;
	band: number;
	rabbit_x: number;
	rabbit_y: number;
	top_band: number;
	top_shift: number;
	menu_y: number;
}
export type EntryView = "collapsed" | "panel" | "comment";
export type EntryKind = "mark" | "comment" | "screenshot" | "control";
export type ScreenshotScope =
	| "local"
	| "deepseek_original_v1"
	| "deepseek_original_paused_v1";
export interface EntryAction {
	id: string;
	kind: EntryKind;
	anchor_ms: number;
	text: string | null;
	screenshot_scope?: ScreenshotScope;
	screenshot_confirmation?: ScreenshotScope;
	control?: EntrySnapshot["control"];
}
export interface EntryResult {
	outcome: "confirmed" | "rejected" | "uncertain";
	message: string | null;
	response: unknown;
}
export const getEntrySnapshot = (refresh = false) =>
	invoke<EntrySnapshot>("entry_snapshot", { refresh });

// One immutable payload per unresolved operation, retained only for this GUI session.
export class EntryRequests {
	private slots = new Map<EntryKind, { action: EntryAction; busy: boolean }>();
	isBusy(kind: EntryKind) {
		return this.slots.get(kind)?.busy ?? false;
	}
	isUncertain(kind: EntryKind) {
		const slot = this.slots.get(kind);
		return !!slot && !slot.busy;
	}
	async send(
		kind: EntryKind,
		anchor: number,
		text: string | null,
		options?: Pick<
			EntryAction,
			"screenshot_scope" | "screenshot_confirmation" | "control"
		>,
	): Promise<EntryResult> {
		let slot = this.slots.get(kind);
		if (slot?.busy) throw new Error("操作正在处理，请稍候");
		const checkScreenshot = !!slot && kind === "screenshot";
		if (!slot) {
			slot = {
				action: {
					id: crypto.randomUUID(),
					kind,
					anchor_ms: anchor,
					text,
					...options,
				},
				busy: false,
			};
			this.slots.set(kind, slot);
		}
		slot.busy = true;
		try {
			// Looking up a lost reply must not take another screenshot if the
			// initial dispatch never reached the host, or Core timed out.
			const result = checkScreenshot
				? await invoke<EntryResult>("entry_screenshot_result", {
						id: slot.action.id,
					})
				: await invoke<EntryResult>("entry_action", { action: slot.action });
			if (result.outcome !== "uncertain") this.slots.delete(kind);
			return result;
		} finally {
			slot.busy = false;
		}
	}
}
export function commentCanSubmit(text: string, composing: boolean) {
	return (
		!composing &&
		text.trim().length > 0 &&
		Array.from(text.trim()).length <= 5000
	);
}

export function commentEnterSubmits(
	event: {
		key: string;
		shiftKey: boolean;
		keyCode: number;
		isComposing: boolean;
	},
	composing: boolean,
) {
	return (
		event.key === "Enter" &&
		!event.shiftKey &&
		!event.isComposing &&
		!composing &&
		event.keyCode !== 229
	);
}

// Position is a function of the native viewport, not a second animation clock.
// Both directions (and an interrupted reversal) therefore use the same path.
export function topRabbitMotion(
	topBand: number,
	topShift: number,
	feedback: boolean,
) {
	const compact = feedback ? 280 : 44;
	const along = (from: number, to: number) =>
		`calc(${from}px + ${(to - from) / (412 - compact)} * (100vw - ${compact}px))`;
	const startX = compact / 2 - 14;
	const endY = Math.max(24, topBand) + 14;
	const startY = (Math.max(32, topBand) - 28) / 2;
	// Hold the screen x until the rabbit clears the physical notch. Compensate
	// for the native window's simultaneous translation, then join the endpoint.
	// Clear vertically during the first part of the resize, leaving enough
	// horizontal travel for the larger rabbit instead of rushing it at the end.
	const clear = 0.55;
	const span = 412 - compact;
	const y =
		topBand > 0
			? `calc(${startY}px + ${(topBand + 4 - startY) / (clear * span)} * min(${clear * span}px, max(0px, calc(100vw - ${compact}px))) + ${(endY - topBand - 4) / ((1 - clear) * span)} * max(0px, calc(100vw - ${compact + clear * span}px)))`
			: along(startY, endY);
	const x =
		topBand > 0
			? `calc(${startX}px + ${topShift / (412 - compact)} * (100vw - ${compact}px) + ${(16 - startX - topShift) / ((1 - clear) * (412 - compact))} * max(0px, calc(100vw - ${compact + clear * (412 - compact)}px)))`
			: along(startX, 16);
	return {
		"--entry-compact-width": `${compact}px`,
		"--entry-rabbit-x": x,
		"--entry-rabbit-y": y,
		"--entry-rabbit-size": along(28, 96),
	};
}
