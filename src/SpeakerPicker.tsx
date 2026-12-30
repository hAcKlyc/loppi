import { useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { LocalSpeaker, Person } from "./api";
import {
	Button,
	Icon,
	IconButton,
	SearchInput,
	SegmentedOptions,
	SurfaceButton,
} from "./Controls";
import { LoadBoundary } from "./LoadingState";
import { PersonAvatar } from "./PersonAvatar";

export type SpeakerChoice =
	| { kind: "existing"; personId: string }
	| { kind: "create"; name: string }
	| { kind: "local"; groupId: string };
export type SpeakerAction =
	| { kind: "bind"; choice: SpeakerChoice; entire: boolean }
	| { kind: "unbind"; entire: boolean }
	| { kind: "sample" };

type Props = {
	anchor: HTMLElement;
	people: Person[];
	peopleReady?: boolean;
	peopleError?: string;
	onPeopleRetry?: () => void;
	localSpeakers: LocalSpeaker[];
	currentGroup: string | null;
	canApplyGroup: boolean;
	personId: string | null;
	confirmed: boolean;
	onClose: () => void;
	onApply: (action: SpeakerAction) => Promise<void>;
};

// Mount once per opened sentence: drafts never survive cancel, target switches or reopening.
export function SpeakerPicker({
	anchor,
	people,
	peopleReady = true,
	peopleError,
	onPeopleRetry,
	localSpeakers,
	currentGroup,
	canApplyGroup,
	personId,
	confirmed,
	onClose,
	onApply,
}: Props) {
	const id = useId();
	const panel = useRef<HTMLDivElement>(null);
	const options = useRef<HTMLDivElement>(null);
	const search = useRef<HTMLInputElement>(null);
	const submitting = useRef(false);
	const restoreFocus = useRef(true);
	const [query, setQuery] = useState("");
	const [choice, setChoice] = useState<SpeakerChoice | null>(
		personId ? { kind: "existing", personId } : null,
	);
	const [useGroup, setUseGroup] = useState(canApplyGroup);
	const entire = canApplyGroup && useGroup;
	const [saving, setSaving] = useState<SpeakerAction["kind"] | null>(null);
	const pending = saving !== null;
	const [error, setError] = useState("");
	const closeRef = useRef(onClose);
	closeRef.current = onClose;
	const trimmed = query.trim();
	const normalized = trimmed.toLocaleLowerCase();
	const matches = people.filter((person) =>
		person.display_name.toLocaleLowerCase().includes(normalized),
	);
	const anonymous = localSpeakers.filter((s) => s.anonymous);
	// Size to the unfiltered library so typing never moves the search field.
	const visibleRows = Math.min(
		5,
		Math.max(3, people.length + anonymous.length + 1),
	);
	const canCreate =
		peopleReady &&
		trimmed.length > 0 &&
		!people.some(
			(person) => person.display_name.trim().toLocaleLowerCase() === normalized,
		);
	const canSample =
		confirmed && choice?.kind === "existing" && choice.personId === personId;
	const validChoice =
		choice?.kind === "create"
			? canCreate && choice.name === trimmed
			: choice?.kind === "local"
				? localSpeakers.some(
						(s) =>
							s.group_id === choice.groupId &&
							s.anonymous &&
							s.group_id !== currentGroup,
					)
				: peopleReady &&
					choice?.kind === "existing" &&
					people.some((person) => person.id === choice.personId);

	useLayoutEffect(() => {
		const element = panel.current;
		if (!element) return;
		const position = () => {
			const rect = anchor.getBoundingClientRect();
			const margin = 12;
			const gap = 8;
			const height = window.innerHeight;
			const width = window.innerWidth;
			const box = element.getBoundingClientRect();
			const right = rect.right + gap;
			const left =
				right + box.width <= width - margin
					? right
					: rect.left - gap - box.width >= margin
						? rect.left - gap - box.width
						: Math.max(margin, width - box.width - margin);
			element.style.left = `${left}px`;
			const searchBox = search.current?.getBoundingClientRect();
			const searchOffset = searchBox
				? searchBox.top - box.top + searchBox.height / 2
				: 0;
			const alignedTop = rect.top + rect.height / 2 - searchOffset;
			element.style.top = `${Math.max(margin, Math.min(alignedTop, height - box.height - margin))}px`;
			element.dataset.side = left >= rect.right ? "right" : "left";
		};
		const dismiss = (event: PointerEvent) => {
			if (
				!submitting.current &&
				event.target instanceof Node &&
				!element.contains(event.target) &&
				!anchor.contains(event.target)
			) {
				restoreFocus.current = false;
				closeRef.current();
			}
		};
		const scroll = (event: Event) => {
			if (
				!submitting.current &&
				event.target instanceof Node &&
				!element.contains(event.target)
			)
				closeRef.current();
		};
		position();
		const initial = search.current?.disabled
			? element.querySelector<HTMLButtonElement>(
					".speaker-picker-heading .icon-button",
				)
			: search.current;
		initial?.focus({ preventScroll: true });
		const observer = new ResizeObserver(position);
		observer.observe(element);
		window.addEventListener("resize", position);
		document.addEventListener("pointerdown", dismiss, true);
		document.addEventListener("scroll", scroll, true);
		return () => {
			observer.disconnect();
			window.removeEventListener("resize", position);
			document.removeEventListener("pointerdown", dismiss, true);
			document.removeEventListener("scroll", scroll, true);
			if (
				restoreFocus.current &&
				anchor.isConnected &&
				(element.contains(document.activeElement) ||
					document.activeElement === document.body)
			) {
				anchor.focus({ preventScroll: true });
			}
		};
	}, [anchor]);

	// Reveal the saved person on entry, without scrolling the transcript.
	useLayoutEffect(() => {
		const list = options.current;
		if (!list || !peopleReady || !personId) return;
		const row = list.querySelector('[aria-pressed="true"]');
		if (!row) return;
		const bounds = list.getBoundingClientRect();
		const selected = row.getBoundingClientRect();
		if (selected.bottom > bounds.bottom || selected.top < bounds.top)
			list.scrollTop +=
				selected.top - bounds.top - (bounds.height - selected.height) / 2;
	}, [peopleReady, personId]);

	const apply = async (action: SpeakerAction) => {
		if (submitting.current) return;
		submitting.current = true;
		setSaving(action.kind);
		setError("");
		try {
			await onApply(action);
		} catch (reason) {
			setError(reason instanceof Error ? reason.message : String(reason));
		} finally {
			submitting.current = false;
			setSaving(null);
		}
	};

	return createPortal(
		<div
			ref={panel}
			className="speaker-picker"
			role="dialog"
			tabIndex={-1}
			aria-labelledby={`${id}-title`}
			aria-busy={pending}
			onMouseDown={(event) => {
				if (event.button !== 0 || !(event.target instanceof Element)) return;
				const target = event.target.closest("button, label");
				const control =
					target instanceof HTMLLabelElement ? target.control : target;
				if (
					(control instanceof HTMLButtonElement ||
						control instanceof HTMLInputElement) &&
					!control.disabled
				) {
					// WebKit otherwise blurs the search to the outer dialog before click,
					// dismissing this picker before a choice, scope or submit can run.
					event.preventDefault();
					control.focus({ preventScroll: true });
				}
			}}
			onBlur={(event) => {
				if (
					!submitting.current &&
					event.relatedTarget instanceof Node &&
					!event.currentTarget.contains(event.relatedTarget) &&
					!anchor.contains(event.relatedTarget)
				) {
					restoreFocus.current = false;
					onClose();
				}
			}}
			onKeyDown={(event) => {
				if (event.key === "Escape") {
					event.preventDefault();
					event.stopPropagation();
					if (!submitting.current) onClose();
				}
			}}
		>
			<header className="speaker-picker-heading">
				<h3 id={`${id}-title`}>指定人物</h3>
				{personId && (
					<SurfaceButton
						className="speaker-picker-sample button-with-icon"
						disabled={pending || !canSample}
						title={
							canSample
								? "仅添加这句话的声音"
								: "请先确认人物归属，再添加声纹样例"
						}
						onClick={() => void apply({ kind: "sample" })}
					>
						<Icon name="voice" />
						{saving === "sample" ? "正在提交…" : "加入声纹样例"}
					</SurfaceButton>
				)}
				<IconButton
					type="button"
					label="关闭人物选择"
					disabled={pending}
					onClick={onClose}
				>
					<Icon name="close" />
				</IconButton>
			</header>
			<div className="speaker-picker-body">
				<div className="speaker-picker-search">
					<Icon name="search" />
					<SearchInput
						ref={search}
						id={`${id}-search`}
						aria-label="搜索人物或输入新名字"
						className="speaker-picker-input"
						placeholder="搜索人物或输入新名字…"
						autoComplete="off"
						disabled={pending || !peopleReady}
						value={query}
						onValueChange={(value) => {
							if (options.current) options.current.scrollTop = 0;
							setQuery(value);
							setChoice((current) =>
								current?.kind === "create"
									? { kind: "create", name: value.trim() }
									: null,
							);
							setError("");
						}}
					/>
				</div>
				<div
					className="speaker-picker-results"
					style={{
						height: `calc(${visibleRows} * var(--control-height-comfortable) + 2 * var(--space-2))`,
					}}
				>
					<div className="speaker-picker-options" ref={options}>
						<LoadBoundary
							ready={peopleReady}
							error={peopleError}
							retry={onPeopleRetry}
							label="人物"
							rows={2}
						>
							{matches.map((person) => {
								const selected =
									choice?.kind === "existing" && choice.personId === person.id;
								return (
									<SurfaceButton
										variant="row"
										key={person.id}
										className="speaker-picker-option"
										aria-pressed={selected}
										disabled={pending || !peopleReady}
										onClick={() => {
											setChoice({ kind: "existing", personId: person.id });
											setError("");
										}}
									>
										<PersonAvatar
											person={person}
											className="speaker-picker-avatar"
										/>
										<span
											className="speaker-picker-option-name"
											title={person.display_name}
										>
											{person.display_name}
										</span>
										{(person.enrollment_pending ||
											person.sample_count === 0) && (
											<small className="speaker-picker-sample-status">
												{person.enrollment_pending
													? "正在学习声纹"
													: "待补充声纹"}
											</small>
										)}
										<span className="speaker-picker-check" aria-hidden="true">
											{selected && <Icon name="check" />}
										</span>
									</SurfaceButton>
								);
							})}
							{(!trimmed || canCreate) && (
								<SurfaceButton
									variant="row"
									className="speaker-picker-option speaker-picker-create"
									aria-pressed={choice?.kind === "create"}
									disabled={pending || !peopleReady}
									onClick={() => {
										setChoice({ kind: "create", name: trimmed });
										if (!trimmed) search.current?.focus();
										setError("");
									}}
								>
									<span className="speaker-picker-avatar" aria-hidden="true">
										<Icon name="plus" />
									</span>
									<span
										className="speaker-picker-option-name"
										title={trimmed || undefined}
									>
										{trimmed ? `新建并指定「${trimmed}」` : "新建并指定人物"}
									</span>
									<span className="speaker-picker-check" aria-hidden="true">
										{choice?.kind === "create" && <Icon name="check" />}
									</span>
								</SurfaceButton>
							)}
							{people.length === 0 && !trimmed && (
								<p className="speaker-picker-empty">
									还没有人物，输入姓名即可创建。
								</p>
							)}
						</LoadBoundary>
						{anonymous
							.filter((s) => s.name.includes(trimmed))
							.map((speaker) => (
								<SurfaceButton
									variant="row"
									key={speaker.group_id}
									className="speaker-picker-option speaker-picker-local"
									aria-pressed={
										choice?.kind === "local" &&
										choice.groupId === speaker.group_id
									}
									disabled={pending || speaker.group_id === currentGroup}
									onClick={() => {
										setChoice({ kind: "local", groupId: speaker.group_id });
										setError("");
									}}
								>
									<span className="speaker-picker-avatar" aria-hidden="true">
										{speaker.name.replace("说话人 ", "")}
									</span>
									<span
										className="speaker-picker-option-name"
										title={speaker.name}
									>
										{speaker.name}
									</span>
									<span className="speaker-picker-check" aria-hidden="true">
										{speaker.group_id === currentGroup
											? "当前"
											: choice?.kind === "local" &&
												choice.groupId === speaker.group_id && (
													<Icon name="check" />
												)}
									</span>
								</SurfaceButton>
							))}
					</div>
					{error && (
						<p className="speaker-picker-error" role="alert">
							{error}
						</p>
					)}
				</div>
				<div className="speaker-picker-scope">
					<SegmentedOptions
						label="应用范围"
						disabled={pending || !canApplyGroup}
						value={entire ? "all" : "sentence"}
						options={[
							{ value: "sentence", label: "仅这句话" },
							...(canApplyGroup
								? [{ value: "all", label: "本场中该说话人的全部发言" }]
								: []),
						]}
						onChange={(v) => setUseGroup(v === "all")}
					/>
				</div>
			</div>
			<footer className="speaker-picker-footer">
				{personId && (
					<SurfaceButton
						variant="text"
						className="speaker-picker-unbind"
						disabled={pending}
						onClick={() => void apply({ kind: "unbind", entire })}
					>
						{saving === "unbind" ? "正在取消…" : "取消人物归属"}
					</SurfaceButton>
				)}
				<SurfaceButton
					variant="text"
					className="speaker-picker-cancel"
					disabled={pending}
					onClick={onClose}
				>
					取消
				</SurfaceButton>
				<Button
					type="button"
					tone="primary"
					disabled={pending || !validChoice}
					onClick={() => {
						if (choice && validChoice)
							void apply({ kind: "bind", choice, entire });
					}}
				>
					{saving === "bind" ? "正在保存…" : "确认"}
				</Button>
			</footer>
		</div>,
		anchor.closest("dialog") ?? document.body,
	);
}
