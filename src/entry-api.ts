import { invoke } from "@tauri-apps/api/core";
import type { ServiceState } from "./api";
export type EntryMode = "top" | "floating";
export type RabbitState =
	| "listening"
	| "sleeping"
	| "waiting"
	| "partial"
	| "interrupted";
export interface EntrySession {
	epoch: number;
	enabled: boolean;
	opened_ms: number | null;
	pending: Partial<Record<EntryKind, [string, boolean]>>;
}
export interface EntrySnapshot {
	session?: EntrySession;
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
	expected_revision?: number;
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
	private shared: EntrySession["pending"] = {};
	private epoch = 0;
	sync(session: EntrySession) {
		this.shared = session.pending;
		this.epoch = session.epoch;
		for (const [kind, slot] of this.slots) {
			// Another surface may have reconciled our uncertain action.
			if (
				!slot.busy &&
				!slot.lostReply &&
				slot.shared &&
				!session.pending[kind]
			)
				this.slots.delete(kind);
			if (session.pending[kind]?.[0] === slot.action.id) slot.shared = true;
		}
	}
	private slots = new Map<
		EntryKind,
		{
			action: EntryAction;
			busy: boolean;
			shared?: boolean;
			lostReply?: boolean;
		}
	>();
	isBusy(kind: EntryKind) {
		return !!this.slots.get(kind)?.busy || !!this.shared[kind]?.[1];
	}
	isUncertain(kind: EntryKind) {
		const slot = this.slots.get(kind);
		return !this.isBusy(kind) && (!!slot || !!this.shared[kind]);
	}
	async send(
		kind: EntryKind,
		anchor: number,
		text: string | null,
		options?: Pick<
			EntryAction,
			| "screenshot_scope"
			| "screenshot_confirmation"
			| "control"
			| "expected_revision"
		>,
	): Promise<EntryResult> {
		let slot = this.slots.get(kind);
		if (this.isBusy(kind)) throw new Error("操作正在处理，请稍候");
		const pending = this.shared[kind];
		const checkScreenshot = (!!slot || !!pending) && kind === "screenshot";
		if (!slot) {
			slot = {
				action: {
					id: pending?.[0] ?? crypto.randomUUID(),
					kind,
					anchor_ms: anchor,
					text,
					...options,
				},
				busy: false,
				shared: !!pending,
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
				: await invoke<EntryResult>("entry_action", {
						action: slot.action,
						epoch: this.epoch,
					});
			slot.lostReply = false;
			if (result.outcome !== "uncertain") this.slots.delete(kind);
			return result;
		} catch (error) {
			// An empty projection only says Core is no longer busy. It cannot
			// replace a missing reply to this WebView, especially for a draft.
			slot.lostReply = true;
			throw error;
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
