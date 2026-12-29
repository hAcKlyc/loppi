import { type KeyboardEvent, useLayoutEffect, useRef, useState } from "react";
import type { PreciseSegment, TimelineItem } from "./api";
import { Button, SurfaceButton, TextArea } from "./Controls";
import {
	contains,
	type DetailDraft,
	draftHidden,
	draftMatches,
	forgetDraft,
	locationItem,
	noteKey,
	putDraft,
	useDrafts,
} from "./detail-drafts";
import { entryTime } from "./detail-entry";

function cursor(el: HTMLTextAreaElement): [number, number] {
	return [el.selectionStart, el.selectionEnd];
}

function focus(el: HTMLTextAreaElement | null, draft?: DetailDraft) {
	if (!el) return;
	el.focus({ preventScroll: true });
	if (draft?.cursor) el.setSelectionRange(...draft.cursor);
}

function keys(
	event: KeyboardEvent<HTMLTextAreaElement>,
	collapse: () => void,
	save: () => void,
) {
	if (event.key === "Escape") {
		event.stopPropagation();
		if (!event.nativeEvent.isComposing && event.keyCode !== 229) {
			event.preventDefault();
			collapse();
		}
	} else if (
		event.key === "Enter" &&
		(event.metaKey || event.ctrlKey) &&
		!event.nativeEvent.isComposing
	) {
		event.preventDefault();
		save();
	}
}

export function NoteComposer({
	item,
	playhead,
	selected,
	busy,
	ready,
	generation,
	format,
	onSave,
	restore,
	onLocate,
}: {
	item: TimelineItem;
	playhead: number;
	selected: boolean;
	busy: boolean;
	ready: boolean;
	generation?: number;
	format: (at: number) => string;
	onSave: (draft: DetailDraft) => Promise<void>;
	restore?: string;
	onLocate?: (draft: DetailDraft) => void;
}) {
	const all = useDrafts();
	const draft =
		all.find((d) => !d.sentence && d.key === restore) ??
		all.find((d) => !d.sentence && draftMatches(d, item));
	const current = entryTime(item, playhead);
	const pressed = useRef<number | undefined>(undefined);
	const composing = useRef<number | null>(null);
	const [input, setInput] = useState<string | null>(null);
	const [collapsed, setCollapsed] = useState(false);
	const refocus = useRef(false);
	const editor = useRef<HTMLTextAreaElement>(null);
	const resume = useRef<HTMLButtonElement>(null);
	const key = draft?.key;
	const mounted = useRef(false);
	useLayoutEffect(() => {
		if (collapsed) {
			resume.current?.focus({ preventScroll: true });
			return;
		}
		if (ready && refocus.current) {
			refocus.current = false;
			focus(editor.current, draft);
		}
		if (ready && !mounted.current) {
			mounted.current = true;
			if (restore === key && restore) focus(editor.current, draft);
		}
	}, [ready, restore, key, collapsed, draft]);

	if (draft && !ready)
		return (
			<p role="status" className="draft-status">
				正在定位…
			</p>
		);
	if (draft && draftHidden(draft))
		return (
			<p role="status" className="draft-status">
				正在核对清理结果
			</p>
		);
	const locked = Boolean(draft?.submission);
	const moved = !!draft && !contains(item, draft.at);
	const canSave =
		draft &&
		!busy &&
		ready &&
		(!moved || draft.submission?.uncertain) &&
		(!locked || draft.submission?.uncertain);
	const save = async () => {
		if (!canSave || !draft || composing.current !== null) return;
		await onSave(draft);
	};
	function change(el: HTMLTextAreaElement, at: number) {
		const value = el.value;
		if (!value.trim()) {
			if (draft) forgetDraft(draft);
			setInput(value);
		} else {
			setInput(null);
			putDraft({
				...draft,
				key:
					draft?.key ??
					(all.some((d) => d.key === noteKey(item))
						? `note:${crypto.randomUUID()}`
						: noteKey(item)),
				value,
				at: draft?.at ?? at,
				cursor: cursor(el),
				item: locationItem(item),
				generation: draft?.generation ?? generation,
			});
		}
	}
	if (collapsed && draft)
		return (
			<SurfaceButton
				variant="row"
				className="draft-resume"
				ref={resume}
				onClick={() => {
					refocus.current = true;
					setCollapsed(false);
				}}
			>
				继续写笔记 · {format(draft.at)}
			</SurfaceButton>
		);
	const time = draft?.at ?? current;
	return (
		<div className="note-composer">
			<TextArea
				ref={editor}
				aria-label="写一条笔记"
				placeholder="写一条笔记…"
				disabled={!ready}
				readOnly={locked}
				value={input ?? draft?.value ?? ""}
				onSelect={(e) => {
					if (draft) draft.cursor = cursor(e.currentTarget);
				}}
				onCompositionStart={() => {
					composing.current = current;
				}}
				onCompositionEnd={(e) => {
					const at = composing.current ?? current;
					composing.current = null;
					change(e.currentTarget, at);
				}}
				onChange={(e) => {
					if (composing.current != null) setInput(e.currentTarget.value);
					else change(e.currentTarget, current);
				}}
				onKeyDown={(e) =>
					keys(
						e,
						() => {
							if (draft) setCollapsed(true);
							else e.currentTarget.blur();
						},
						() => void save(),
					)
				}
			/>
			<div className="note-composer-footer">
				<span>
					{draft
						? `笔记时间已固定 ${format(time)}`
						: `在 ${format(time)} 写笔记${!selected ? " · 本段起点" : ""}`}
				</span>
				<Button
					size="compact"
					tone="primary"
					disabled={!canSave}
					onClick={() => void save()}
				>
					{draft?.submission?.uncertain ? "确认上次提交" : "保存笔记"}
				</Button>
			</div>
			{draft?.submission?.uncertain && (
				<span className="draft-status" role="status">
					正在核对保存结果，请确认上次提交。
				</span>
			)}
			{draft && !locked && (
				<div className="draft-time-links">
					{moved && <span>原时刻已移出本段</span>}
					{moved && onLocate && (
						<SurfaceButton variant="text" onClick={() => onLocate(draft)}>
							回到原时刻
						</SurfaceButton>
					)}
					{(moved || format(current) !== format(draft.at)) && (
						<SurfaceButton
							variant="text"
							onPointerDown={() => {
								pressed.current = current;
							}}
							onPointerCancel={() => {
								pressed.current = undefined;
							}}
							onClick={(e) => {
								const at = e.detail ? (pressed.current ?? current) : current;
								pressed.current = undefined;
								putDraft({
									...draft,
									item: locationItem(item),
									at,
									previousAt: draft.at,
								});
							}}
						>
							{moved ? "改用当前位置" : `改到 ${format(current)}`}
						</SurfaceButton>
					)}
					{draft.previousAt != null && (
						<SurfaceButton
							variant="text"
							onClick={() =>
								putDraft({
									...draft,
									at: draft.previousAt ?? draft.at,
									previousAt: undefined,
								})
							}
						>
							撤销改时
						</SurfaceButton>
					)}
					<SurfaceButton
						variant="text"
						onClick={() => {
							forgetDraft(draft);
							setInput(null);
						}}
					>
						放弃修改
					</SurfaceButton>
				</div>
			)}
		</div>
	);
}

export function CorrectionEditor({
	item,
	segment,
	generation,
	busy,
	onClose,
	onSave,
}: {
	item: TimelineItem;
	segment: PreciseSegment;
	generation?: number;
	busy: boolean;
	onClose: () => void;
	onSave: (draft: DetailDraft) => void;
}) {
	const draft = useDrafts().find((d) => d.sentence?.id === segment.id);
	const ref = useRef<HTMLTextAreaElement>(null);
	const initial = useRef(draft);
	const collapse = () => {
		ref.current
			?.closest(".transcript-content")
			?.querySelector<HTMLElement>(".text-action")
			?.focus({ preventScroll: true });
		onClose();
	};
	useLayoutEffect(() => focus(ref.current, initial.current), []);
	if (draft && draftHidden(draft)) return <p role="status">正在核对清理结果</p>;
	const conflict =
		draft?.sentence && draft.sentence.revision !== segment.revision;
	const blocked =
		busy ||
		!draft?.value.trim() ||
		(draft?.submission && !draft.submission.uncertain);
	const save = () => {
		if (draft && !blocked) onSave(draft);
	};
	return (
		<div className="inline-editor">
			{conflict && (
				<p role="alert" className="warning-text">
					原文已更新，请对照后确认修改。
				</p>
			)}
			<section className={conflict ? "draft-conflict" : ""}>
				{conflict && (
					<p>
						最新原文
						<br />
						{segment.text}
					</p>
				)}
				<TextArea
					ref={ref}
					aria-label="修正这句文字"
					value={draft?.value ?? segment.text}
					readOnly={Boolean(draft?.submission)}
					onSelect={(e) => {
						if (draft) draft.cursor = cursor(e.currentTarget);
					}}
					onKeyDown={(e) => keys(e, collapse, save)}
					onChange={(e) => {
						const value = e.currentTarget.value;
						if (value === segment.text) {
							if (draft) forgetDraft(draft);
							return;
						}
						putDraft({
							key: `sentence:${segment.id}`,
							value,
							at: segment.started_ms,
							item: locationItem(item),
							generation: draft?.generation ?? generation,
							cursor: cursor(e.currentTarget),
							sentence: draft?.sentence ?? {
								id: segment.id,
								start: segment.started_ms,
								end: segment.ended_ms,
								source: segment.source,
								revision: segment.revision,
							},
						});
					}}
				/>
			</section>
			<div>
				{draft && !draft.submission && (
					<Button
						size="compact"
						disabled={busy}
						onClick={() => {
							forgetDraft(draft);
							collapse();
						}}
					>
						放弃修改
					</Button>
				)}
				<Button size="compact" disabled={busy} onClick={collapse}>
					收起
				</Button>
				<Button size="compact" tone="primary" disabled={blocked} onClick={save}>
					{draft?.submission?.uncertain
						? "确认上次提交"
						: conflict
							? "确认使用草稿"
							: "保存"}
				</Button>
			</div>
		</div>
	);
}
