import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { AgentAccess } from "./AgentAccess";
import {
	type CalendarDays,
	type CloudProvider,
	type CloudQueue,
	type CloudTask,
	calendarDays,
	core,
	dayBounds,
	deleteEvent,
	isEventStale,
	type Moment,
	type ReviewItem,
	type Sources,
	type TimelineDay,
	type TimelineItem,
	time,
	timelineDay,
	userError,
} from "./api";
import wordmark from "./assets/brand/wordmark.svg";
import appIcon from "./assets/rabbit/app-icon-square.png";
import { CaptureStatus, useCaptureControl } from "./CaptureStatus";
import {
	Button,
	Field,
	Modal,
	Select,
	SurfaceButton,
	TextArea,
	TextInput,
} from "./Controls";
import type { CaptureTarget } from "./capture-status";
import { QueueIntents } from "./cloud-queue";
import { DataDialog } from "./DataDialog";
import {
	DesktopLifecycle,
	useDesktopLifecycle,
	useReadsSuspended,
} from "./DesktopLifecycle";
import { DetailDrawer } from "./DetailDrawer";
import { DraftDialogs, useDraftControls } from "./DraftControls";
import {
	contains,
	type DetailDraft,
	draftHidden,
	draftMatches,
	getDrafts,
	intersectsCleanup,
	locationItem,
	onCleanup,
	type ReturnPoint,
	sameSource,
	verifyDrafts,
} from "./detail-drafts";
import { type EntrySnapshot, getEntrySnapshot } from "./entry-api";
import { PeopleView } from "./PeopleView";
import { desktopPlatform } from "./platform";
import { useStartupTrace } from "./startup-trace";
import type { DetailHit } from "./TimelineSearch";
import { TimelineView } from "./TimelineView";
import { adjacentRecordedDay, monthBoundaries } from "./timeline-view";
import { usePeople } from "./usePeople";
import { QueueView, SettingsView } from "./WorkspaceViews";
import "./App.css";
import "./analysis.css";

import type { AttentionKind } from "./api";
import { OnboardingView } from "./OnboardingView";
import { RestartUpdate } from "./SoftwareUpdate";
import type { ModelState, PrivacyStatus } from "./setup";
import { useAppUpdate } from "./useAppUpdate";
import { useCleanupReceipts } from "./useCleanupReceipts";
import type { WorkflowSection } from "./WorkflowSettings";

type Page =
	| "timeline"
	| "queue"
	| "people"
	| "settings"
	| "agents"
	| "onboarding";
type EventForm = { mode: "create" | "edit"; item?: TimelineItem };
type EventTool = { item: TimelineItem; mode: "split" | "merge" };
type DataAction = { kind: "export" | "cleanup"; item: TimelineItem };

function localInput(timestamp: number): string {
	const d = new Date(timestamp);
	return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}T${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

function errorText(error: unknown): string {
	return userError(error);
}

function App() {
	return (
		<DesktopLifecycle>
			<Workspace />
		</DesktopLifecycle>
	);
}

const retryDelays = [250, 500, 750, 1000];
const transientRead = /^(core_transport|query_timeout|read_busy|db_locked):/;

const emptyDay: TimelineDay = { items: [], materials: [], gaps: [] };

function withoutLiveSources(day: TimelineDay) {
	const clear = (rows: TimelineItem[]) =>
		rows.some((row) => row.recording_sources?.length)
			? rows.map((row) =>
					row.recording_sources?.length
						? { ...row, recording_sources: [] }
						: row,
				)
			: rows;
	const items = clear(day.items);
	const materials = clear(day.materials);
	return items === day.items && materials === day.materials
		? day
		: { ...day, items, materials };
}

function Workspace() {
	const lifecycle = useDesktopLifecycle();
	const suspended = useReadsSuspended();
	const connecting =
		lifecycle.phase === "connecting" || lifecycle.phase === "disconnected";
	const update = useAppUpdate();
	const draftControl = useDraftControls();
	const [returnPoint, setReturnPoint] = useState<ReturnPoint>();
	const currentPosition = useRef<number | undefined>(undefined);
	const rememberPosition = useCallback((at: number) => {
		currentPosition.current = at;
	}, []);
	const [page, setPage] = useState<Page>("timeline");
	const [analysisEntrySection, setAnalysisEntrySection] =
		useState<WorkflowSection>();
	const [settingsProvider, setSettingsProvider] =
		useState<CloudProvider | null>(null);
	const [captureTarget, setCaptureTarget] = useState<{ row: CaptureTarget }>();
	useEffect(() => {
		if (page !== "settings") {
			setSettingsProvider(null);
			setCaptureTarget(undefined);
		}
	}, [page]);
	const [setupCompleted, setSetupCompleted] = useState<boolean | null>(null);
	const [setupError, setSetupError] = useState("");
	const setupLoading = useRef(false);
	const loadSetup = useCallback(async (recover = false) => {
		if (setupLoading.current) return;
		setupLoading.current = true;
		setSetupError("");
		try {
			const result = await invoke<{ completed: boolean }>("onboarding_status", {
				recover,
			});
			setSetupCompleted(result.completed);
			if (!result.completed) setPage("onboarding");
		} catch (e) {
			setSetupError(errorText(e));
		} finally {
			setupLoading.current = false;
		}
	}, []);
	useEffect(() => {
		void loadSetup();
	}, [loadSetup]);
	const [date, setDate] = useState(() => new Date());
	const [timeline, setTimeline] = useState<TimelineDay>(emptyDay);
	// Keep the last Core snapshot intact until its write is confirmed. A poll,
	// focus change or day switch can deliver more snapshots during that write.
	const [removing, setRemoving] = useState<string[]>([]);
	const { materials, gaps } = timeline;
	const items = removing.length
		? timeline.items.filter((item) => !item.id || !removing.includes(item.id))
		: timeline.items;
	const [calendar, setCalendar] = useState<CalendarDays | null>(null);
	const [adjacentDays, setAdjacentDays] = useState<{
		newer: number | null;
		older: number | null;
	} | null>(null);
	const [dayMoments, setDayMoments] = useState<Moment[]>([]);
	const [dayMomentsError, setDayMomentsError] = useState("");
	const [loading, setLoading] = useState(true);
	const [timelineReady, setTimelineReady] = useState(false);
	const [timelineError, setTimelineError] = useState("");
	const [retryRead, setRetryRead] = useState<{
		request: number;
		attempt: number;
	} | null>(null);
	const onTimeline = page === "timeline" && !suspended;
	const trace = useStartupTrace(
		setupCompleted !== null,
		onTimeline && timelineReady && !timelineError,
	);
	const [statusError, setStatusError] = useState("");
	const [observedSnapshot, setSnapshot] = useState<EntrySnapshot | null>(null);
	// A cached projection can be delivered before the corresponding lifecycle
	// event. Filter it during render, including batched disconnect/reconnects.
	const snapshot =
		observedSnapshot &&
		observedSnapshot.sequence > (lifecycle.observation_floor ?? -1)
			? observedSnapshot
			: null;
	const state = snapshot?.state ?? null;
	const captureSnapshot =
		suspended ||
		connecting ||
		statusError ||
		(!snapshot?.state && !snapshot?.error)
			? null
			: snapshot;
	const [privacy, setPrivacy] = useState<PrivacyStatus | null>(null);
	const [loginStatus, setLoginStatus] = useState<number | null>(null);
	const [queues, setQueues] = useState<CloudQueue[]>([]);
	const queueIntents = useRef(new QueueIntents());
	const latestQueues = useRef<CloudQueue[]>([]);
	// Polls and mutation receipts can arrive out of order. Keep the toast
	// and rendered controls on the same revision, even before React commits.
	const mergeQueues = useCallback((incoming?: CloudQueue[]) => {
		const previous = latestQueues.current;
		const merged = queueIntents.current.merge(previous, incoming ?? previous);
		latestQueues.current = merged;
		setQueues(merged);
		return merged;
	}, []);
	const [tasks, setTasks] = useState<CloudTask[]>([]);
	const [reviews, setReviews] = useState<ReviewItem[]>([]);
	const [libraryActive, setLibraryActive] = useState(false);
	const [pickerActive, setPickerActive] = useState(false);
	const [localCleanup, setLocalCleanup] = useState(0);
	// An unavailable status carries no new evidence of a cleanup.
	const lastGeneration = useRef(0);
	const cleanupGeneration = state?.cleanup_generation ?? lastGeneration.current;
	useEffect(() => {
		lastGeneration.current = cleanupGeneration;
	}, [cleanupGeneration]);
	const cleanupKey = `${cleanupGeneration}-${localCleanup}`;
	const [contextReady, setContextReady] = useState({
		queues: false,
	});
	const [contextErrors, setContextErrors] = useState({
		queues: "",
		models: "",
		privacy: "",
		login: "",
	});
	const [tasksReady, setTasksReady] = useState(false);
	const [reviewsReady, setReviewsReady] = useState(false);
	const [tasksError, setTasksError] = useState("");
	const [reviewsError, setReviewsError] = useState("");
	const tasksRequest = useRef(0);
	const [models, setModels] = useState<ModelState | null>(null);
	const [selection, setSelection] = useState<{
		item: TimelineItem;
		initialAt?: number;
		hit?: DetailHit;
		restore?: ReturnPoint;
		draftKey?: string;
	} | null>(null);
	const selected = selection?.item ?? null;
	const directory = usePeople(
		!suspended &&
			((page === "people" && libraryActive) || (!!selected && pickerActive)),
		cleanupKey,
		models?.speaker_phase,
	);
	const [form, setForm] = useState<EventForm | null>(null);
	const eventSubmission = useRef<{ id: string; key: string } | null>(null);
	const [tool, setTool] = useState<EventTool | null>(null);
	const [splitAt, setSplitAt] = useState("");
	const [leftTitle, setLeftTitle] = useState("");
	const [rightTitle, setRightTitle] = useState("");
	const [mergeTarget, setMergeTarget] = useState("");
	const [mergeTitle, setMergeTitle] = useState("");
	const [title, setTitle] = useState("");
	const [from, setFrom] = useState("");
	const [to, setTo] = useState("");
	const [sources, setSources] = useState<Sources>("both");
	const [dialogError, setDialogError] = useState("");
	const [toast, setToast] = useState<string | null>(null);
	const [busy, setBusy] = useState(false);
	const [commentOpen, setCommentOpen] = useState(false);
	const [dataAction, setDataAction] = useState<DataAction | null>(null);
	const [commentDraft, setCommentDraft] = useState("");
	const [commentAnchor, setCommentAnchor] = useState(0);
	const [momentVersion, setMomentVersion] = useState(0);
	const timelineRequest = useRef(0);
	const selectedDay = useRef(dayBounds(date)[0]);
	const initialDatePending = useRef(true);
	useLayoutEffect(() => {
		initialDatePending.current = true;
		return () => {
			initialDatePending.current = false;
		};
	}, []);
	const manualSelection = useRef<string | null>(null);

	const message = useCallback((text: string) => {
		setToast(text);
		window.setTimeout(
			() => setToast((current) => (current === text ? null : current)),
			4500,
		);
	}, []);

	const acceptedSequence = useRef(-1);
	const observationFloor = useRef(-1);
	const previousLifecycle = useRef(lifecycle);
	useLayoutEffect(() => {
		const previous = previousLifecycle.current;
		previousLifecycle.current = lifecycle;
		// Older hosts may omit the floor. Never discard the first observation
		// just because the initial lifecycle read completed after it.
		const invalidating =
			previous.sequence >= 0 &&
			previous.phase === "running" &&
			lifecycle.phase !== "running";
		const floor =
			lifecycle.observation_floor ??
			(invalidating ? acceptedSequence.current : -1);
		if (floor <= observationFloor.current) return;
		observationFloor.current = floor;
		setSnapshot((old) => (old && old.sequence > floor ? old : null));
		setStatusError("");
		setTimeline(withoutLiveSources);
	}, [lifecycle]);
	const acceptSnapshot = useCallback((next: EntrySnapshot) => {
		if (
			!next ||
			next.sequence <= observationFloor.current ||
			next.sequence < acceptedSequence.current
		)
			return;
		acceptedSequence.current = next.sequence;
		// A recording observation can precede the first sealed block. Resolve
		// focus before the concurrent history read can navigate away from today.
		if (next.state?.capture_state === "recording")
			initialDatePending.current = false;
		setSnapshot(next);
		setStatusError("");
	}, []);
	const refreshStatus = useCallback(async () => {
		if (suspended) return;
		const observed = acceptedSequence.current;
		const floor = observationFloor.current;
		try {
			acceptSnapshot(await getEntrySnapshot(true));
		} catch {
			// A late bridge rejection must not supersede a newer host observation.
			if (
				observed === acceptedSequence.current &&
				floor === observationFloor.current
			)
				setStatusError("暂时无法核对记录状态");
		}
	}, [acceptSnapshot, suspended]);

	const selectDate = useCallback((next: Date) => {
		initialDatePending.current = false;
		const nextDay = dayBounds(next)[0];
		if (nextDay === selectedDay.current) return;
		const previous = new Date(selectedDay.current);
		selectedDay.current = nextDay;
		setReturnPoint(undefined);
		++timelineRequest.current;
		setAdjacentDays(null);
		// Month navigation survives a day change; it is not day-content state.
		if (
			previous.getFullYear() !== next.getFullYear() ||
			previous.getMonth() !== next.getMonth()
		) {
			setCalendar(null);
		}
		setTimeline(emptyDay);
		setDayMoments([]);
		setDayMomentsError("");
		setSelection(null);
		manualSelection.current = null;
		setLoading(true);
		setTimelineReady(false);
		setTimelineError("");
		setRetryRead(null);
		setDate(next);
	}, []);

	// Search and draft lookups can still reference a pending event. Its
	// underlying range remains readable, including when a lookup finishes late.
	const availableItem = (item: TimelineItem) =>
		item.id && removing.includes(item.id)
			? {
					...locationItem(item),
					id: null,
					title: null,
					revision: null,
					processing_state: "unorganized" as const,
				}
			: item;
	const openDraft = (draft: DetailDraft, item: TimelineItem) => {
		setDataAction(null);
		setReturnPoint(undefined);
		setForm(null);
		setTool(null);
		setCommentOpen(false);
		selectDate(new Date(draft.at));
		setPage("timeline");
		currentPosition.current = draft.at;
		setSelection({
			item: availableItem(item),
			initialAt: draft.at,
			draftKey: draft.key,
		});
	};
	const locateDraft = (draft: DetailDraft) => {
		const target = [...items, ...materials].find(
			(i) => contains(i, draft.at) && sameSource(i.sources, draft.item.sources),
		);
		if (target) openDraft(draft, target);
		else draftControl.setMode("list");
	};
	const restoreDetail = async (point: ReturnPoint) => {
		let removed = false;
		const unsubscribe = onCleanup((ranges) => {
			removed ||= intersectsCleanup(point.item, ranges);
		});
		const verified = await verifyDrafts(true);
		unsubscribe();
		if (!verified || removed) return;
		setDataAction(null);
		setReturnPoint(undefined);
		setPage("timeline");
		currentPosition.current = point.at;
		setSelection({ item: point.item, initialAt: point.at, restore: point });
	};
	const readTimeline = useCallback(
		async (showLoading = false, attempt = 0) => {
			// An old focus/poll callback must not claim a newer navigation request.
			if (dayBounds(date)[0] !== selectedDay.current) return;
			const request = ++timelineRequest.current;
			const floor = observationFloor.current;
			if (showLoading) {
				setTimelineError("");
				setLoading(true);
			}
			let timelineLoaded = false;
			try {
				const [from_ms, to_ms] = dayBounds(date);
				trace(attempt ? "timeline_retry" : "timeline_request");
				const response = await timelineDay(from_ms, to_ms, "with-materials");
				if (request !== timelineRequest.current) {
					trace("timeline_stale");
					return;
				}
				timelineLoaded = true;
				setRetryRead(null);
				setTimelineError("");
				const day =
					floor === observationFloor.current
						? response
						: withoutLiveSources(response);
				setTimeline(day);
				// Only Core records and the user's current work keep today's focus.
				// Map-only ranges must not mask a previous day of actual records.
				if (
					day.items.length ||
					day.materials.some((item) => item.recording_sources?.length) ||
					getDrafts().some(
						(d) => d.at >= from_ms && d.at < to_ms && !draftHidden(d),
					)
				)
					initialDatePending.current = false;
				setTimelineReady(!initialDatePending.current);
				setLoading(false);
				setSelection((currentSelection) => {
					const current = currentSelection?.item;
					const preserveEntry = (item: TimelineItem | null) =>
						item ? { ...currentSelection, item } : null;
					if (manualSelection.current) {
						const preferred = day.items.find(
							(next) => next.manual_range_id === manualSelection.current,
						);
						manualSelection.current = null;
						if (preferred) return { item: preferred };
					}
					if (!current) return null;
					// Keep an explicitly opened transcript or draft at its original
					// range. A poll must not switch it to a coincident event.
					if (
						!current.id &&
						!current.manual_range_id &&
						(currentSelection?.hit || currentSelection?.draftKey)
					)
						return currentSelection;
					// A precise hit may belong to a manual run hidden by an overlapping
					// named event. Keep its owner until a cleanup invalidates the hit.
					if (
						current.manual_range_id &&
						currentSelection?.hit?.kind === "precise"
					)
						return currentSelection;
					const note = getDrafts().find(
						(d) => !d.sentence && !draftHidden(d) && draftMatches(d, current),
					);
					const at =
						note?.at ??
						currentPosition.current ??
						currentSelection?.initialAt ??
						current.started_ms;
					const spans = [...day.items, ...day.materials];
					const original = spans.find((next) =>
						current.id
							? next.id === current.id
							: current.manual_range_id
								? next.manual_range_id === current.manual_range_id &&
									contains(next, at)
								: !next.id &&
									!next.manual_range_id &&
									next.sources === current.sources &&
									next.started_ms <= current.started_ms &&
									next.ended_ms >= current.ended_ms,
					);
					if (original) return preserveEntry(original);
					const near = spans.filter(
						(next) =>
							contains(next, at) && sameSource(next.sources, current.sources),
					);
					const target =
						near.find((next) => next.sources === current.sources) ?? near[0];
					return target
						? {
								item: target,
								initialAt: at,
								draftKey: note?.key ?? currentSelection?.draftKey,
							}
						: null;
				});
				// Empty today is only a candidate for fallback. Retry just the
				// failed prerequisite while this exact initial read still owns it.
				const firstDayRead = async <T,>(read: () => Promise<T>) => {
					for (let n = 0; ; n++) {
						try {
							return await read();
						} catch (cause) {
							if (
								!initialDatePending.current ||
								request !== timelineRequest.current ||
								n >= 2 ||
								!(cause instanceof Error && transientRead.test(cause.message))
							)
								throw cause;
							trace("timeline_error");
							await new Promise<void>((resolve) =>
								window.setTimeout(resolve, retryDelays[n]),
							);
							if (
								!initialDatePending.current ||
								request !== timelineRequest.current
							)
								throw cause;
							trace("timeline_retry");
						}
					}
				};
				const moments = (async () => {
					const all: Moment[] = [];
					while (true) {
						const page = await firstDayRead(() =>
							core<{
								type: "moments";
								id: string;
								moments: Moment[];
							}>({
								type: "moments",
								from_ms,
								to_ms,
								offset: all.length,
								limit: 200,
							}),
						);
						if (request !== timelineRequest.current) return null;
						if (page.moments.length) initialDatePending.current = false;
						all.push(...page.moments);
						if (page.moments.length < 200) break;
					}
					setDayMoments(all);
					setDayMomentsError("");
					if (all.length) setTimelineReady(true);
					return all;
				})().catch((cause) => {
					if (request === timelineRequest.current) {
						setTimelineReady(true);
						setDayMomentsError(errorText(cause));
					}
					return null;
				});
				const month = calendarDays(monthBoundaries(date))
					.catch(() => null)
					.then((available) => {
						if (available && request === timelineRequest.current)
							setCalendar(available);
						return available?.days;
					});
				const previousDay = firstDayRead(() =>
					core<{
						type: "calendar_adjacent";
						id: string;
						newer_ms: number | null;
						older_ms: number | null;
					}>({ type: "calendar_adjacent", from_ms, to_ms }),
				)
					.catch(() => null)
					.then((neighbors) => {
						if (request !== timelineRequest.current) return null;
						const today = dayBounds(new Date())[0];
						const newer = adjacentRecordedDay(
							neighbors?.newer_ms,
							from_ms,
							to_ms,
							"newer",
							today,
						);
						const older = adjacentRecordedDay(
							neighbors?.older_ms,
							from_ms,
							to_ms,
							"older",
							today,
						);
						setAdjacentDays(neighbors ? { newer, older } : null);
						return neighbors ? older : undefined;
					});
				const [older, all] = await Promise.all([previousDay, moments]);
				if (request !== timelineRequest.current) return;
				if (initialDatePending.current && all) {
					// The month grid is redundant when adjacency is authoritative.
					const available = older === undefined ? await month : undefined;
					if (request !== timelineRequest.current) return;
					const latest = older ?? available?.[available.length - 1];
					// A failed adjacency read cannot prove that no older month exists.
					// Focus or an explicit refresh may finish this still-unresolved lookup.
					const fallback = initialDatePending.current;
					if (older !== undefined || latest !== undefined)
						initialDatePending.current = false;
					if (
						fallback &&
						day.items.length === 0 &&
						all.length === 0 &&
						latest !== undefined &&
						latest !== from_ms
					) {
						selectDate(new Date(latest));
						return;
					}
				}
				setTimelineReady(true);
			} catch (cause) {
				if (request === timelineRequest.current) {
					if (timelineLoaded) {
						setTimelineReady(true);
						setDayMomentsError(errorText(cause));
					} else {
						trace("timeline_error");
						const transient =
							cause instanceof Error && transientRead.test(cause.message);
						const retry = transient && attempt < retryDelays.length;
						setRetryRead(retry ? { request, attempt } : null);
						// Keep the first transient transport interruption quiet. A
						// sustained failure, query error or manual retry stays actionable.
						if (
							!retry ||
							attempt > 0 ||
							!cause.message.startsWith("core_transport:")
						)
							setTimelineError(errorText(cause));
					}
					setAdjacentDays(null);
				} else trace("timeline_stale");
			} finally {
				if (request === timelineRequest.current) setLoading(false);
			}
		},
		[date, selectDate, trace],
	);

	const timelineInFlight = useRef<{
		day: number;
		dirty: boolean;
		promise: Promise<void>;
	} | null>(null);
	// Revoke the whole day before the next paint, including notes, previews
	// and click targets. A stalled old read must not block the new generation.
	// The open drawer checks its own time range and retains unrelated edits.
	const timelineGeneration = useRef(cleanupKey);
	useLayoutEffect(() => {
		if (timelineGeneration.current === cleanupKey) return;
		timelineGeneration.current = cleanupKey;
		++timelineRequest.current;
		timelineInFlight.current = null;
		setTimeline(emptyDay);
		setDayMoments([]);
		setDayMomentsError("");
		setTimelineReady(false);
		setTimelineError("");
		setRetryRead(null);
		setAdjacentDays(null);
		setCalendar(null);
		setLoading(true);
	}, [cleanupKey]);
	const refreshTimeline = useCallback(
		(showLoading = false, invalidate = false, attempt = 0): Promise<void> => {
			if (!onTimeline) return Promise.resolve();
			const day = dayBounds(date)[0];
			if (day !== selectedDay.current) return Promise.resolve();
			// Mutations invalidate the response immediately, then request one fresh
			// read after the in-flight snapshot. Focus/poll callers simply join it.
			if (invalidate) ++timelineRequest.current;
			const active = timelineInFlight.current;
			if (active?.day === day) {
				active.dirty ||= invalidate;
				return active.promise;
			}
			const flight = { day, dirty: false, promise: Promise.resolve() };
			timelineInFlight.current = flight;
			flight.promise = (async () => {
				try {
					do {
						flight.dirty = false;
						await readTimeline(showLoading, attempt);
						attempt = 0;
					} while (
						flight.dirty &&
						selectedDay.current === day &&
						timelineInFlight.current === flight
					);
				} finally {
					if (timelineInFlight.current === flight)
						timelineInFlight.current = null;
				}
			})();
			return flight.promise;
		},
		[date, readTimeline, onTimeline],
	);

	useLayoutEffect(
		() =>
			onCleanup((ranges) => {
				setReturnPoint((point) =>
					point && intersectsCleanup(point.item, ranges) ? undefined : point,
				);
				setSelection((current) =>
					current && intersectsCleanup(current.item, ranges)
						? {
								...current,
								restore: undefined,
								hit: undefined,
								item: { ...locationItem(current.item), title: null },
							}
						: current,
				);
				const [from, to] = dayBounds(date);
				if (!ranges.some((r) => r.from_ms < to && r.to_ms > from)) return;
				++timelineRequest.current;
				const keep = (item: TimelineItem) => !intersectsCleanup(item, ranges);
				setTimeline((day) => ({
					...day,
					items: day.items.filter(keep),
					materials: day.materials.filter(keep),
				}));
				setDayMoments((current) =>
					current.filter(
						(m) =>
							!ranges.some(
								(r) => m.anchor_ms >= r.from_ms && m.anchor_ms < r.to_ms,
							),
					),
				);
				setCalendar(null);
				setAdjacentDays(null);
				void refreshTimeline(false, true);
			}),
		[refreshTimeline, date],
	);

	// Join manual, focus and host recovery triggers through the same day flight.
	// A request number revokes a scheduled retry as soon as a newer read starts.
	useEffect(() => {
		if (
			!onTimeline ||
			!retryRead ||
			retryRead.request !== timelineRequest.current
		)
			return;
		const timer = window.setTimeout(() => {
			if (retryRead.request === timelineRequest.current && !document.hidden)
				void refreshTimeline(false, false, retryRead.attempt + 1);
		}, retryDelays[retryRead.attempt]);
		return () => window.clearTimeout(timer);
	}, [onTimeline, retryRead, refreshTimeline]);

	const contextInFlight = useRef<Promise<void> | null>(null);
	const refreshContext = useCallback(() => {
		if (suspended) return Promise.resolve();
		if (contextInFlight.current) return contextInFlight.current;
		const request = (async () => {
			// Keep the last result visible while refreshing. Only that resource's
			// successful response clears its error; polling must not flash it off.
			const succeeded = (key: keyof typeof contextErrors) =>
				setContextErrors((current) => ({ ...current, [key]: "" }));
			const failed = (key: keyof typeof contextErrors, cause: unknown) =>
				setContextErrors((current) => ({
					...current,
					[key]: errorText(cause),
				}));
			await Promise.all([
				queueIntents.current
					.read(core)
					.then((result) => {
						mergeQueues(result);
						succeeded("queues");
						setContextReady((current) => ({ ...current, queues: true }));
					})
					.catch((cause) => failed("queues", cause)),
				core<{
					type: "models";
					id: string;
					state: ModelState;
				}>({ type: "models" })
					.then((result) => {
						setModels(result.state);
						succeeded("models");
					})
					.catch((cause) => failed("models", cause)),
				invoke<PrivacyStatus>("privacy_status")
					.then((result) => {
						setPrivacy(result);
						succeeded("privacy");
					})
					.catch((cause) => failed("privacy", cause)),
				invoke<number>("login_item_status")
					.then((result) => {
						setLoginStatus(result);
						succeeded("login");
					})
					.catch((cause) => failed("login", cause)),
			]);
		})();
		contextInFlight.current = request;
		void request.finally(() => {
			if (contextInFlight.current === request) contextInFlight.current = null;
		});
		return request;
	}, [mergeQueues, suspended]);

	const refreshTasks = useCallback(async () => {
		const token = ++tasksRequest.current;
		setTasksError("");
		setReviewsError("");
		await Promise.all([
			Promise.all(
				["llm", "asr"].map((provider) =>
					core<{ type: "cloud_tasks"; id: string; tasks: CloudTask[] }>({
						type: "cloud_tasks",
						provider,
						limit: 50,
					}),
				),
			)
				.then((results) => {
					if (token !== tasksRequest.current) return;
					setTasks(
						results
							.flatMap((result) => result.tasks)
							.sort((a, b) => {
								const rank = (state: string) =>
									state === "failed"
										? 0
										: ["pending", "processing", "submitted"].includes(state)
											? 1
											: 2;
								return (
									rank(a.state) - rank(b.state) || b.started_ms - a.started_ms
								);
							}),
					);
					setTasksReady(true);
				})
				.catch((cause) => {
					if (token === tasksRequest.current) setTasksError(errorText(cause));
				}),
			core<{ type: "review_items"; id: string; items: ReviewItem[] }>({
				type: "review_items",
			})
				.then((result) => {
					if (token === tasksRequest.current) {
						setReviews(result.items);
						setReviewsReady(true);
					}
				})
				.catch((cause) => {
					if (token === tasksRequest.current) setReviewsError(errorText(cause));
				}),
		]);
	}, []);

	const { watchCleanup, notices: cleanupNotices } = useCleanupReceipts(
		date,
		message,
		() => {
			setLocalCleanup((current) => current + 1);
			setMomentVersion((value) => value + 1);
			void Promise.all([
				refreshStatus(),
				refreshTimeline(false, true),
				refreshContext(),
			]);
		},
	);

	const openCaptureSettings = useCallback(
		(row?: CaptureTarget) => {
			setCaptureTarget(row ? { row } : undefined);
			setSettingsProvider(null);
			setDataAction(null);
			setSelection(null);
			setPage(setupCompleted === false && !row ? "onboarding" : "settings");
		},
		[setupCompleted],
	);
	useEffect(() => {
		if (!isTauri()) return;
		const subscription = listen<CaptureTarget | null>(
			"loppi-open-settings",
			(event) => openCaptureSettings(event.payload ?? undefined),
		);
		return () => {
			void subscription.then((unlisten) => unlisten());
		};
	}, [openCaptureSettings]);
	useEffect(() => {
		if (!isTauri()) return;
		let disposed = false;
		const subscription = listen<EntrySnapshot>(
			"loppi-entry-snapshot",
			(event) => {
				if (!disposed) acceptSnapshot(event.payload);
			},
			{ target: "main" },
		);
		// Install the listener before reading the cache. One command covers both
		// the initial projection and a host refresh. Avoid overlapping cache reads.
		void subscription
			.catch(() => {})
			.then(() => {
				if (!disposed) void refreshStatus();
			});
		return () => {
			disposed = true;
			void subscription.then((unlisten) => unlisten()).catch(() => {});
		};
	}, [acceptSnapshot, refreshStatus]);
	useLayoutEffect(() => {
		if (onTimeline) return;
		++timelineRequest.current;
		if (timelineInFlight.current) timelineInFlight.current.dirty = false;
		setRetryRead(null);
	}, [onTimeline]);
	// A first idle status establishes a baseline, not a mutation. A change
	// after that or first proof of active capture revokes old live indicators.
	const recordingObservation =
		state &&
		JSON.stringify([
			state.revision,
			state.capture_state,
			state.microphone_phase,
			state.system_phase,
			state.microphone_recording,
			state.system_recording,
			// The first new recording may precede its lifecycle event and
			// have the exact same revision and source flags as its predecessor.
			state.capture_state === "recording" ? lifecycle.observation_floor : null,
		]);
	const previousRead = useRef<{
		day: number;
		cleanup: string;
		observation: string | null;
	} | null>(null);
	useEffect(() => {
		const prior = previousRead.current;
		const day = dayBounds(date)[0];
		previousRead.current = onTimeline
			? { day, cleanup: cleanupKey, observation: recordingObservation }
			: null;
		if (!onTimeline) return;
		// A restored drawer is already reading the canonical event and resolving
		// moved bounds. Do not replace its owner with the day's clipped projection.
		if (!prior && selection?.restore && timelineReady && !timelineError) return;
		const changed =
			prior &&
			prior.observation !== recordingObservation &&
			(prior.observation !== null || state?.capture_state === "recording");
		if (changed) setTimeline(withoutLiveSources);
		if (
			!prior ||
			prior.day !== day ||
			prior.cleanup !== cleanupKey ||
			(changed && recordingObservation)
		)
			void refreshTimeline(false, true);
	}, [
		date,
		onTimeline,
		cleanupKey,
		refreshTimeline,
		recordingObservation,
		state?.capture_state,
		selection?.restore,
		timelineReady,
		timelineError,
	]);
	const lastLifecycle = useRef(lifecycle);
	useEffect(() => {
		const previous = lastLifecycle.current;
		lastLifecycle.current = lifecycle;
		if (
			previous.phase !== "running" &&
			lifecycle.phase === "running" &&
			(retryRead || timelineError)
		)
			void refreshTimeline();
	}, [lifecycle, retryRead, timelineError, refreshTimeline]);

	// Send the selected day's read first. Auxiliary resources have independent
	// readiness and never gate the primary request or initial shell.
	useEffect(() => {
		if (suspended) return;
		void refreshContext();
		const timer = window.setInterval(() => {
			if (document.visibilityState !== "visible" || !document.hasFocus())
				return;
			void refreshContext();
		}, 5000);
		return () => window.clearInterval(timer);
	}, [suspended, refreshContext]);
	useEffect(() => {
		if (suspended || page !== "queue") return;
		void refreshTasks();
		void refreshContext();
	}, [page, suspended, refreshTasks, refreshContext]);
	useEffect(() => {
		if (suspended || (page !== "timeline" && page !== "queue")) return;
		const timer = window.setInterval(() => {
			if (document.visibilityState !== "visible" || !document.hasFocus())
				return;
			if (page === "timeline") {
				void refreshTimeline();
				setMomentVersion((value) => value + 1);
			} else void refreshTasks();
		}, 15_000);
		return () => window.clearInterval(timer);
	}, [page, suspended, refreshTimeline, refreshTasks]);
	useEffect(() => {
		if (suspended) return;
		let lastRefresh = 0;
		const refreshForeground = () => {
			if (Date.now() - lastRefresh < 250) return;
			lastRefresh = Date.now();
			void refreshStatus();
			void refreshContext();
			if (page === "timeline") void refreshTimeline();
			if (page === "queue") void refreshTasks();
			setMomentVersion((value) => value + 1);
		};
		const onVisibility = () => {
			if (document.visibilityState === "visible") refreshForeground();
		};
		window.addEventListener("focus", refreshForeground);
		document.addEventListener("visibilitychange", onVisibility);
		return () => {
			window.removeEventListener("focus", refreshForeground);
			document.removeEventListener("visibilitychange", onVisibility);
		};
	}, [
		page,
		suspended,
		refreshStatus,
		refreshContext,
		refreshTimeline,
		refreshTasks,
	]);
	useEffect(() => {
		if (!isTauri()) return;
		let disposed = false;
		const unsubscribers: Array<() => void> = [];
		void Promise.all([
			listen("loppi-moment-changed", () => {
				setMomentVersion((value) => value + 1);
				void refreshTimeline(false, true);
			}),
			listen<{ anchor_ms: number }>("loppi-open-comment", (event) => {
				setCommentAnchor(event.payload.anchor_ms);
				setCommentDraft("");
				setDialogError("");
				setCommentOpen(true);
			}),
		]).then((callbacks) => {
			if (disposed)
				callbacks.forEach((callback) => {
					callback();
				});
			else unsubscribers.push(...callbacks);
		});
		return () => {
			disposed = true;
			unsubscribers.forEach((callback) => {
				callback();
			});
		};
	}, [refreshTimeline]);

	const openAttention = useCallback((kind: AttentionKind) => {
		setCaptureTarget(
			kind === "system_audio"
				? { row: "system" }
				: kind === "microphone"
					? { row: "microphone" }
					: undefined,
		);
		setSettingsProvider(
			kind === "cloud_llm" ? "llm" : kind === "cloud_asr" ? "asr" : null,
		);
		setSelection(null);
		setDataAction(null);
		setPage("settings");
	}, []);
	const attentionNavigation = snapshot?.state?.attention_navigation;
	const handledAttention = useRef(0);
	useEffect(() => {
		if (
			!attentionNavigation ||
			attentionNavigation.clicked_ms <= handledAttention.current
		)
			return;
		handledAttention.current = attentionNavigation.clicked_ms;
		openAttention(attentionNavigation.kind);
	}, [attentionNavigation, openAttention]);
	useEffect(() => {
		const remove = listen<AttentionKind>("loppi-attention-open", (event) =>
			openAttention(event.payload),
		);
		return () => {
			void remove.then((unlisten) => unlisten());
		};
	}, [openAttention]);

	const mutate = async (
		request: { type: string; [key: string]: unknown },
		success: string,
		requestId?: string,
	) => {
		setDialogError("");
		setBusy(true);
		try {
			if (request.type === "set_cloud_paused") {
				const result = await queueIntents.current.set(core, request);
				const merged = mergeQueues(result);
				if (!result) {
					message("正在核对暂停状态");
					return false;
				}
				const actual = merged.find((q) => q.provider === request.provider);
				if (!actual || actual.paused !== request.paused) {
					message("队列状态已更新，请查看当前状态");
					return false;
				}
				if (!actual.configured) {
					message("服务尚未配置，请检查服务设置");
					return false;
				}
				// A revision conflict can return the latest unpaused intent
				// while the provider is still blocking new work.
				if (!actual.paused && actual.blocked_reason) {
					message("队列仍受阻，请查看服务提示");
					return false;
				}
			} else {
				await core(request, requestId);
				await directory.refresh(true);
			}
			message(success);
			await Promise.all([
				refreshStatus(),
				refreshTimeline(false, true),
				refreshContext(),
			]);
			return true;
		} catch (cause) {
			if (isEventStale(cause)) {
				setForm(null);
				setTool(null);
				setSelection(null);
				await refreshTimeline(false, true);
			}
			if (
				request.type === "reorganize_events" &&
				!(cause instanceof Error && cause.message.startsWith("core_transport:"))
			)
				eventSubmission.current = null;
			setDialogError(errorText(cause));
			message(errorText(cause));
			return false;
		} finally {
			setBusy(false);
		}
	};

	const openForm = (next: EventForm) => {
		eventSubmission.current = null;
		const [day] = dayBounds(date);
		setDialogError("");
		setForm(next);
		setTitle(next.item?.title ?? "");
		setFrom(localInput(next.item?.started_ms ?? day + 9 * 3_600_000));
		setTo(localInput(next.item?.ended_ms ?? day + 10 * 3_600_000));
		setSources(next.item?.sources ?? "both");
	};

	const saveEvent = async () => {
		const started_ms =
			form?.item && from === localInput(form.item.started_ms)
				? form.item.started_ms
				: new Date(from).getTime();
		const ended_ms =
			form?.item && to === localInput(form.item.ended_ms)
				? form.item.ended_ms
				: new Date(to).getTime();
		if (
			!title.trim() ||
			!Number.isFinite(started_ms) ||
			ended_ms <= started_ms
		) {
			setDialogError("请填写标题和有效的时间范围");
			return;
		}
		const request =
			form?.mode === "edit" && form.item?.id
				? {
						type: "edit_event",
						event_id: form.item.id,
						expected_revision: form.item.revision,
						started_ms,
						ended_ms,
						title: title.trim(),
						sources,
					}
				: {
						type: "reorganize_events",
						started_ms,
						ended_ms,
						title: title.trim(),
						sources,
					};
		const reorganize = request.type === "reorganize_events";
		const key = JSON.stringify(request);
		if (reorganize && !eventSubmission.current)
			eventSubmission.current = { id: crypto.randomUUID(), key };
		if (reorganize && eventSubmission.current?.key !== key) {
			setDialogError("上次提交结果待确认，请先确认原提交或在智能分析查看");
			return;
		}
		if (
			await mutate(
				request,
				reorganize
					? "已提交，正在重新整理事件，可在智能分析查看"
					: "事件已保存",
				reorganize ? eventSubmission.current?.id : undefined,
			)
		) {
			eventSubmission.current = null;
			setSelection(null);
			setForm(null);
		}
	};

	// A deletion may finish after the user navigates away or opens another
	// record. Only refresh the currently visible day and never close that record.
	const latestTimeline = useRef(refreshTimeline);
	useLayoutEffect(() => {
		latestTimeline.current = refreshTimeline;
	}, [refreshTimeline]);
	const removeEvent = async (id: string, revision: number) => {
		if (removing.includes(id)) return;
		setRemoving((ids) => [...ids, id]);
		setSelection((current) => (current?.item.id === id ? null : current));
		setReturnPoint((point) => (point?.item.id === id ? undefined : point));
		try {
			const result = await deleteEvent(id, revision);
			if (result === "removed") {
				setTimeline((day) => ({
					...day,
					items: day.items.filter((item) => item.id !== id),
				}));
			} else {
				message(
					result === "stale"
						? "事件已更新，请查看最新内容后再试"
						: "未能确认删除结果，请稍后查看时间线",
				);
			}
		} catch (error) {
			message(`未能删除事件。${errorText(error)}`);
		} finally {
			setRemoving((ids) => ids.filter((key) => key !== id));
			void latestTimeline.current(false, true);
		}
	};

	const openTools = (item: TimelineItem, mode: EventTool["mode"] = "split") => {
		setDialogError("");
		setTool({ item, mode });
		setSplitAt(localInput((item.started_ms + item.ended_ms) / 2));
		setLeftTitle(item.title || "前半段");
		setRightTitle(item.title || "后半段");
		setMergeTarget("");
		setMergeTitle(item.title || "合并事件");
	};

	const saveTool = async () => {
		if (!tool?.item.id || tool.item.revision == null) return;
		let request: { type: string; [key: string]: unknown };
		if (tool.mode === "split") {
			const at_ms = new Date(splitAt).getTime();
			if (
				!(at_ms > tool.item.started_ms && at_ms < tool.item.ended_ms) ||
				!leftTitle.trim() ||
				!rightTitle.trim()
			) {
				message("请选择事件内部的分割时刻并填写标题");
				return;
			}
			request = {
				type: "split_event",
				event_id: tool.item.id,
				expected_revision: tool.item.revision,
				at_ms,
				left_title: leftTitle.trim(),
				right_title: rightTitle.trim(),
			};
		} else {
			const target = items.find((item) => item.id === mergeTarget);
			if (!target?.id || target.revision == null || !mergeTitle.trim()) {
				message("请选择要合并的事件");
				return;
			}
			request = {
				type: "merge_events",
				left_id: tool.item.id,
				left_revision: tool.item.revision,
				right_id: target.id,
				right_revision: target.revision,
				title: mergeTitle.trim(),
			};
		}
		if (await mutate(request, "事件已更新")) {
			setTool(null);
			setSelection(null);
		}
	};

	const addMoment = async (
		kind: "mark" | "comment",
		anchor: number,
		text?: string,
	) => {
		setDialogError("");
		setBusy(true);
		try {
			await core({
				type: "add_moment",
				kind,
				anchor_ms: anchor,
				text: text ?? null,
			});
			setMomentVersion((value) => value + 1);
			await refreshTimeline(false, true);
			message(kind === "mark" ? "已标记重点" : "评论已保存");
			setCommentOpen(false);
			setCommentDraft("");
		} catch (cause) {
			setDialogError(errorText(cause));
			message(errorText(cause));
		} finally {
			setBusy(false);
		}
	};

	const captureControl = useCaptureControl({
		snapshot: captureSnapshot,
		onRefresh: refreshStatus,
		onSettings: openCaptureSettings,
	});
	const refreshSetup = async () => {
		// Finish any older poll, then fetch observations begun after mutations.
		await refreshContext();
		await Promise.all([refreshStatus(), refreshContext()]);
	};
	const draftDialogs = (
		<DraftDialogs
			control={draftControl}
			open={openDraft}
			install={update.install}
		/>
	);
	if (setupCompleted === null)
		return (
			<main className="onboarding-loading">
				{draftDialogs}
				<h1>准备 loppi</h1>
				<p role="status">{setupError || "正在读取设置…"}</p>
				{setupError && (
					<>
						<Button tone="primary" onClick={() => void loadSetup()}>
							重试
						</Button>
						{setupError.includes("首次设置记录损坏") && (
							<>
								<Button onClick={() => void loadSetup(true)}>
									恢复设置记录
								</Button>
								<p>恢复只重建首次页面记录，不会重置录音、来源或云配置。</p>
							</>
						)}
					</>
				)}
			</main>
		);
	if (page === "onboarding")
		return (
			<>
				<OnboardingView
					state={state}
					privacy={privacy}
					models={models}
					queues={queues}
					queuesReady={contextReady.queues}
					errors={{
						models: contextErrors.models,
						privacy: contextErrors.privacy,
						queues: contextErrors.queues,
						state: statusError || snapshot?.error || "",
					}}
					onRefresh={refreshSetup}
					onComplete={() => {
						setSetupCompleted(true);
						setPage("timeline");
					}}
					onLater={() => setPage("timeline")}
				/>
				{draftDialogs}
			</>
		);
	return (
		<div className="app-shell" data-platform={desktopPlatform()}>
			<aside className="sidebar" data-tauri-drag-region>
				<div className="brand" data-tauri-drag-region>
					<img
						className="brand-symbol"
						src={appIcon}
						alt=""
						draggable={false}
						data-tauri-drag-region
					/>
					<img
						className="brand-wordmark"
						src={wordmark}
						alt="loppi"
						draggable={false}
						data-tauri-drag-region
					/>
				</div>
				<nav aria-label="主导航" data-tauri-drag-region>
					{(
						[
							[
								"timeline",
								"时间线",
								"M8 4v16M12 6h8M12 12h6M12 18h8M4 6h.01M4 12h.01M4 18h.01",
							],
							["queue", "智能分析", "M20 12a8 8 0 1 1-8-8M12 7v5l3 2M17 3v6h6"],
							[
								"people",
								"人物库",
								"M16 7a4 4 0 1 1-8 0 4 4 0 0 1 8 0ZM4 21v-2a8 8 0 0 1 16 0v2",
							],
							["agents", "Agent 接入", "M8 8 4 12l4 4M16 8l4 4-4 4M14 4l-4 16"],
							[
								"settings",
								"设置",
								"M4 7h3m6 0h7M4 17h7m6 0h3M13 7a3 3 0 1 1-6 0 3 3 0 0 1 6 0ZM17 17a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z",
							],
						] as const
					).map(([id, label, icon]) => (
						<SurfaceButton
							key={id}
							className={`nav-button ${page === id ? "active" : ""}`}
							aria-label={label}
							aria-current={page === id ? "page" : undefined}
							title={label}
							onClick={() => {
								if (id === "queue") setAnalysisEntrySection(undefined);
								setPage(id);
								setSettingsProvider(null);
								setDataAction(null);
								setSelection(null);
							}}
						>
							<span className="nav-icon" aria-hidden="true">
								<svg
									aria-hidden="true"
									viewBox="0 0 24 24"
									fill="none"
									stroke="currentColor"
									strokeWidth="var(--stroke-icon)"
									strokeLinecap="round"
									strokeLinejoin="round"
								>
									<path d={icon} />
								</svg>
							</span>
							<span>{label}</span>
							{id === "queue" && queues.some((queue) => queue.failed > 0) && (
								<i />
							)}
						</SurfaceButton>
					))}
				</nav>
				<RestartUpdate
					update={{
						...update,
						install: async () => {
							if (getDrafts().length) draftControl.setMode("restart");
							else await update.install();
						},
					}}
				/>
			</aside>
			<main key={page} className="main-area" tabIndex={-1} data-focus-fallback>
				{returnPoint && (
					<Button
						className="draft-return"
						tone="quiet"
						onClick={() => void restoreDetail(returnPoint)}
					>
						‹ 返回〈{returnPoint.item.title || "未整理素材"}〉
					</Button>
				)}
				{setupCompleted === false && (
					<div className="connection-banner">
						首次准备尚未完成
						<SurfaceButton variant="text" onClick={() => setPage("onboarding")}>
							继续设置
						</SurfaceButton>
					</div>
				)}
				{state?.storage_warning && !state.storage_paused && (
					<div className="connection-banner storage-banner">
						存储空间即将不足 · 音频已用{" "}
						{(state.audio_used_bytes / 1_073_741_824).toFixed(2)} GB
						<SurfaceButton variant="text" onClick={() => setPage("settings")}>
							查看
						</SurfaceButton>
					</div>
				)}
				{queues
					.filter((queue) => queue.blocked_reason)
					.map((queue) => (
						<div
							className="connection-banner"
							role="status"
							key={queue.provider}
						>
							{queue.provider === "llm" ? "云端整理暂停" : "云端精转暂停"} ·{" "}
							{queue.blocked_reason === "provider_http_402"
								? "余额不足"
								: "请检查账户和凭据"}
							。 已保存的本地转写仍可查看。
							<Button
								type="button"
								tone="quiet"
								onClick={() => {
									setSettingsProvider(queue.provider);
									setDataAction(null);
									setSelection(null);
									setPage("settings");
								}}
							>
								处理
							</Button>
						</div>
					))}
				{page !== "timeline" && (
					<CaptureStatus
						banner
						snapshot={captureSnapshot}
						control={captureControl}
					/>
				)}
				{page === "timeline" &&
					!connecting &&
					!suspended &&
					dayMomentsError && (
						<div className="detail-load-error" role="alert">
							<span>现场记录读取失败：{dayMomentsError}</span>
							<Button
								type="button"
								tone="quiet"
								onClick={() => void refreshTimeline()}
							>
								重试
							</Button>
						</div>
					)}
				{page === "timeline" && (
					<TimelineView
						cleanupKey={
							removing.length
								? `${cleanupKey}:${removing.join(",")}`
								: cleanupKey
						}
						captureStatus={
							<CaptureStatus
								snapshot={captureSnapshot}
								control={captureControl}
								loadError={connecting || suspended ? "" : statusError}
								onRetry={() => void refreshStatus()}
							/>
						}
						date={date}
						recordedDays={calendar?.days ?? null}
						materialDays={calendar?.material_days}
						adjacentDays={adjacentDays}
						recordingState={captureSnapshot?.state ?? null}
						items={items}
						materials={materials}
						gaps={gaps}
						moments={dayMoments}
						momentsError={dayMomentsError}
						loading={loading && !timelineReady}
						ready={timelineReady}
						loadError={connecting || suspended ? "" : timelineError}
						onRetry={() => void refreshTimeline(true)}
						onDate={selectDate}
						onDrafts={() => draftControl.setMode("list")}
						onSelect={(item, initialAt, hit) => {
							if (timelineGeneration.current !== cleanupKey) return;
							currentPosition.current = initialAt ?? item.started_ms;
							setReturnPoint(undefined);
							setSelection({ item: availableItem(item), initialAt, hit });
						}}
						onCreate={() => openForm({ mode: "create" })}
					/>
				)}
				{page === "queue" && (
					<QueueView
						initialSection={analysisEntrySection}
						queuesReady={contextReady.queues}
						queuesError={contextErrors.queues}
						tasksReady={tasksReady}
						tasksError={tasksError}
						reviewsReady={reviewsReady}
						reviewsError={reviewsError}
						queues={queues}
						tasks={tasks}
						reviews={reviews}
						busy={busy}
						onRefresh={async () => {
							await Promise.all([refreshTasks(), refreshContext()]);
						}}
						onMutate={mutate}
						onSettings={(provider) => {
							setSettingsProvider(provider);
							setDataAction(null);
							setSelection(null);
							setPage("settings");
						}}
					/>
				)}
				{page === "people" && (
					<PeopleView
						onPeopleActive={setLibraryActive}
						people={directory.people}
						ready={directory.ready}
						loadError={directory.error}
						onRetry={() => void directory.refresh()}
						busy={busy}
						onMutate={mutate}
					/>
				)}
				{page === "agents" && <AgentAccess />}
				{page === "settings" && (
					<SettingsView
						update={update}
						cloudProvider={settingsProvider}
						captureTarget={captureTarget}
						queuesReady={contextReady.queues}
						loadErrors={{
							...contextErrors,
							state: snapshot?.error || statusError,
						}}
						date={date}
						state={state}
						queues={queues}
						privacy={privacy}
						loginStatus={loginStatus}
						models={models}
						busy={busy}
						onStatus={refreshStatus}
						onContext={refreshContext}
						onCleanupWatch={watchCleanup}
						onMutate={mutate}
						onMessage={message}
					/>
				)}
			</main>

			{dataAction && (
				<DataDialog
					date={date}
					entry={dataAction}
					onClose={() => setDataAction(null)}
					onMessage={message}
					onCleanupWatch={watchCleanup}
				/>
			)}
			{selected && (
				<DetailDrawer
					key={`${selected.id ?? selected.manual_range_id ?? "range"}-${selected.started_ms}-${selected.sources}-${selection?.initialAt}-${selection?.hit?.item_id}-${selection?.draftKey ?? ""}`}
					cleanupGeneration={cleanupGeneration}
					cleanupKey={cleanupKey}
					item={selected}
					initialAt={selection?.initialAt}
					hit={selection?.hit}
					onPeopleActive={setPickerActive}
					people={directory.people}
					peopleReady={directory.ready}
					peopleError={directory.error}
					onPeopleRetry={() => void directory.refresh()}
					restore={selection?.restore}
					draftKey={selection?.draftKey}
					onLocation={rememberPosition}
					onLocate={locateDraft}
					onLeave={setReturnPoint}
					onClose={() => setSelection(null)}
					onEdit={(item) => openForm({ mode: "edit", item })}
					onTools={openTools}
					onQueue={(section) => {
						setAnalysisEntrySection(section);
						setSelection(null);
						setPage("queue");
					}}
					onDelete={removeEvent}
					onDataAction={(kind, item) => {
						setDataAction({ kind, item });
						setSelection(null);
					}}
					onConfirmedEvent={async (eventId) => {
						const response = await core<{
							type: string;
							id: string;
							event: TimelineItem;
						}>({
							type: "event_detail",
							event_id: eventId,
							offset: 0,
							limit: 30,
						});
						setSelection({ item: response.event });
					}}
					onChanged={(rangeId) => {
						void directory.refresh(true);
						if (rangeId) manualSelection.current = rangeId;
						void refreshTimeline(false, true);
						void refreshContext();
					}}
					onMessage={message}
					refreshToken={momentVersion}
				/>
			)}
			{commentOpen && (
				<Modal
					title="评论"
					busy={busy}
					feedback={dialogError}
					onClose={() => setCommentOpen(false)}
				>
					<p className="comment-context">
						{new Date(commentAnchor).toLocaleString("zh-CN")}
					</p>
					<TextArea
						aria-label="评论内容"
						className="comment-input"
						value={commentDraft}
						onChange={(event) => setCommentDraft(event.target.value)}
						placeholder="写下这一刻的想法…"
					/>
					<div className="modal-actions">
						<Button
							type="button"
							tone="quiet"
							disabled={busy}
							onClick={() => setCommentOpen(false)}
						>
							取消
						</Button>
						<Button
							type="button"
							tone="primary"
							disabled={busy || !commentDraft.trim()}
							onClick={() =>
								void addMoment("comment", commentAnchor, commentDraft.trim())
							}
						>
							保存评论
						</Button>
					</div>
				</Modal>
			)}
			{form && (
				<Modal
					title={form.mode === "create" ? "新建事件" : "编辑事件"}
					busy={busy}
					feedback={dialogError}
					onClose={() => setForm(null)}
				>
					<Field label="名称">
						{(attributes) => (
							<TextInput
								{...attributes}
								disabled={busy}
								value={title}
								onChange={(event) => setTitle(event.target.value)}
								placeholder="例如，产品周会"
							/>
						)}
					</Field>
					<div className="field-grid">
						<label>
							开始
							<TextInput
								type="datetime-local"
								value={from}
								onChange={(event) => setFrom(event.target.value)}
							/>
						</label>
						<label>
							结束
							<TextInput
								type="datetime-local"
								value={to}
								onChange={(event) => setTo(event.target.value)}
							/>
						</label>
					</div>
					<label>
						声音来源
						<Select
							value={sources}
							onChange={(event) => setSources(event.target.value as Sources)}
						>
							<option value="both">双路声音</option>
							<option value="microphone">麦克风</option>
							<option value="system">电脑声音</option>
						</Select>
					</label>
					<div className="modal-actions">
						<Button
							type="button"
							tone="quiet"
							disabled={busy}
							onClick={() => setForm(null)}
						>
							取消
						</Button>
						<Button
							type="button"
							tone="primary"
							disabled={busy}
							onClick={() => void saveEvent()}
						>
							保存
						</Button>
					</div>
				</Modal>
			)}
			{tool && (
				<Modal
					title="调整分段"
					busy={busy}
					feedback={dialogError}
					onClose={() => setTool(null)}
				>
					<div className="tool-tabs">
						{(["split", "merge"] as const).map((mode) => (
							<SurfaceButton
								variant="segment"
								key={mode}
								aria-pressed={tool.mode === mode}
								disabled={busy}
								onClick={() => setTool({ ...tool, mode })}
							>
								{mode === "split" ? "拆分" : "合并"}
							</SurfaceButton>
						))}
					</div>
					{tool.mode === "split" && (
						<>
							<label>
								分割时刻
								<TextInput
									type="datetime-local"
									value={splitAt}
									onChange={(event) => setSplitAt(event.target.value)}
								/>
							</label>
							<div className="field-grid">
								<label>
									前半段名称
									<TextInput
										value={leftTitle}
										onChange={(event) => setLeftTitle(event.target.value)}
									/>
								</label>
								<label>
									后半段名称
									<TextInput
										value={rightTitle}
										onChange={(event) => setRightTitle(event.target.value)}
									/>
								</label>
							</div>
						</>
					)}
					{tool.mode === "merge" && (
						<>
							<label>
								合并到
								<Select
									value={mergeTarget}
									onChange={(event) => setMergeTarget(event.target.value)}
								>
									<option value="">选择事件</option>
									{items
										.filter((item) => item.id && item.id !== tool.item.id)
										.map((item) => (
											<option key={item.id} value={item.id || ""}>
												{time(item.started_ms)} · {item.title}
											</option>
										))}
								</Select>
							</label>
							<label>
								合并后名称
								<TextInput
									value={mergeTitle}
									onChange={(event) => setMergeTitle(event.target.value)}
								/>
							</label>
						</>
					)}
					<div className="modal-actions">
						<Button
							type="button"
							tone="quiet"
							disabled={busy}
							onClick={() => setTool(null)}
						>
							返回
						</Button>
						<Button
							tone="primary"
							disabled={busy}
							onClick={() => void saveTool()}
						>
							保存
						</Button>
					</div>
				</Modal>
			)}
			{draftDialogs}
			{cleanupNotices}
			{toast && (
				<div className="toast" role="status">
					{toast}
				</div>
			)}
		</div>
	);
}

export default App;
