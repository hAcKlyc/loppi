import { invoke } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useRef, useState } from "react";
import { userError } from "./api";
import wordmarkReversed from "./assets/brand/wordmark-reversed.svg";
import { type CaptureTarget, captureStatusView } from "./capture-status";
import {
	commentCanSubmit,
	commentEnterSubmits,
	type EntryGeometry,
	type EntryKind,
	EntryRequests,
	type EntrySnapshot,
	type EntryView,
	entryAppearance,
	getEntrySnapshot,
	type ScreenshotScope,
	topRabbitMotion,
} from "./entry-api";
import { desktopPlatform } from "./platform";
import { Rabbit } from "./Rabbit";
import {
	type Disclosure,
	ScreenshotDisclosure,
	screenshotFeedback,
} from "./ScreenshotDisclosure";
import "./App.css";
import "./entry.css";
import "./entry-disclosure.css";

const initial: EntrySnapshot = {
	sequence: 0,
	state: null,
	error: null,
	mode: "top",
	appearance: "waiting",
	detail: null,
	control: null,
	notice: null,
};
function Glyph({
	kind,
}: {
	kind: "screenshot" | "mark" | "comment" | "pause" | "resume" | "start";
}) {
	return (
		<svg
			width="22"
			height="22"
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="var(--stroke-icon)"
			strokeLinecap="round"
			strokeLinejoin="round"
			aria-hidden="true"
		>
			{kind === "screenshot" ? (
				<>
					<path d="M8 5 9.5 3h5L16 5h4v15H4V5Z" />
					<circle cx="12" cy="12" r="4" />
				</>
			) : kind === "mark" ? (
				<path d="m12 3 2.8 5.7 6.2.9-4.5 4.4 1.1 6.2-5.6-3-5.6 3 1.1-6.2L3 9.6l6.2-.9Z" />
			) : kind === "comment" ? (
				<>
					<path d="M4 4h16v13H9l-5 4Z" />
					<path d="M8 8h8M8 12h5" />
				</>
			) : kind === "pause" ? (
				<path d="M8 5v14M16 5v14" />
			) : (
				<path d="m8 4 11 8-11 8Z" />
			)}
		</svg>
	);
}
export function FloatingWidget() {
	const [snapshot, setSnapshot] = useState(initial);
	const snapshotRef = useRef(snapshot);
	snapshotRef.current = snapshot;
	const [view, setView] = useState<EntryView>("collapsed");
	const [panelReady, setPanelReady] = useState(false);
	const viewRef = useRef(view);
	viewRef.current = view;
	const [geometry, setGeometry] = useState<EntryGeometry>({
		width: 44,
		height: 32,
		band: 32,
		rabbit_x: 8,
		rabbit_y: 2,
		top_band: 32,
		top_shift: 296,
		menu_y: 8,
	});
	const [draft, setDraft] = useState("");
	const draftRef = useRef("");
	draftRef.current = draft;
	const anchor = useRef<number | null>(null);
	const commentInput = useRef<HTMLInputElement>(null);
	const composing = useRef(false);
	const requests = useRef(new EntryRequests());
	const active = useRef(new Set<EntryKind>());
	const [busy, setBusy] = useState<Partial<Record<EntryKind, boolean>>>({});
	const [uncertain, setUncertain] = useState<
		Partial<Record<EntryKind, boolean>>
	>({});
	const [feedback, setFeedback] = useState("");
	const [disclosure, setDisclosure] = useState<Disclosure | null>(null);
	const shotSerial = useRef(0);
	const checkingShot = useRef(false);
	const cancelShot = useRef<HTMLButtonElement>(null);
	const afterCollapse = useRef<null | {
		mode: EntrySnapshot["mode"];
		capture: () => void;
	}>(null);

	const feedbackTimer = useRef<number | undefined>(undefined);
	const [action, setAction] = useState<{
		name: "curious" | "nod";
		id: number;
	} | null>(null);
	const [nativeVisible, setNativeVisible] = useState(true);
	const actionSerial = useRef(0);
	const pointerInside = useRef(false);
	const focusInside = useRef(false);
	const keyboardExpand = useRef(false);
	const commentFocusIntent = useRef<number | "new" | null>(null);
	const inhibit = useRef(false);
	const dragging = useRef(false);
	const rabbitButton = useRef<HTMLButtonElement>(null);
	const collapseTimer = useRef<number | undefined>(undefined);
	const layoutQueue = useRef(Promise.resolve());
	const generation = useRef(0);
	const mounted = useRef(false);
	const [ready, setReady] = useState(false);
	const restoreFocus = useRef(true);
	const lastMode = useRef(snapshot.mode);
	const notice = useRef(0);
	const focusComment = useCallback((intent: number) => {
		if (
			mounted.current &&
			viewRef.current === "panel" &&
			snapshotRef.current.mode === "top" &&
			commentFocusIntent.current === intent &&
			document.activeElement !== commentInput.current
		)
			commentInput.current?.focus();
	}, []);

	const showFeedback = useCallback((text: string) => {
		window.clearTimeout(feedbackTimer.current);
		setFeedback(text);
		feedbackTimer.current = window.setTimeout(() => setFeedback(""), 3200);
	}, []);
	const respond = useCallback(
		(name: "curious" | "nod") =>
			setAction({ name, id: ++actionSerial.current }),
		[],
	);
	const collapse = useCallback((restore = true, suppress = false) => {
		window.clearTimeout(collapseTimer.current);
		shotSerial.current++;
		checkingShot.current = false;
		setDisclosure(null);
		afterCollapse.current = null;
		restoreFocus.current = restore;
		if (suppress && viewRef.current !== "collapsed") inhibit.current = true;
		generation.current++;
		if (
			!draftRef.current.trim() &&
			!requests.current.isBusy("comment") &&
			!requests.current.isUncertain("comment")
		)
			anchor.current = null;
		const focused = document.activeElement;
		if (focused instanceof HTMLElement) focused.blur();
		focusInside.current = false;
		keyboardExpand.current = false;
		commentFocusIntent.current = null;
		viewRef.current = "collapsed";
		setPanelReady(false);
		setView("collapsed");
	}, []);
	const openPanel = useCallback(
		(explicit = false) => {
			window.clearTimeout(collapseTimer.current);
			if (
				dragging.current ||
				afterCollapse.current ||
				viewRef.current !== "collapsed"
			)
				return;
			if (explicit) inhibit.current = false;
			if (inhibit.current) return;
			keyboardExpand.current = focusInside.current;
			if (snapshotRef.current.mode === "top") {
				anchor.current ??= Date.now();
				commentFocusIntent.current = "new";
			}
			viewRef.current = "panel";
			setPanelReady(false);
			setView("panel");
			respond("curious");
		},
		[respond],
	);
	const leave = useCallback(() => {
		pointerInside.current = false;

		window.clearTimeout(collapseTimer.current);
		collapseTimer.current = window.setTimeout(() => {
			if (
				!pointerInside.current &&
				!focusInside.current &&
				!keyboardExpand.current &&
				viewRef.current === "panel" &&
				!dragging.current
			)
				collapse(false);
		}, 200);
	}, [collapse]);
	useEffect(() => {
		mounted.current = true;
		document.body.classList.add("floating-body");
		let disposed = false;
		const accept = (next: EntrySnapshot) => {
			if (disposed) return;
			if (next.sequence < snapshotRef.current.sequence) return;
			if (lastMode.current !== next.mode) {
				lastMode.current = next.mode;
				collapse(true, true);
			}
			snapshotRef.current = next;
			setSnapshot(next);
			setReady(true);
			if (next.notice && next.notice.id !== notice.current) {
				notice.current = next.notice.id;
				showFeedback(next.notice.message);
			}
		};
		const subscriptions = [
			listen<EntrySnapshot>("loppi-entry-snapshot", (event) =>
				accept(event.payload),
			),
			listen<{
				kind: number;
				value: number;
				generation: number;
				geometry?: EntryGeometry;
				error?: string | null;
			}>("loppi-entry-native", ({ payload }) => {
				if (disposed) return;
				if (payload.kind === 1) {
					if (payload.value) {
						pointerInside.current = true;
						openPanel();
					} else leave();
				} else if (payload.kind === 2) collapse(false, true);
				else if (payload.kind === 3) {
					collapse(false, true);
					if (payload.geometry) setGeometry(payload.geometry);
				} else if (payload.kind === 7) {
					inhibit.current = false;
				} else if (payload.kind === 5) {
					dragging.current = !!payload.value;
					if (payload.value) collapse(false, true);
					if (payload.error) showFeedback(userError(payload.error));
					if (payload.geometry) setGeometry(payload.geometry);
				} else if (payload.kind === 10) rabbitButton.current?.click();
				else if (payload.kind === 6) setNativeVisible(!!payload.value);
				else if (
					payload.kind === 8 &&
					payload.generation === generation.current &&
					viewRef.current === "panel" &&
					snapshotRef.current.mode === "top"
				) {
					if (payload.geometry) setGeometry(payload.geometry);
					setPanelReady(true);
				} else if (payload.kind === 9 && payload.value)
					focusComment(payload.generation);
			}),
		];
		void Promise.all(subscriptions)
			.then(() => getEntrySnapshot())
			.then(accept)
			.catch((error) => {
				if (!disposed) showFeedback(userError(error));
			});
		return () => {
			disposed = true;
			mounted.current = false;
			generation.current++;
			for (const subscription of subscriptions)
				void subscription.then((unlisten) => unlisten());
			window.clearTimeout(collapseTimer.current);
			window.clearTimeout(feedbackTimer.current);
			document.body.classList.remove("floating-body");
		};
	}, [collapse, leave, openPanel, showFeedback, focusComment]);
	const showingDisclosure = disclosure !== null;
	const hasFeedback = !!feedback && !showingDisclosure;
	const status = captureStatusView(snapshot);
	const hasPlan = Boolean(status.plan);
	const hasDetail =
		!showingDisclosure &&
		(!!snapshot.detail || hasPlan || !!status.issues?.length);
	const [, refreshClock] = useState(0);
	// The host need not broadcast on an ordinary midnight. Reformat only
	// while a dated plan is actually visible, including after a timezone change.
	useEffect(() => {
		if (view !== "panel" || !hasPlan) return;
		const timer = window.setInterval(
			() => refreshClock((value) => value + 1),
			1000,
		);
		return () => window.clearInterval(timer);
	}, [view, hasPlan]);
	const mode = snapshot.mode;
	useEffect(() => {
		if (!ready) return;
		const token = ++generation.current;
		const desired = view;
		if (
			desired === "panel" &&
			mode === "top" &&
			commentFocusIntent.current === "new"
		)
			commentFocusIntent.current = token;
		layoutQueue.current = layoutQueue.current
			.then(async () => {
				if (
					!mounted.current ||
					token !== generation.current ||
					mode !== snapshotRef.current.mode
				)
					return;
				if (
					desired === "collapsed" ||
					(mode === "floating" && !showingDisclosure)
				)
					await invoke("entry_focus", {
						acquire: false,
						restore: restoreFocus.current,
						generation: token,
					});
				const next = await invoke<EntryGeometry | null>("entry_layout", {
					view: showingDisclosure ? "disclosure" : desired,
					generation: token,
					feedback: hasFeedback,
					detail: hasDetail,
					suppress: inhibit.current,
				});
				if (
					!mounted.current ||
					token !== generation.current ||
					mode !== snapshotRef.current.mode
				)
					return;
				if (!next) {
					afterCollapse.current = null;
					return;
				}
				setGeometry(next);
				if (showingDisclosure) {
					await invoke("entry_focus", {
						acquire: true,
						restore: false,
						generation: token,
					});
					if (token === generation.current) cancelShot.current?.focus();
				} else if (
					desired === "collapsed" &&
					afterCollapse.current?.mode === mode
				) {
					const job = afterCollapse.current;
					afterCollapse.current = null;
					job.capture();
				}
			})
			.catch((error) => {
				if (token !== generation.current) return;
				afterCollapse.current = null;
				if (mounted.current) showFeedback(userError(error));
			});
	}, [
		ready,
		view,
		mode,
		hasDetail,
		hasFeedback,
		showFeedback,
		showingDisclosure,
	]);
	// Native completion makes the expanded editor visible; activation is a
	// separate confirmation. Feedback/detail relayouts never create new intent.
	useEffect(() => {
		const intent = commentFocusIntent.current;
		if (
			!panelReady ||
			view !== "panel" ||
			mode !== "top" ||
			typeof intent !== "number"
		)
			return;
		void invoke<boolean>("entry_focus", {
			acquire: true,
			restore: false,
			generation: intent,
		})
			.then((acquired) => {
				if (acquired) focusComment(intent);
			})
			.catch((error) => {
				if (mounted.current) showFeedback(userError(error));
			});
	}, [panelReady, view, mode, focusComment, showFeedback]);

	const perform = async (
		kind: EntryKind,
		scope?: ScreenshotScope,
		trigger?: number,
		confirmation?: ScreenshotScope,
	) => {
		if (active.current.has(kind) || requests.current.isBusy(kind)) return;
		if (
			kind === "comment" &&
			!requests.current.isUncertain(kind) &&
			!commentCanSubmit(draftRef.current, composing.current)
		)
			return;
		active.current.add(kind);
		const text = kind === "comment" ? draftRef.current : null;
		const savedAnchor =
			kind === "comment"
				? (anchor.current ?? Date.now())
				: (trigger ?? Date.now());
		if (
			snapshotRef.current.mode === "top" &&
			kind !== "control" &&
			viewRef.current !== "collapsed"
		)
			collapse(true, true);
		setBusy((current) => ({ ...current, [kind]: true }));
		try {
			if (kind === "screenshot" && !requests.current.isUncertain(kind)) {
				const privacy = await invoke<{ screen_and_system_audio: number }>(
					"privacy_status",
				);
				if (privacy.screen_and_system_audio !== 1) {
					const granted = await invoke<number>("request_screenshot_permission");
					if (granted !== 1) {
						showFeedback(
							desktopPlatform() === "windows"
								? "当前桌面无法截图，请解锁 Windows 并保持桌面可见后重试"
								: "截屏暂不可用，请检查屏幕访问设置后重试",
						);
						return;
					}
				}
			}
			const result = await requests.current.send(
				kind,
				savedAnchor,
				text,
				kind === "screenshot"
					? { screenshot_scope: scope, screenshot_confirmation: confirmation }
					: kind === "control"
						? { control: snapshotRef.current.control }
						: undefined,
			);
			setUncertain((current) => ({
				...current,
				[kind]: result.outcome === "uncertain",
			}));
			if (result.outcome === "confirmed") {
				if (kind === "comment") {
					setDraft("");
					draftRef.current = "";
					anchor.current = null;
				}
				if (kind !== "control") {
					respond("nod");
					showFeedback(
						kind === "mark"
							? "已标记重点"
							: kind === "screenshot"
								? screenshotFeedback(result.response)
								: "评论已保存",
					);
				}
			} else
				showFeedback(
					result.outcome === "uncertain"
						? kind === "control" && control === "pause"
							? "正在核对暂停结果"
							: "结果尚未确认，再次操作可确认原记录"
						: userError(result.message ?? "保存未完成，请重试"),
				);
		} catch (error) {
			setUncertain((current) => ({
				...current,
				[kind]: requests.current.isUncertain(kind),
			}));
			showFeedback(userError(error));
		} finally {
			active.current.delete(kind);
			setBusy((current) => ({ ...current, [kind]: false }));
		}
	};
	const requestScreenshot = async (confirm?: ScreenshotScope) => {
		if (
			checkingShot.current ||
			active.current.has("screenshot") ||
			afterCollapse.current
		)
			return;
		if (requests.current.isUncertain("screenshot")) {
			await perform("screenshot");
			return;
		}
		const serial = ++shotSerial.current;
		const trigger = Date.now();
		checkingShot.current = true;
		window.clearTimeout(feedbackTimer.current);
		setFeedback("");
		const delay = window.setTimeout(() => {
			if (mounted.current && shotSerial.current === serial)
				setDisclosure("checking");
		}, 180);
		if (confirm) setDisclosure("checking");
		try {
			const result = await invoke<{
				scope: ScreenshotScope;
				needs_confirmation: boolean;
			}>("entry_screenshot_status");
			if (
				!mounted.current ||
				shotSerial.current !== serial ||
				viewRef.current !== "panel"
			)
				return;
			if (
				!result ||
				![
					"local",
					"deepseek_original_v1",
					"deepseek_original_paused_v1",
				].includes(result.scope) ||
				typeof result.needs_confirmation !== "boolean"
			) {
				setDisclosure("error");
				return;
			}
			if (
				result.scope !== "local" &&
				result.needs_confirmation &&
				confirm !== result.scope
			) {
				setDisclosure(result.scope);
				return;
			}
			// The native entry window is also excluded from capture. Release
			// focus and await the compact layout before starting any capture.
			collapse(true, true);
			afterCollapse.current = {
				mode: snapshotRef.current.mode,
				// Bind the explicit approval only to this matching capture. The
				// cancellable status call above never receives consent.
				capture: () =>
					void perform(
						"screenshot",
						result.scope,
						trigger,
						confirm === result.scope ? confirm : undefined,
					),
			};
		} catch {
			if (mounted.current && shotSerial.current === serial)
				setDisclosure("error");
		} finally {
			window.clearTimeout(delay);
			if (shotSerial.current === serial) checkingShot.current = false;
		}
	};
	const openComment = async () => {
		if (snapshotRef.current.mode === "floating") {
			try {
				await invoke("show_main");
				await emit("loppi-open-comment", { anchor_ms: Date.now() });
			} catch (error) {
				showFeedback(userError(error));
			}
		}
	};
	const openSettings = async (target?: CaptureTarget) => {
		try {
			await invoke("show_main");
			await emit("loppi-open-settings", target ?? null);
		} catch (error) {
			showFeedback(userError(error));
		}
	};
	const control =
		status.issues?.length && !status.action ? null : snapshot.control;
	const controlLabel = uncertain.control
		? "核对结果"
		: busy.control
			? control === "pause"
				? "正在暂停"
				: "处理中"
			: control === "pause"
				? "暂停"
				: control === "start"
					? "开始"
					: control === "resume"
						? "继续"
						: "暂不可用";
	const details = hasDetail && (
		<div className="entry-message">
			{status.plan ? (
				<>
					<span>
						{status.plan.when ? (
							<>
								下次自动开录 <b>{status.plan.when}</b>
							</>
						) : (
							status.plan.subtitle
						)}
					</span>
					{status.plan.check ? (
						<button
							type="button"
							onClick={() =>
								void getEntrySnapshot(true).catch(() =>
									showFeedback("请稍后重试"),
								)
							}
						>
							重新检查
						</button>
					) : (
						<button type="button" onClick={() => void openSettings("schedule")}>
							查看计划
						</button>
					)}
				</>
			) : status.action === "retry" ? (
				<>
					<span>{status.label}</span>
					<button
						type="button"
						onClick={() =>
							void getEntrySnapshot(true).catch(() =>
								showFeedback("请稍后重试"),
							)
						}
					>
						重新检查
					</button>
				</>
			) : status.issues?.length ? (
				<>
					<span>
						{status.label}
						{(status.issues.length === 1 || status.systemPermission) &&
							` · ${status.subtitle}`}
					</span>
					{status.issues.map((source) => (
						<button
							key={source}
							type="button"
							onClick={() => void openSettings(source)}
						>
							检查{source === "system" ? "电脑声音" : "麦克风"}
						</button>
					))}
				</>
			) : (
				<button type="button" onClick={() => void openSettings()}>
					{snapshot.detail} ↗
				</button>
			)}
		</div>
	);
	const disclosurePanel = disclosure && (
		<ScreenshotDisclosure
			state={disclosure}
			cancelRef={cancelShot}
			cancel={() => collapse(true, true)}
			proceed={(scope) => void requestScreenshot(scope)}
		/>
	);
	const isTop = snapshot.mode === "top";
	const expanded = view !== "collapsed";
	const rabbitSize = 52;
	const pendingComment = !!busy.comment || !!uncertain.comment;
	const rabbit = (
		<Rabbit
			state={entryAppearance(snapshot)}
			action={action}
			visible={nativeVisible}
		/>
	);
	return (
		<div
			role="toolbar"
			aria-label="loppi 常驻入口"
			data-platform={desktopPlatform()}
			className={`entry-root ${isTop ? "entry-top" : "entry-floating"}`}
			data-menu-down={geometry.menu_y > 8}
			data-detail={hasDetail}
			data-disclosure={showingDisclosure}
			style={
				{
					"--entry-band": `${geometry.band}px`,
					...(isTop
						? topRabbitMotion(
								geometry.top_band,
								geometry.top_shift,
								hasFeedback,
							)
						: {
								"--entry-rabbit-x": `${geometry.rabbit_x}px`,
								"--entry-rabbit-y": `${geometry.rabbit_y}px`,
								"--entry-menu-y": `${geometry.menu_y}px`,
								"--entry-detail-x": `${geometry.rabbit_x < 34 ? geometry.width - 31 : 8}px`,
								"--entry-detail-y": `${geometry.rabbit_y + 19}px`,
							}),
				} as React.CSSProperties & Record<`--${string}`, string>
			}
			onFocusCapture={() => {
				focusInside.current = true;
				openPanel(true);
			}}
			onBlurCapture={(event) => {
				if (!event.currentTarget.contains(event.relatedTarget)) {
					focusInside.current = false;
					if (!pointerInside.current) leave();
				}
			}}
			onKeyDown={(event) => {
				if (
					event.key === "Escape" &&
					!composing.current &&
					!event.nativeEvent.isComposing
				) {
					event.preventDefault();
					collapse(true, true);
				}
			}}
		>
			{isTop ? (
				<div className="notch-surface" data-ready={panelReady} data-view={view}>
					{disclosurePanel}
					{expanded && !disclosure && (
						<>
							<img
								className="notch-wordmark"
								src={wordmarkReversed}
								alt="loppi"
								draggable={false}
							/>
							<div className="notch-tools">
								<div
									className="notch-actions"
									role="toolbar"
									aria-label="快速操作"
								>
									<button
										type="button"
										disabled={!!busy.screenshot}
										onClick={() => void requestScreenshot()}
										title={uncertain.screenshot ? "确认原截屏结果" : undefined}
									>
										<Glyph kind="screenshot" />
										<span>{uncertain.screenshot ? "核对截图" : "截图"}</span>
									</button>
									<button
										type="button"
										disabled={!!busy.mark}
										onClick={() => void perform("mark")}
										title={uncertain.mark ? "确认原重点结果" : undefined}
									>
										<Glyph kind="mark" />
										<span>重点</span>
									</button>
								</div>
								<div className="notch-composer">
									<input
										ref={commentInput}
										type="text"
										aria-label="留下评论"
										placeholder="留下一句话，回车保存…"
										value={draft}
										readOnly={pendingComment}
										spellCheck={false}
										onChange={(event) => {
											setDraft(event.target.value);
											draftRef.current = event.target.value;
										}}
										onCompositionStart={() => {
											composing.current = true;
										}}
										onCompositionEnd={() => {
											composing.current = false;
										}}
										onKeyDown={(event) => {
											if (
												commentEnterSubmits(
													{
														key: event.key,
														shiftKey: event.shiftKey,
														keyCode: event.keyCode,
														isComposing: event.nativeEvent.isComposing,
													},
													composing.current,
												)
											) {
												event.preventDefault();
												void perform("comment");
											}
										}}
									/>
									<button
										className="comment-send"
										type="button"
										aria-label={
											uncertain.comment ? "确认原评论结果" : "保存评论"
										}
										title={uncertain.comment ? "确认原评论结果" : "回车保存"}
										disabled={
											!!busy.comment ||
											(!uncertain.comment && !commentCanSubmit(draft, false))
										}
										onClick={() => void perform("comment")}
									>
										{uncertain.comment ? (
											"确认"
										) : (
											<span aria-hidden="true">↵</span>
										)}
									</button>
								</div>
							</div>
							{(control || uncertain.control) && (
								<button
									type="button"
									className="entry-record-control"
									disabled={!!busy.control}
									onClick={() => void perform("control")}
								>
									{controlLabel}
								</button>
							)}
							{details}
						</>
					)}
				</div>
			) : (
				<>
					{disclosurePanel}
					{!isTop && view === "panel" && !disclosure && (
						<div className="rabbit-menu" role="toolbar" aria-label="快速操作">
							{details}
							<button
								type="button"
								disabled={!control || !!busy.control}
								onClick={() => void perform("control")}
							>
								<Glyph kind={control ?? "resume"} />
								<span>{controlLabel}</span>
							</button>
							<button type="button" onClick={() => void openComment()}>
								<Glyph kind="comment" />
								<span>评论</span>
							</button>
							<button
								type="button"
								disabled={!!busy.screenshot}
								onClick={() => void requestScreenshot()}
							>
								<Glyph kind="screenshot" />
								<span>{uncertain.screenshot ? "核对截图" : "截图"}</span>
							</button>
						</div>
					)}
					<button
						type="button"
						className="entry-rabbit"
						ref={rabbitButton}
						style={{
							width: rabbitSize,
							height: rabbitSize,
						}}
						aria-label={isTop ? "loppi 快速操作" : "标记重点；拖动以移动兔子"}
						title={!isTop && snapshot.detail ? snapshot.detail : undefined}
						onPointerDown={(event) => {
							if (
								desktopPlatform() !== "windows" ||
								isTop ||
								event.button !== 0
							)
								return;
							event.preventDefault();
							void getCurrentWindow()
								.startDragging()
								.catch((error) => showFeedback(userError(String(error))));
						}}
						onMouseEnter={() => {
							pointerInside.current = true;
							openPanel();
						}}
						onClick={(event) => {
							// Windows' native drag owner emits one synthetic click when released
							// without movement; keyboard activation also has detail === 0.
							if (desktopPlatform() === "windows" && event.detail !== 0) return;
							if (isTop) openPanel(true);
							else if (!dragging.current) void perform("mark");
						}}
					>
						{rabbit}
					</button>
				</>
			)}
			{isTop && (
				<button
					key="top-rabbit"
					type="button"
					className="entry-rabbit notch-rabbit-control"
					data-view={view}
					data-ready={panelReady}
					aria-label="loppi 快速操作"
					hidden={!!disclosure}
					tabIndex={expanded ? -1 : 0}
					onMouseEnter={() => {
						pointerInside.current = true;
						openPanel();
					}}
					onClick={() => {
						if (viewRef.current === "collapsed") openPanel(true);
					}}
				>
					{rabbit}
				</button>
			)}
			{hasFeedback && (
				<div
					className={`entry-feedback ${!isTop && expanded ? "menu-feedback" : ""}`}
					role="status"
				>
					{feedback}
				</div>
			)}
		</div>
	);
}
