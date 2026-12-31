import {
	useCallback,
	useEffect,
	useId,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import {
	audioCoverageLabel,
	type CoarseSegment,
	type CoreResponse,
	core,
	isEventStale,
	type LocalSpeaker,
	type Moment,
	manualAsrSummary,
	type Person,
	type PreciseSegment,
	processingLabel,
	type Sources,
	SpeakerMutation,
	type TimelineItem,
	time,
	userError,
} from "./api";
import {
	Button,
	Dialog,
	DisclosureSummary,
	EmbeddedInput,
	Icon,
	IconButton,
	Modal,
	Select,
	Slider,
	SurfaceButton,
	TabPanel,
	Tabs,
	TextArea,
	TextInput,
} from "./Controls";
import { usePlaybackEpoch, useReadsSuspended } from "./DesktopLifecycle";
import { CorrectionEditor, NoteComposer } from "./DraftEditors";
import {
	type DetailDraft,
	draftHidden,
	forgetDraft,
	intersectsCleanup,
	locationItem,
	observeGeneration,
	onCleanup,
	type ReturnPoint,
	saveDraft,
	useDraftIndex,
	verifyDrafts,
} from "./detail-drafts";
import { entryTime, nearestSegmentIndex } from "./detail-entry";
import {
	bestSegments,
	type TranscriptMore,
	transcriptPageEnd,
} from "./detail-transcript";
import {
	type Direction,
	ordered,
	type Reading,
	readWindow,
	rowTarget,
	visibleRow,
} from "./detail-window";
import { MomentList } from "./MomentList";
import { type Chunk, ContinuousPlayback } from "./playback";
import { type SpeakerAction, SpeakerPicker } from "./SpeakerPicker";
import type { DetailHit } from "./TimelineSearch";
import { clearedAudio } from "./timeline-view";

import {
	useWorkflowTabs,
	WorkflowPicker,
	WorkflowResultPanel,
	WorkflowTagEditor,
	workflowRunStatus,
} from "./WorkflowEvent";
import type { WorkflowSection } from "./WorkflowSettings";
import { useWorkflowRequestId, workflow } from "./workflow-api";

const PAGE_SIZE = 30;

function correctionHit(
	sentence: NonNullable<DetailDraft["sentence"]>,
): DetailHit {
	return {
		kind: "precise",
		item_id: sentence.id,
		source: sentence.source === "both" ? null : sentence.source,
		started_ms: sentence.start,
		ended_ms: sentence.end,
	};
}

type Props = {
	cleanupGeneration?: number;
	cleanupKey?: string;
	item: TimelineItem;
	initialAt?: number;
	hit?: DetailHit;
	onPeopleActive?: (active: boolean) => void;
	restore?: ReturnPoint;
	draftKey?: string;
	onLocate?: (draft: DetailDraft) => void;
	onLeave?: (point: ReturnPoint) => void;
	onLocation?: (at: number) => void;
	people: Person[];
	peopleReady?: boolean;
	peopleError?: string;
	onPeopleRetry?: () => void;
	onClose: () => void;
	onEdit: (item: TimelineItem) => void;
	onTools: (item: TimelineItem, mode?: "split" | "merge") => void;
	onQueue: (section?: WorkflowSection) => void;
	onDelete: (id: string, revision: number) => void;
	onDataAction: (kind: "export" | "cleanup", item: TimelineItem) => void;
	onChanged: (manualRangeId?: string) => void;
	onConfirmedEvent: (eventId: string) => Promise<void>;
	onMessage: (message: string) => void;
	refreshToken: number;
};

function sameLocalDay(first: number, second: number): boolean {
	const a = new Date(first);
	const b = new Date(second);
	return (
		a.getFullYear() === b.getFullYear() &&
		a.getMonth() === b.getMonth() &&
		a.getDate() === b.getDate()
	);
}

function wallClock(
	timestamp: number,
	seconds: boolean,
	showDate: boolean,
): string {
	const value = new Date(timestamp);
	const clock = seconds
		? `${time(timestamp)}:${String(value.getSeconds()).padStart(2, "0")}`
		: time(timestamp);
	return showDate
		? `${value.getMonth() + 1}/${value.getDate()} ${clock}`
		: clock;
}

function uniqueSegments<T extends { id: string }>(segments: T[]): T[] {
	return [
		...new Map(segments.map((segment) => [segment.id, segment])).values(),
	];
}

function localDateTime(timestamp: number): string {
	const value = new Date(timestamp);
	return `${value.getFullYear()}-${String(value.getMonth() + 1).padStart(2, "0")}-${String(value.getDate()).padStart(2, "0")}T${String(value.getHours()).padStart(2, "0")}:${String(value.getMinutes()).padStart(2, "0")}:${String(value.getSeconds()).padStart(2, "0")}`;
}

function speakerName(
	segment: PreciseSegment,
	labels: Map<string, string>,
): string {
	return segment.person_name || labels.get(segment.speaker ?? "") || "未确定";
}

function DetailSkeleton({ notes = false }: { notes?: boolean }) {
	return (
		<div
			className={`detail-skeleton${notes ? " notes-stream" : ""}`}
			role="status"
			aria-label={notes ? "正在加载现场记录" : "正在加载转录文字"}
			aria-busy="true"
		>
			{[0, 1, 2, 3].map((row) => (
				<div
					className={notes ? "skeleton-note" : "skeleton-transcript"}
					key={row}
					aria-hidden="true"
				>
					<span className="skeleton-bar skeleton-time" />
					<div className="skeleton-copy">
						<span className="skeleton-bar skeleton-meta" />
						<span className="skeleton-bar" />
						<span className="skeleton-bar skeleton-short" />
					</div>
				</div>
			))}
		</div>
	);
}

function LoadError({ message, retry }: { message: string; retry: () => void }) {
	return (
		<div className="detail-load-error" role="alert">
			<span>{message}</span>
			<Button type="button" tone="quiet" onClick={retry}>
				重新加载
			</Button>
		</div>
	);
}

// Keep the actual drawer mounted while validating a cleanup. Rebuilding on
// every raw-audio recycle loses edits and playback. The guard hides the entire
// scope, including notes and late replies, until its validity is established.
export function DetailDrawer(props: Props) {
	const { item, cleanupGeneration = 0, cleanupKey = "" } = props;
	const { started_ms, ended_ms } = item;
	const callbacks = useRef(props);
	callbacks.current = props;
	const [verified, setVerified] = useState({
		key: cleanupKey,
		generation: cleanupGeneration,
	});
	const [failure, setFailure] = useState("");
	const [retry, setRetry] = useState(0);
	const checking = verified.key !== cleanupKey;
	useLayoutEffect(() => {
		if (!checking) return;
		void retry;
		let active = true;
		setFailure("");
		void core<CoreResponse & { valid: boolean }>({
			type: "detail_valid",
			from_ms: started_ms,
			to_ms: ended_ms,
			generation: verified.generation,
		}).then(
			(result) => {
				if (!active) return;
				if (result.valid)
					setVerified({ key: cleanupKey, generation: cleanupGeneration });
				else {
					callbacks.current.onClose();
					callbacks.current.onMessage("此范围的记录已清理，请重新打开详情。");
				}
			},
			(cause) => {
				if (active) setFailure(userError(cause));
			},
		);
		return () => {
			active = false;
		};
	}, [
		checking,
		cleanupKey,
		cleanupGeneration,
		started_ms,
		ended_ms,
		verified.generation,
		retry,
	]);
	return (
		<>
			<div
				style={{
					display: "contents",
					visibility: checking ? "hidden" : undefined,
				}}
				aria-hidden={checking || undefined}
			>
				<ActiveDetail {...props} />
			</div>
			{checking && failure && (
				<Modal
					title="无法确认详情是否已清理"
					busy={false}
					onClose={props.onClose}
				>
					<LoadError message={failure} retry={() => setRetry((n) => n + 1)} />
				</Modal>
			)}
		</>
	);
}

function ActiveDetail({
	item,
	initialAt,
	hit,
	onPeopleActive,
	restore,
	draftKey,
	onLocate,
	onLeave,
	onLocation,
	people,
	peopleReady = true,
	peopleError,
	onPeopleRetry,
	onClose,
	onEdit,
	onTools,
	onQueue,
	onDelete,
	onDataAction,
	onChanged,
	onConfirmedEvent,
	onMessage,
	refreshToken,
}: Props) {
	const tabsId = useId();
	const headingId = useId();
	const suspended = useReadsSuspended();
	const heading = useRef<HTMLHeadingElement>(null);
	const titleButton = useRef<HTMLButtonElement>(null);
	const titleInput = useRef<HTMLInputElement>(null);
	const titleSaving = useRef(false);
	const titleReturnFocus = useRef(false);
	const titleRequestId = useWorkflowRequestId();
	const [titleDraft, setTitleDraft] = useState<{
		value: string;
		event: TimelineItem;
	} | null>(null);
	const titleEditing = titleDraft !== null;
	useLayoutEffect(() => {
		if (titleEditing) {
			titleInput.current?.focus();
			titleInput.current?.select();
		} else if (titleReturnFocus.current) {
			titleReturnFocus.current = false;
			titleButton.current?.focus({ preventScroll: true });
		}
	}, [titleEditing]);
	const [feedback, setFeedback] = useState("");
	const report = useCallback(
		(message: string) => {
			setFeedback(message);
			onMessage(message);
		},
		[onMessage],
	);
	useEffect(() => {
		if (!feedback) return;
		const timer = window.setTimeout(() => setFeedback(""), 4500);
		return () => window.clearTimeout(timer);
	}, [feedback]);
	const [detail, setDetail] = useState<TimelineItem>(item);
	const [localSpeakers, setLocalSpeakers] = useState<LocalSpeaker[]>([]);
	const [speakersReady, setSpeakersReady] = useState(false);
	const [speakersError, setSpeakersError] = useState<string | null>(null);
	const detailRef = useRef(detail);
	detailRef.current = detail;
	const [detailReady, setDetailReady] = useState(false);
	const [detailError, setDetailError] = useState<string | null>(null);
	const [transcriptStale, setTranscriptStale] = useState(false);
	const [selectedTab, setTab] = useState(restore?.tab ?? "transcript");
	const [strategyOpen, setStrategyOpen] = useState(false);
	const focusNewStrategy = useRef(false);
	const [tagEditor, setTagEditor] = useState(false);
	const eventId = detail.id ?? detail.manual_range_id ?? null;
	const canRunStrategy =
		detail.workflow?.phase === "decided" && eventId !== null;
	const workflowTabs = useWorkflowTabs(
		canRunStrategy ? eventId : null,
		refreshToken,
	);
	const strategyTab = canRunStrategy
		? workflowTabs.tabs.find(
				({ run }) => selectedTab === `strategy-${run.strategy_id}`,
			)
		: undefined;
	const tab =
		selectedTab === "info" || strategyTab ? selectedTab : "transcript";
	useLayoutEffect(() => {
		const button = document.getElementById(`${tabsId}-tab-${tab}`);
		button?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
		if (
			!strategyOpen &&
			tab.startsWith("strategy-") &&
			focusNewStrategy.current
		) {
			focusNewStrategy.current = false;
			// Let the closing dialog restore focus before moving it to the new tab.
			queueMicrotask(() => button?.focus({ preventScroll: true }));
		}
	}, [tab, tabsId, strategyOpen]);
	const offset = useRef(0);
	const readAt = restore?.readAt ?? initialAt;
	const initialScroll = useRef(readAt);
	const pendingMoment = useRef<number | undefined>(undefined);
	const returnScroll = useRef(restore);
	const savedPosition = useRef(restore);
	const notesPanel = useRef<HTMLElement>(null);
	const drafts = useDraftIndex();
	const [newNote, setNewNote] = useState<string>();
	const [selected, setSelected] = useState(
		initialAt !== undefined || !!restore,
	);
	const hasAudio =
		detail.processing_state !== "moment_only" && detail.has_audio !== false;
	const [entrySentence] = useState(
		() => drafts.find((d) => d.key === draftKey)?.sentence,
	);
	const restoreEdit = useRef(restore?.editing ?? entrySentence?.id);
	const readHit = useMemo<DetailHit | undefined>(() => {
		if (restore) return restore.readHit;
		return entrySentence ? correctionHit(entrySentence) : hit;
	}, [restore, entrySentence, hit]);
	const transcriptRef = useRef<HTMLDivElement>(null);
	const [more, setMore] = useState<TranscriptMore>({
		coarse: false,
		precise: false,
	});
	const [reading, setReading] = useState<Reading | null>(null);
	const readingRef = useRef<Reading | null>(null);
	const [beforeError, setBeforeError] = useState<string | null>(null);
	const scrollAnchor = useRef<ReturnType<typeof visibleRow>>(null);
	const queuedRefresh = useRef(false);
	const projecting = useRef(false);
	const hasMore = reading ? !!reading.after : more.coarse || more.precise;
	const [loadingPage, setLoadingPage] = useState(false);
	const loading = useRef(false);
	const [pageError, setPageError] = useState<string | null>(null);
	const moreRef = useRef<HTMLDivElement>(null);
	const [editing, setEditing] = useState<string | null>(null);
	const draftForEdit = drafts.find((d) => d.sentence?.id === editing);
	const [assigning, setAssigning] = useState<string | null>(null);
	const speakerAnchor = useRef<HTMLButtonElement | null>(null);
	useEffect(() => {
		if (!assigning) return;
		onPeopleActive?.(true);
		return () => onPeopleActive?.(false);
	}, [assigning, onPeopleActive]);
	const [busy, setBusy] = useState(false);
	const [infoError, setInfoError] = useState<string | null>(null);
	const menu = useRef<HTMLDetailsElement>(null);
	const [retranscription, setRetranscription] = useState<TimelineItem | null>(
		null,
	);
	const [completion, setCompletion] = useState<{
		item: TimelineItem;
		from: string;
		to: string;
	} | null>(null);
	const [completionError, setCompletionError] = useState("");
	const [completionUncertain, setCompletionUncertain] = useState(false);
	const completionRequest = useRef<{
		id: string;
		request: { type: string; [key: string]: unknown };
	} | null>(null);
	useEffect(() => {
		const closeMenu = (event: PointerEvent) => {
			if (menu.current && !menu.current.contains(event.target as Node))
				menu.current.open = false;
		};
		document.addEventListener("pointerdown", closeMenu);
		return () => document.removeEventListener("pointerdown", closeMenu);
	}, []);

	const [moments, setMoments] = useState<Moment[]>([]);
	const [momentsReady, setMomentsReady] = useState(false);
	const [momentsError, setMomentsError] = useState<string | null>(null);
	const [transcriptSource, setTranscriptSource] = useState<"best" | "coarse">(
		restore?.transcriptSource ?? "best",
	);
	const [playhead, setPlayhead] = useState(
		() => restore?.at ?? entryTime(item, initialAt),
	);
	const [playing, setPlaying] = useState(false);
	const [playSource, setPlaySource] = useState<Sources>(
		restore?.playbackSource ?? item.sources,
	);
	const [shownImage, setShownImage] = useState<string | null>(null);
	const imageTrigger = useRef<HTMLButtonElement | null>(null);
	const [imageBusy, setImageBusy] = useState<string | null>(null);
	const [asrFrom, setAsrFrom] = useState(
		localDateTime(Math.ceil(item.started_ms / 1000) * 1000),
	);
	const [asrTo, setAsrTo] = useState(
		localDateTime(Math.floor(item.ended_ms / 1000) * 1000),
	);
	const [asrSources, setAsrSources] = useState<Sources>(item.sources);
	const player = useRef<ContinuousPlayback | null>(null);
	const messageRef = useRef(onMessage);
	messageRef.current = onMessage;
	const sourceRef = useRef<Sources>(restore?.playbackSource ?? item.sources);
	useEffect(() => {
		onLocation?.(playhead);
	}, [playhead, onLocation]);
	useEffect(() => {
		if (!newNote) return;
		const id = window.setTimeout(() => setNewNote(undefined), 2500);
		return () => window.clearTimeout(id);
	}, [newNote]);
	useLayoutEffect(() => {
		if (!momentsReady) return;
		const stream = notesPanel.current?.querySelector(".notes-stream");
		if (!stream) return;
		if (newNote)
			stream
				.querySelector(".just-saved")
				?.scrollIntoView?.({ block: "nearest" });
		else if (savedPosition.current) {
			stream.scrollTop = savedPosition.current.notesTop;
			savedPosition.current = undefined;
		}
	}, [momentsReady, newNote]);
	const imageRequest = useRef(0);
	const momentsRequest = useRef(0);
	const detailRequest = useRef(0);
	const snapshotVersion = useRef<string | undefined>(undefined);

	const cleanupGeneration = useRef<number | undefined>(undefined);
	const asrDefaults = useRef({
		from: localDateTime(Math.ceil(item.started_ms / 1000) * 1000),
		to: localDateTime(Math.floor(item.ended_ms / 1000) * 1000),
		sources: item.sources,
	});

	const load = useCallback(
		async function read(
			page: number,
			paging = false,
			refresh = false,
			direction: Direction = "after",
			seekAt?: number | "start" | DetailHit,
		): Promise<void> {
			if (
				refresh &&
				loading.current &&
				(readAt !== undefined ||
					readingRef.current ||
					pendingMoment.current !== undefined)
			) {
				queuedRefresh.current = true;
				return;
			}
			if (paging && loading.current) return;
			loading.current = true;
			projecting.current = true;
			setLoadingPage(true);
			if (direction === "before") setBeforeError(null);
			else if (paging) setPageError(null);
			const token = ++detailRequest.current;
			let rebuildingAfterCleanup = false;
			setDetailError(null);
			try {
				const allCoarse: CoarseSegment[] = [];
				const allPrecise: PreciseSegment[] = [];
				let response: {
					type: "event";
					id: string;
					event: TimelineItem;
					snapshot_version?: string;
					cleanup_generation?: number;
				} | null = null;
				let loadedPage = 0;
				let loadedVersion: string | undefined;
				let loadedGeneration: number | undefined;
				let nextReading: Reading | undefined;
				const prior = readingRef.current;
				const visible = visibleRow(transcriptRef.current);
				const current = detailRef.current;
				// A long scrolled ordinary detail switches to a seek when its visible
				// window is refreshed. Never replay the entire prefix to find it.
				const visibleTarget =
					!paging &&
					visible &&
					// A single seek page already contains the visible row. Re-centering
					// that row would move the scrollbar and the original gap marker.
					(prior ? prior.pages.length > 1 && !visible.targetInView : page > 0)
						? rowTarget(current, visible.id)
						: undefined;
				const at =
					readAt !== undefined
						? { at_ms: entryTime(current, readAt), hit: readHit }
						: undefined;
				const seek = seekAt ?? pendingMoment.current;
				const target =
					seek === "start"
						? undefined
						: typeof seek === "object"
							? { at_ms: entryTime(current, seek.started_ms), hit: seek }
							: seek !== undefined
								? { at_ms: entryTime(current, seek) }
								: (visibleTarget ?? prior?.target ?? at);
				if (target) {
					const readPage = () =>
						readWindow(
							current,
							target,
							PAGE_SIZE,
							prior,
							paging ? direction : undefined,
						);
					const next = await readPage().catch(async (error) => {
						if (
							token !== detailRequest.current ||
							!paging ||
							!(error instanceof Error) ||
							!error.message.startsWith("detail_window_changed:")
						)
							throw error;
						rebuildingAfterCleanup = true;
						setTranscriptStale(true);
						readingRef.current = null;
						return readWindow(current, target, PAGE_SIZE, null);
					});
					if (token !== detailRequest.current) return;
					const { reading, result, event } = next;
					if (result.cleanup_generation != null) {
						observeGeneration(result.cleanup_generation);
						if (token !== detailRequest.current) return;
					}
					if (
						refresh &&
						seek === undefined &&
						result.snapshot_version &&
						result.snapshot_version === snapshotVersion.current &&
						result.cleanup_generation === cleanupGeneration.current &&
						prior?.pages.every(
							(p) => p.snapshot_version === result.snapshot_version,
						)
					)
						return;
					nextReading = reading;
					response = result;
					loadedGeneration = result.cleanup_generation;
					loadedVersion = result.snapshot_version;
					allCoarse.push(...event.coarse_segments);
					allPrecise.push(...event.precise_segments);
				} else
					for (let attempt = 0; attempt < 2; attempt++) {
						allCoarse.length = 0;
						allPrecise.length = 0;
						const appendPage = paging && attempt === 0;
						loadedVersion = appendPage ? snapshotVersion.current : undefined;
						loadedGeneration = appendPage
							? cleanupGeneration.current
							: undefined;
						let cleanupChanged = false;
						if (appendPage) {
							allCoarse.push(...detailRef.current.coarse_segments);
							allPrecise.push(...detailRef.current.precise_segments);
						}
						for (let offset = appendPage ? page : 0; ; offset += PAGE_SIZE) {
							const request = item.id
								? {
										type: "event_detail",
										event_id: item.id,
										offset,
										limit: PAGE_SIZE,
									}
								: {
										type: "range_detail",
										started_ms: item.started_ms,
										ended_ms: item.ended_ms,
										sources: item.sources,
										offset,
										limit: PAGE_SIZE,
									};
							response = await core<{
								type: "event";
								id: string;
								event: TimelineItem;
								snapshot_version?: string;
								cleanup_generation?: number;
							}>(request);
							if (token !== detailRequest.current) return;
							if (response.cleanup_generation != null) {
								observeGeneration(response.cleanup_generation);
								if (token !== detailRequest.current) return;
							}
							if (
								!rebuildingAfterCleanup &&
								cleanupGeneration.current !== undefined &&
								response.cleanup_generation !== undefined &&
								response.cleanup_generation !== cleanupGeneration.current
							) {
								rebuildingAfterCleanup = true;
								setTranscriptStale(true);
							}
							if (
								refresh &&
								offset === 0 &&
								initialScroll.current === undefined &&
								response.snapshot_version &&
								response.snapshot_version === snapshotVersion.current &&
								response.cleanup_generation === cleanupGeneration.current &&
								response.event.id === detailRef.current.id &&
								response.event.started_ms === detailRef.current.started_ms &&
								response.event.ended_ms === detailRef.current.ended_ms &&
								response.event.sources === detailRef.current.sources
							) {
								return;
							}
							if (
								loadedGeneration !== undefined &&
								response.cleanup_generation !== undefined &&
								response.cleanup_generation !== loadedGeneration
							) {
								cleanupChanged = true;
								break;
							}
							loadedGeneration ??= response.cleanup_generation;
							loadedVersion =
								!appendPage && offset === 0
									? response.snapshot_version
									: loadedVersion === response.snapshot_version
										? loadedVersion
										: undefined;
							allCoarse.push(...response.event.coarse_segments);
							allPrecise.push(...response.event.precise_segments);
							loadedPage = offset;
							if (offset >= page) break;
						}
						if (cleanupChanged) {
							// OFFSET addresses a different set after a deletion.
							// Replace the window as a unit, preserving its scroll container.
							rebuildingAfterCleanup = true;
							if (attempt === 0) continue;
							throw new Error("转录在读取时又有清理，请重试");
						}
						if (
							uniqueSegments(allCoarse).length === allCoarse.length &&
							uniqueSegments(allPrecise).length === allPrecise.length
						)
							break;
					}
				if (!response) return;
				if (
					loadedGeneration != null &&
					cleanupGeneration.current !== loadedGeneration
				) {
					await verifyDrafts();
					if (token !== detailRequest.current) return;
				}
				// Commit the window and its transcript together, only after cleanup
				// validation. Playback can move while a note's seek is still pending.
				if (nextReading) {
					scrollAnchor.current =
						typeof seek === "object"
							? { id: seek.item_id, top: 0, targetInView: true }
							: seek === undefined
								? visibleRow(transcriptRef.current)
								: null;
					if (pendingMoment.current !== undefined) {
						initialScroll.current = pendingMoment.current;
						pendingMoment.current = undefined;
					}
					const matched = nextReading.target.hit;
					if (
						!prior &&
						matched?.kind === "coarse" &&
						nextReading.hidden.has(matched.item_id)
					)
						setTranscriptSource("coarse");
					readingRef.current = nextReading;
					setReading(nextReading);
					setBeforeError(null);
					setPageError(null);
				}
				projecting.current = false;
				setPlayhead((current) =>
					Math.max(
						response.event.started_ms,
						Math.min(current, response.event.ended_ms),
					),
				);
				// A seek can replace a mixed page with a precise-only window.
				if (allCoarse.length === 0 && allPrecise.length > 0)
					setTranscriptSource("best");
				setDetail({
					...response.event,
					coarse_segments: uniqueSegments(allCoarse),
					precise_segments: uniqueSegments(allPrecise),
				});
				offset.current = loadedPage;
				cleanupGeneration.current = loadedGeneration;
				setTranscriptStale(false);
				snapshotVersion.current = undefined;
				setDetailReady(true);
				setMore({
					coarse: response.event.coarse_segments.length >= PAGE_SIZE,
					precise: response.event.precise_segments.length >= PAGE_SIZE,
				});
				setInfoError(null);
				// Text and notes become readable before the independent identity list.
				setSpeakersError(null);
				if (allPrecise[0]) {
					try {
						const speakers = await core<
							CoreResponse & { speakers: LocalSpeaker[] }
						>({
							type: "session_speakers",
							segment_id: allPrecise[0].id,
						});
						if (token !== detailRequest.current) return;
						setLocalSpeakers(speakers.speakers);
						setSpeakersReady(true);
					} catch (error) {
						if (token === detailRequest.current) {
							setSpeakersError(userError(error));
							setSpeakersReady(false);
						}
						return;
					}
				} else {
					setLocalSpeakers([]);
					setSpeakersReady(true);
				}
				// A completed load includes its independent identity list. An in-flight
				// or failed list must not be cancelled by the next same-snapshot refresh.
				snapshotVersion.current = loadedVersion;
			} catch (error) {
				if (token === detailRequest.current) {
					// The event may have been shortened while the user was in the
					// queue. Read its current bounds once, preserving the draft's
					// original timestamp for explicit reassignment.
					if (
						seekAt !== "start" &&
						!paging &&
						item.id &&
						(restore || draftKey) &&
						error instanceof Error &&
						error.message.startsWith("invalid_time_range:")
					) {
						pendingMoment.current = undefined;
						readingRef.current = null;
						setReading(null);
						return read(0, false, false, "after", "start");
					}
					if (
						rebuildingAfterCleanup ||
						String(error).includes("event_not_found:")
					) {
						setReading(null);
						readingRef.current = null;
						setDetailReady(false);
						setDetail((current) => ({
							...locationItem(current),
							title: null,
							has_audio: false,
						}));
						setMore({ coarse: false, precise: false });
						snapshotVersion.current = undefined;
						cleanupGeneration.current = undefined;
						setTranscriptStale(false);
						setDetailError(userError(error));
					} else if (paging && direction === "before")
						setBeforeError(userError(error));
					else if (paging) setPageError(userError(error));
					else setDetailError(userError(error));
				}
			} finally {
				if (token === detailRequest.current) {
					loading.current = false;
					projecting.current = false;
					setLoadingPage(false);
					if (queuedRefresh.current) {
						queuedRefresh.current = false;
						void read(offset.current, false, true);
					}
				}
			}
		},
		[
			item.id,
			item.started_ms,
			item.ended_ms,
			item.sources,
			readAt,
			readHit,
			restore,
			draftKey,
		],
	);

	const loadMoments = useCallback(async () => {
		const request = ++momentsRequest.current;
		setMomentsError(null);
		try {
			const all: Moment[] = [];
			while (true) {
				const response = await core<{
					type: "moments";
					id: string;
					moments: Moment[];
				}>({
					type: "moments",
					from_ms: detail.started_ms,
					to_ms: detail.ended_ms,
					offset: all.length,
					limit: 200,
				});
				if (request !== momentsRequest.current) return;
				all.push(...response.moments);
				if (response.moments.length < 200) break;
			}
			if (request === momentsRequest.current) {
				setMoments(all);
				setMomentsReady(true);
			}
		} catch (error) {
			if (request === momentsRequest.current) setMomentsError(userError(error));
		}
	}, [detail.started_ms, detail.ended_ms]);

	useLayoutEffect(
		() =>
			onCleanup((ranges) => {
				if (!intersectsCleanup(detailRef.current, ranges)) return;
				// Invalidate every outstanding read before replacing a deleted snapshot.
				// The editor's input lives in the session store and survives outside the scope.
				++momentsRequest.current;
				++imageRequest.current;
				imageTrigger.current = null;
				setShownImage(null);
				setImageBusy(null);
				setMoments([]);
				setMomentsReady(false);
				setMomentsError(null);
				if (!item.id && !suspended && refreshToken >= 0) void loadMoments();

				++detailRequest.current;
				snapshotVersion.current = undefined;
				cleanupGeneration.current = undefined;
				queuedRefresh.current = false;
				const target = readingRef.current?.target.at_ms;
				pendingMoment.current = undefined;
				readingRef.current = null;
				setReading(null);
				setTitleDraft(null);
				setRetranscription(null);
				setStrategyOpen(false);
				setTagEditor(false);
				setLocalSpeakers([]);
				setSpeakersReady(false);
				setAssigning(null);
				setDetail((current) => ({
					...locationItem(current),
					title: null,
					has_audio: false,
				}));
				setDetailReady(false);
				setMore({ precise: false, coarse: false });
				player.current?.stop();
				setPlaying(false);
				void load(offset.current, false, false, "after", target);
			}),
		[load, item.id, suspended, refreshToken, loadMoments],
	);

	const priorDraft = useRef<string | null>(null);
	useEffect(() => {
		if (editing && priorDraft.current === editing && !draftForEdit)
			void load(offset.current);
		priorDraft.current = draftForEdit ? editing : null;
	}, [editing, draftForEdit, load]);
	useEffect(() => {
		if (refreshToken < 0) return;
		if (editing === null && assigning === null)
			void load(offset.current, false, true);
		else {
			if (projecting.current) {
				// An older snapshot must not silently change an edit's expected revision.
				detailRequest.current++;
				queuedRefresh.current = false;
				loading.current = false;
				projecting.current = false;
				setLoadingPage(false);
			}
			if (cleanupGeneration.current != null) void verifyDrafts(true);
		}
	}, [load, refreshToken, editing, assigning]);
	useEffect(() => {
		if (editing !== null || assigning !== null) return;
		const current = detailRef.current;
		if (
			item.revision !== current.revision ||
			item.processing_state !== current.processing_state ||
			item.completion_state !== current.completion_state ||
			item.completed_ms !== current.completed_ms ||
			item.has_audio !== current.has_audio
		)
			void load(offset.current, false, true);
	}, [
		load,
		editing,
		assigning,
		item.revision,
		item.processing_state,
		item.completion_state,
		item.completed_ms,
		item.has_audio,
	]);
	useEffect(() => {
		const next = {
			from: localDateTime(Math.ceil(item.started_ms / 1000) * 1000),
			to: localDateTime(Math.floor(item.ended_ms / 1000) * 1000),
			sources: item.sources,
		};
		setAsrFrom((current) =>
			current === asrDefaults.current.from ? next.from : current,
		);
		setAsrTo((current) =>
			current === asrDefaults.current.to ? next.to : current,
		);
		setAsrSources((current) =>
			current === asrDefaults.current.sources ? next.sources : current,
		);
		asrDefaults.current = next;
	}, [item.started_ms, item.ended_ms, item.sources]);

	useEffect(
		() => () => {
			detailRequest.current += 1;
			queuedRefresh.current = false;
			loading.current = false;
			imageRequest.current += 1;
		},
		[],
	);

	// A fixed range already owns its bounds. A named event must first
	// confirm its current bounds, even after a failed read.
	const momentsScopeReady = detailReady || !item.id;
	useEffect(() => {
		if (!suspended && momentsScopeReady && refreshToken >= 0)
			void loadMoments();
		return () => {
			momentsRequest.current += 1;
		};
	}, [momentsScopeReady, loadMoments, refreshToken, suspended]);

	useEffect(() => {
		if (
			suspended ||
			!moments.some((moment) =>
				["pending", "processing", "paused"].includes(moment.image_state ?? ""),
			)
		)
			return;
		const timer = window.setTimeout(() => void loadMoments(), 3000);
		return () => window.clearTimeout(timer);
	}, [moments, loadMoments, suspended]);

	const playbackEpoch = usePlaybackEpoch();
	useLayoutEffect(() => {
		setPlaying(false);
		if (playbackEpoch === null) return;
		const playback = new ContinuousPlayback(
			(from, to, source) =>
				core<CoreResponse & Chunk>({
					type: "playback_chunk",
					from_ms: from,
					to_ms: to,
					sources: source as Sources,
				}),
			setPlayhead,
			() => setPlaying(false),
			(cause) => messageRef.current(userError(cause)),
			undefined,
			async (from, to, source, generation) => {
				const response = await core<CoreResponse & { valid: boolean }>({
					type: "playback_valid",
					from_ms: from,
					to_ms: to,
					sources: source as Sources,
					generation,
				});
				return response.valid;
			},
		);
		player.current = playback;
		return () => {
			playback.dispose();
			player.current = null;
		};
	}, [playbackEpoch]);
	const stopAudio = () => {
		player.current?.stop();
		setPlaying(false);
	};
	useEffect(() => {
		player.current?.stop();
		setPlaying(false);
		setPlayhead((at) =>
			Math.max(
				detail.started_ms,
				Math.min(at, hasAudio ? detail.ended_ms : detail.ended_ms - 1),
			),
		);
	}, [detail.started_ms, detail.ended_ms, hasAudio]);
	const playFrom = (at: number, playbackSource = sourceRef.current) => {
		if (!player.current) return;
		setPlaySource(playbackSource);
		sourceRef.current = playbackSource;
		initialScroll.current = undefined;
		pendingMoment.current = undefined;
		at = Math.max(detail.started_ms, Math.min(at, detail.ended_ms - 1));
		stopAudio();
		setPlayhead(at);
		setSelected(true);
		if (!hasAudio) return;
		setPlaying(true);
		player.current.start(at, detail.ended_ms, playbackSource);
	};

	const sendNote = async (draft: DetailDraft) => {
		setBusy(true);
		try {
			const result = await saveDraft(draft, {
				type: "add_moment",
				kind: "comment",
				anchor_ms: draft.at,
				text: draft.value.trim(),
				...(draft.generation != null
					? { cleanup_generation: draft.generation }
					: {}),
			});
			if (!result) return;
			const saved = result.moment as Moment | undefined;
			report(
				`已保存到 ${wallClock(draft.at, true, !sameLocalDay(detail.started_ms, detail.ended_ms))}`,
			);
			await loadMoments();
			setNewNote(saved?.id);
			onChanged();
		} catch (error) {
			report(userError(error));
		} finally {
			setBusy(false);
		}
	};

	const saveCorrection = useCallback(
		async (draft: DetailDraft, segment: PreciseSegment) => {
			setBusy(true);
			try {
				if (
					!(await saveDraft(draft, {
						type: "correct_text",
						segment_id: segment.id,
						text: draft.value.trim(),
						expected_revision: segment.revision,
					}))
				)
					return;
				setEditing((current) => (current === segment.id ? null : current));
				await load(offset.current);
				onChanged();
				report("文字已修正");
			} catch (error) {
				if (String(error).includes("revision_conflict"))
					await load(offset.current);
				report(userError(error));
			} finally {
				setBusy(false);
			}
		},
		[load, onChanged, report],
	);

	const showScreenshot = async (id: string) => {
		if (imageBusy !== null) return;
		const request = ++imageRequest.current;
		setImageBusy(id);
		try {
			const response = await core<{
				type: "screenshot_data";
				id: string;
				png_base64: string;
			}>({
				type: "screenshot_data",
				moment_id: id,
			});
			if (request !== imageRequest.current) return;
			setShownImage(`data:image/png;base64,${response.png_base64}`);
		} catch (error) {
			if (request === imageRequest.current) report(userError(error));
		} finally {
			if (request === imageRequest.current) setImageBusy(null);
		}
	};

	const mutate = useCallback(
		async (
			request: { type: string; [key: string]: unknown },
			success: string | ((response: CoreResponse) => string),
		) => {
			setBusy(true);
			try {
				const response = await core(request);
				await load(offset.current);
				onChanged(
					request.type === "transcribe_range" &&
						!detail.id &&
						typeof response.range_id === "string"
						? response.range_id
						: undefined,
				);
				report(typeof success === "string" ? success : success(response));
				setEditing(null);
				setAssigning(null);
			} catch (error) {
				report(userError(error));
			} finally {
				setBusy(false);
			}
		},
		[load, onChanged, detail.id, report],
	);
	const transcribe = async () => {
		const started_ms =
			asrFrom === localDateTime(Math.ceil(detail.started_ms / 1000) * 1000)
				? detail.started_ms
				: new Date(asrFrom).getTime();
		const ended_ms =
			asrTo === localDateTime(Math.floor(detail.ended_ms / 1000) * 1000)
				? detail.ended_ms
				: new Date(asrTo).getTime();
		const sources = asrSources;
		if (
			!Number.isFinite(started_ms) ||
			!Number.isFinite(ended_ms) ||
			started_ms < detail.started_ms ||
			ended_ms > detail.ended_ms ||
			ended_ms <= started_ms ||
			(detail.sources !== "both" && sources !== detail.sources)
		) {
			setInfoError("请选择这段素材内有效的声音时间范围和来源");
			setTab("info");
			return;
		}
		await mutate(
			{
				type: "transcribe_range",
				started_ms,
				ended_ms,
				sources,
			},
			(response) => {
				const tasks = response.tasks as { state: string }[] | undefined;
				if (response.type !== "transcription_queued" || !tasks?.length) {
					return "精转请求未返回任务，请检查智能分析";
				}
				if (tasks.every((task) => task.state === "no_transcript")) {
					return "这段声音未识别出文字";
				}
				if (tasks.every((task) => task.state === "complete")) {
					return "这段声音已完成精转";
				}
				if (
					tasks.every(
						(task) =>
							task.state === "complete" || task.state === "no_transcript",
					)
				) {
					return "精转已结束 · 部分声音未识别出文字";
				}
				return `精转任务已保存 · ${tasks.length} 段`;
			},
		);
	};

	const openCompletion = () => {
		completionRequest.current = null;
		setCompletionError("");
		setCompletionUncertain(false);
		setCompletion({
			item: detail,
			from: localDateTime(detail.started_ms),
			to: localDateTime(detail.ended_ms),
		});
	};
	const confirmCompletion = async () => {
		if (
			!completion ||
			(completion.item.id && completion.item.revision == null) ||
			busy
		)
			return;
		const started_ms =
			completion.from === localDateTime(completion.item.started_ms)
				? completion.item.started_ms
				: new Date(completion.from).getTime();
		const ended_ms =
			completion.to === localDateTime(completion.item.ended_ms)
				? completion.item.ended_ms
				: new Date(completion.to).getTime();
		if (
			!Number.isFinite(started_ms) ||
			!Number.isFinite(ended_ms) ||
			ended_ms <= started_ms ||
			ended_ms - started_ms > 86400000
		) {
			setCompletionError("请选择有效的起止时间，范围不超过24小时");
			return;
		}
		if (ended_ms > Date.now()) {
			setCompletionError("结束时间不能晚于当前时间");
			return;
		}
		const changed =
			started_ms !== completion.item.started_ms ||
			ended_ms !== completion.item.ended_ms;
		if (!completionRequest.current)
			completionRequest.current = {
				id: crypto.randomUUID(),
				request: completion.item.id
					? {
							type: "confirm_event_completion",
							event_id: completion.item.id,
							expected_revision: completion.item.revision,
							started_ms,
							ended_ms,
						}
					: {
							type: "workflow",
							action: {
								op: "confirm_range",
								started_ms,
								ended_ms,
								sources: completion.item.sources,
							},
						},
			};
		setBusy(true);
		setCompletionError("");
		try {
			const submission = completionRequest.current;
			if (!completion.item.id) {
				const result = await workflow<{ event_id: string }>(
					submission.request.action as { op: string },
					submission.id,
				);
				await onConfirmedEvent(result.event_id);
			} else await core(submission.request, submission.id);
			completionRequest.current = null;
			setCompletion(null);
			await load(offset.current);
			onChanged();
			report(
				changed
					? "已提交重新整理，完成后将判断自动流程"
					: "已确认事件结束，正在判断自动流程",
			);
		} catch (error) {
			const uncertain =
				error instanceof Error && error.message.startsWith("core_transport:");
			setCompletionUncertain(uncertain);
			if (!uncertain) completionRequest.current = null;
			setCompletionError(
				uncertain
					? "提交结果待确认，请确认上次提交，或在智能分析查看"
					: userError(error),
			);
		} finally {
			setBusy(false);
		}
	};
	const menuAction = (action: () => void) => {
		if (menu.current) {
			menu.current.open = false;
			menu.current.querySelector("summary")?.focus();
		}
		action();
	};

	const speakerMutation = useRef(new SpeakerMutation());
	const updateSpeaker = useCallback(
		async (segment: PreciseSegment, action: SpeakerAction) => {
			setBusy(true);
			try {
				if (action.kind === "sample") {
					await speakerMutation.current.submit({
						type: "add_voice_sample",
						segment_id: segment.id,
						expected_revision: segment.revision,
					});
				} else {
					const scope = {
						segment_id: segment.id,
						entire_local_speaker: action.entire,
						expected_revision: action.entire
							? segment.speaker_revision
							: segment.revision,
					};
					if (action.kind === "unbind")
						await speakerMutation.current.submit({
							type: "unbind_speaker",
							...scope,
						});
					else if (action.choice.kind === "local") {
						const groupId = action.choice.groupId;
						const target = localSpeakers.find(
							(s) => s.group_id === groupId && s.anonymous,
						);
						if (!target) throw new Error("说话人已变化，请重新选择");
						await speakerMutation.current.submit({
							type: "assign_local_speaker",
							target_segment_id: target.segment_id,
							target_revision: target.revision,
							...scope,
						});
					} else if (action.choice.kind === "create")
						await speakerMutation.current.submit({
							type: "create_and_bind_speaker",
							display_name: action.choice.name,
							...scope,
						});
					else
						await speakerMutation.current.submit({
							type: "bind_speaker",
							person_id: action.choice.personId,
							...scope,
						});
				}
				await load(offset.current);
				onChanged();
				report(
					action.kind === "sample"
						? "已提交声纹筛选"
						: action.kind === "unbind"
							? "已取消人物归属"
							: "说话人已更新",
				);
				setAssigning(null);
			} catch (error) {
				if (String(error).includes("revision_conflict"))
					await load(offset.current);
				const message = userError(error);
				report(message);
				throw new Error(message);
			} finally {
				setBusy(false);
			}
		},
		[localSpeakers, load, onChanged, report],
	);
	const segments = useMemo(
		() =>
			transcriptSource === "coarse"
				? detail.coarse_segments
				: reading
					? ordered<CoarseSegment | PreciseSegment>([
							...detail.precise_segments,
							...detail.coarse_segments.filter(
								(s) => !reading.hidden.has(s.id),
							),
						])
					: bestSegments(detail, more),
		[transcriptSource, detail, more, reading],
	);
	// The saved reading row and the active correction may be many pages apart.
	// A missing row is only a conflict after an explicit lookup of that sentence.
	const editorLoaded =
		editing !== null && segments.some((s) => s.id === editing);
	const unloadedCorrection =
		detailReady &&
		!editorLoaded &&
		transcriptSource === "best" &&
		draftForEdit &&
		!draftHidden(draftForEdit)
			? draftForEdit.sentence
			: undefined;
	const correctionMissing =
		unloadedCorrection &&
		reading?.target.hit?.kind === "precise" &&
		reading.target.hit.item_id === unloadedCorrection.id &&
		(reading.status === "replaced" || reading.status === "cleared");
	useEffect(() => {
		const sentinel = moreRef.current;
		const list = transcriptRef.current;
		if (
			!detailReady ||
			!hasMore ||
			loadingPage ||
			pageError ||
			detailError ||
			tab !== "transcript" ||
			editorLoaded ||
			assigning !== null ||
			!sentinel ||
			!list
		)
			return;
		const observer = new IntersectionObserver(
			(entries) => {
				if (entries.some((entry) => entry.isIntersecting))
					void load(offset.current + PAGE_SIZE, true);
			},
			{ root: list, rootMargin: "240px 0px" },
		);
		observer.observe(sentinel);
		return () => observer.disconnect();
	}, [
		detailReady,
		hasMore,
		loadingPage,
		pageError,
		detailError,
		tab,
		editorLoaded,
		assigning,
		load,
	]);

	function locateMoment(at: number) {
		playFrom(at);
		if (tab !== "transcript") return;
		if (reading || (hasMore && at >= transcriptPageEnd(detail, more))) {
			pendingMoment.current = at;
			setEditing(null);
			setAssigning(null);
			void load(0, false, false, "after", at);
			return;
		}
		const list = transcriptRef.current;
		const index = nearestSegmentIndex(
			segments,
			entryTime(detail, at),
			playSource,
		);
		list
			?.querySelectorAll<HTMLElement>(".transcript-row")
			[index]?.scrollIntoView?.({ block: "nearest" });
	}
	const activeHit = reading?.target.hit;
	const focused =
		reading &&
		!playing &&
		playhead === reading.target.at_ms &&
		(playSource === "both" ||
			!activeHit?.source ||
			playSource === activeHit.source);
	const explicit = focused
		? activeHit?.kind === "coarse" || activeHit?.kind === "precise"
		: false;
	const focusId = explicit
		? activeHit?.item_id
		: reading?.target.at_ms === playhead
			? reading?.matched
			: null;
	const matchIndex =
		focused && focusId
			? segments.findIndex(
					(s) =>
						s.id === focusId &&
						(playSource === "both" || s.source === playSource),
				)
			: -1;
	const positionedIndex =
		!playing && playhead < detail.ended_ms
			? matchIndex >= 0
				? matchIndex
				: explicit || (focused && reading?.status === "matched" && !!focusId)
					? -1
					: nearestSegmentIndex(segments, playhead, playSource)
			: -1;
	const notice =
		reading &&
		focused &&
		reading.target.at_ms === playhead &&
		reading.status !== "matched"
			? {
					gap: "此刻没有对应文字，邻近发言已按实际时间列出。",
					replaced: "原记录已更新或移除，请重新搜索。",
					cleared: "此处记录已清理。",
					pending: "此刻尚无对应文字，正在等待转写。",
				}[reading.status]
			: null;
	useLayoutEffect(() => {
		const at = initialScroll.current;
		const list = transcriptRef.current;
		if (!detailReady || !list || tab !== "transcript") return;
		const saved = scrollAnchor.current;
		scrollAnchor.current = null;
		if (at === undefined && !saved) return;
		const point = returnScroll.current;
		returnScroll.current = undefined;
		const rowId = saved?.id ?? point?.readHit?.item_id;
		let index = rowId ? segments.findIndex((s) => s.id === rowId) : -1;
		if (index < 0 && at !== undefined) {
			index =
				positionedIndex >= 0 && at === playhead
					? positionedIndex
					: nearestSegmentIndex(segments, entryTime(detail, at), playSource);
		}
		const row = list.querySelectorAll<HTMLElement>(".transcript-row")[index];
		if (row)
			list.scrollTop +=
				row.getBoundingClientRect().top -
				list.getBoundingClientRect().top -
				(saved?.top ?? point?.readOffset ?? 0);
		else if (point) list.scrollTop = point.scrollTop;
		if (restoreEdit.current) {
			setEditing(restoreEdit.current);
			restoreEdit.current = undefined;
		}
		initialScroll.current = undefined;
	}, [
		detailReady,
		detail,
		segments,
		playSource,
		positionedIndex,
		tab,
		playhead,
	]);
	function leave() {
		if (!onLeave) return;
		const list = transcriptRef.current;
		const top = list?.getBoundingClientRect().top ?? 0;
		const rows = list?.querySelectorAll<HTMLElement>(".transcript-row");
		const i = rows
			? Array.from(rows).findIndex(
					(row) => row.getBoundingClientRect().bottom > top,
				)
			: -1;
		const panel = list?.parentElement?.querySelector<HTMLElement>(
			'[role="tabpanel"]:not([hidden])',
		);
		onLeave({
			item: locationItem(detail),
			at: playhead,
			tab,
			playbackSource: playSource,
			transcriptSource,
			editing,
			scrollTop: panel?.scrollTop ?? 0,
			readAt: segments[i]?.started_ms,
			readHit: segments[i] ? rowTarget(detail, segments[i].id)?.hit : undefined,
			readOffset: rows?.[i] ? rows[i].getBoundingClientRect().top - top : 0,
			notesTop:
				notesPanel.current?.querySelector(".notes-stream")?.scrollTop ?? 0,
		});
	}
	const restoredPanel = useRef(restore?.tab === "transcript" ? null : restore);
	useLayoutEffect(() => {
		const target = restoredPanel.current;
		if (!target || target.tab !== tab || !detailReady) return;
		const panel = document.getElementById(`${tabsId}-panel-${tab}`);
		if (panel) {
			panel.scrollTop = target.scrollTop;
			restoredPanel.current = undefined;
		}
	}, [tab, tabsId, detailReady]);
	const labels = useMemo(
		() => new Map(localSpeakers.map((s) => [s.group_id, s.name])),
		[localSpeakers],
	);
	// Static row content depends on transcript/editing facts, never the playback clock.
	const rowContents = useMemo(
		() =>
			segments.map((segment) => {
				const correction = drafts.find((d) => d.sentence?.id === segment.id);
				const pending = correction && draftHidden(correction);
				const precise =
					"revision" in segment ? (segment as PreciseSegment) : null;
				return (
					<div className="transcript-content" key={segment.id}>
						<div className="transcript-meta">
							<div className="transcript-identity">
								{precise ? (
									<SurfaceButton
										className="speaker-chip"
										aria-haspopup="dialog"
										aria-expanded={assigning === segment.id}
										disabled={busy}
										onMouseDown={(event) => {
											if (event.button === 0 && assigning === segment.id) {
												// Keep focus on the trigger until its click closes the picker.
												event.preventDefault();
												event.currentTarget.focus({ preventScroll: true });
											}
										}}
										onClick={(event) => {
											speakerAnchor.current = event.currentTarget;
											setAssigning(
												assigning === segment.id ? null : segment.id,
											);
										}}
									>
										<span title={speakerName(precise, labels)}>
											{speakerName(precise, labels)}
										</span>
										<Icon name="next" />
									</SurfaceButton>
								) : (
									<span className="speaker-chip static">
										粗转 · {segment.source === "system" ? "电脑声音" : "麦克风"}
									</span>
								)}
								{precise && (
									<span className="transcript-source">
										{precise.source === "system" ? "电脑声音" : "麦克风"}
										{precise.person_origin === "automatic"
											? " · 自动匹配"
											: precise.person_origin === "manual"
												? " · 已确认"
												: ""}
									</span>
								)}
								{precise?.corrected && (
									<span className="corrected-label">已修正</span>
								)}
							</div>
							{precise && (
								<SurfaceButton
									variant="text"
									className="text-action"
									disabled={busy || Boolean(pending)}
									onClick={() => setEditing(segment.id)}
								>
									{!pending && correction && editing !== segment.id
										? "有草稿 · 继续编辑"
										: "修正"}
								</SurfaceButton>
							)}
						</div>
						{editing === segment.id && precise ? (
							<CorrectionEditor
								item={detail}
								segment={precise}
								generation={cleanupGeneration.current}
								busy={busy}
								onClose={() => setEditing(null)}
								onSave={(d) => void saveCorrection(d, precise)}
							/>
						) : (
							<p>{segment.text}</p>
						)}
						{precise?.corrected && precise.original_text && (
							<details className="original-text">
								<DisclosureSummary>查看原识别文字</DisclosureSummary>
								<p>{precise.original_text}</p>
								<SurfaceButton
									variant="text"
									disabled={busy}
									onClick={() =>
										void mutate(
											{
												type: "revert_text",
												segment_id: segment.id,
												expected_revision: precise.revision,
											},
											"已恢复原识别文字",
										)
									}
								>
									撤销修正
								</SurfaceButton>
							</details>
						)}
						{assigning === segment.id && precise && speakerAnchor.current && (
							<SpeakerPicker
								peopleReady={peopleReady}
								peopleError={peopleError}
								onPeopleRetry={onPeopleRetry}
								canApplyGroup={!!precise.speaker_revision}
								key={segment.id}
								anchor={speakerAnchor.current}
								people={people}
								localSpeakers={speakersReady ? localSpeakers : []}
								currentGroup={precise.speaker}
								personId={precise.person_id}
								confirmed={precise.person_origin === "manual"}
								onClose={() => setAssigning(null)}
								onApply={(action) => updateSpeaker(precise, action)}
							/>
						)}
					</div>
				);
			}),
		[
			segments,
			labels,
			assigning,
			busy,
			editing,
			drafts,
			detail,
			saveCorrection,
			mutate,
			updateSpeaker,
			peopleReady,
			speakersReady,
			peopleError,
			onPeopleRetry,
			people,
			localSpeakers,
		],
	);
	const manualStatus = manualAsrSummary(detail);
	const queueRelevant =
		(detail.id || detail.manual_range_id) &&
		[
			"settling_asr",
			"pending_asr",
			"transcribing",
			"asr_failed",
			"partial_asr_failed",
			"no_transcript",
			"partial_transcript",
		].includes(detail.processing_state);
	const completionProcessing =
		detail.completion_state === "pending" ||
		detail.completion_state === "processing";
	const completionFailed = detail.completion_state === "failed";
	const canConfirmCompletion =
		((detail.id &&
			detail.workflow?.phase === "undetermined" &&
			detail.completed_ms == null) ||
			(!eventId && detail.processing_state !== "moment_only")) &&
		!completionProcessing &&
		!completionFailed;
	const statusText = completionProcessing
		? "重新整理中"
		: completionFailed
			? "重新整理失败"
			: detail.workflow?.phase === "judging"
				? "正在判断自动流程"
				: processingLabel(detail.processing_state, detail.transcription);
	const coverageText = audioCoverageLabel(detail);
	const cleared = clearedAudio(detail);
	const sourceText =
		detail.processing_state === "moment_only"
			? "时刻记录"
			: detail.sources === "both"
				? "双路声音"
				: detail.sources === "microphone"
					? "麦克风"
					: "电脑声音";
	const shortEvent = detail.ended_ms - detail.started_ms < 60_000;
	const crossesDay = !sameLocalDay(detail.started_ms, detail.ended_ms);
	const seek = (at: number) => {
		initialScroll.current = undefined;
		pendingMoment.current = undefined;
		setPlayhead(at);
		setSelected(true);
		if (playing) playFrom(at);
	};
	const playbackProgress =
		detail.ended_ms > detail.started_ms
			? Math.max(
					0,
					Math.min(
						100,
						((playhead - detail.started_ms) /
							(detail.ended_ms - detail.started_ms)) *
							100,
					),
				)
			: 0;

	const titleText =
		detail.title || (detail.manual_range_id ? "未命名事件" : "未整理");
	const tags = detail.workflow?.labels.length
		? detail.workflow.labels
		: [
				{
					id: "unclassified",
					name:
						detail.workflow?.tag_state === "failed"
							? "打标失败"
							: detail.workflow?.tag_state === "pending"
								? "正在打标"
								: "添加标签",
				},
			];

	function finishTitleEdit(restoreFocus: boolean) {
		titleReturnFocus.current = restoreFocus;
		setTitleDraft(null);
	}

	async function saveTitle(restoreFocus: boolean) {
		if (!titleDraft || busy || titleSaving.current) return;
		const { event } = titleDraft;
		const title = titleDraft.value.trim();
		if (!event.id || event.revision == null) return;
		if (title === event.title) {
			finishTitleEdit(restoreFocus);
			return;
		}
		if (!title || new TextEncoder().encode(title).length > 240) {
			report(!title ? "请输入事件标题" : "事件标题过长");
			return;
		}
		const request = {
			type: "edit_event",
			event_id: event.id,
			expected_revision: event.revision,
			started_ms: event.started_ms,
			ended_ms: event.ended_ms,
			sources: event.sources,
			title,
		};
		titleSaving.current = true;
		setBusy(true);
		try {
			await core(request, titleRequestId(request));
			setDetail((current) => ({ ...current, title }));
			finishTitleEdit(restoreFocus);
			void load(offset.current);
			onChanged();
		} catch (error) {
			if (isEventStale(error)) {
				await load(offset.current);
				finishTitleEdit(restoreFocus);
				onChanged();
			}
			report(userError(error));
		} finally {
			titleSaving.current = false;
			setBusy(false);
		}
	}

	return (
		<Dialog
			className="drawer-layer"
			labelledBy={headingId}
			initialFocusRef={heading}
			closeDisabled={busy}
			surfaceDismiss
			onClose={() => {
				stopAudio();
				onClose();
			}}
		>
			<section className="detail-drawer" aria-label="事件详情">
				<header className="detail-header">
					<div className="detail-heading">
						<div className="detail-meta">
							<span className="eyebrow">
								{wallClock(detail.started_ms, shortEvent, crossesDay)} —{" "}
								{wallClock(detail.ended_ms, shortEvent, crossesDay)}
							</span>
							{detail.id && detail.workflow && (
								<div className="detail-tags">
									{tags.map((tag) => (
										<SurfaceButton
											focusOnPress
											key={tag.id}
											className="detail-tag"
											aria-label={`编辑标签 · ${tag.name}`}
											title={tag.name}
											disabled={busy || !detailReady}
											onClick={() => setTagEditor(true)}
										>
											{tag.name}
										</SurfaceButton>
									))}
								</div>
							)}
							<div className="detail-status" role="status">
								{detail.completed_ms != null && <span>已确认结束 · </span>}
								{canConfirmCompletion ? (
									<SurfaceButton
										variant="text"
										focusOnPress
										className="event-completion-trigger"
										disabled={busy || !detailReady}
										title="点击确认事件已结束"
										onClick={(event) => {
											event.currentTarget.focus();
											openCompletion();
										}}
									>
										{detail.id ? "确认事件结束" : "确定成事件"}{" "}
										<span aria-hidden="true">›</span>
									</SurfaceButton>
								) : completionProcessing ||
									completionFailed ||
									queueRelevant ? (
									<SurfaceButton
										variant="text"
										className="detail-status-link"
										disabled={busy}
										title={busy ? undefined : "查看处理进度"}
										onClick={() => {
											leave();
											onQueue();
										}}
									>
										{statusText} <span aria-hidden="true">›</span>
									</SurfaceButton>
								) : (
									!(
										cleared && detail.processing_state === "audio_unavailable"
									) && <span>{statusText}</span>
								)}
								{coverageText && (
									<span title={coverageText}>
										{cleared ? "原声已清理" : "录音有缺口"}
									</span>
								)}
							</div>
						</div>
						<h2
							id={headingId}
							ref={heading}
							tabIndex={-1}
							data-dialog-title
							aria-label={titleText}
						>
							{titleDraft ? (
								<EmbeddedInput
									ref={titleInput}
									className="detail-title-input"
									aria-label="事件标题"
									title="回车保存，Esc 取消"
									value={titleDraft.value}
									readOnly={busy}
									onChange={(event) =>
										setTitleDraft({ ...titleDraft, value: event.target.value })
									}
									onBlur={() => void saveTitle(false)}
									onKeyDown={(event) => {
										if (event.nativeEvent.isComposing) {
											if (event.key === "Escape") event.stopPropagation();
											return;
										}
										if (event.key !== "Enter" && event.key !== "Escape") return;
										event.preventDefault();
										event.stopPropagation();
										if (busy) return;
										if (event.key === "Escape") finishTitleEdit(true);
										else void saveTitle(true);
									}}
								/>
							) : detail.id && detail.revision != null ? (
								<SurfaceButton
									ref={titleButton}
									className="detail-title-trigger"
									aria-label={`修改标题 · ${titleText}`}
									title="点击修改标题"
									disabled={busy || !detailReady}
									onClick={() =>
										setTitleDraft({ value: titleText, event: detail })
									}
								>
									{titleText}
								</SurfaceButton>
							) : (
								titleText
							)}
						</h2>
					</div>
					<div className="detail-header-actions">
						<details
							className="detail-menu"
							ref={menu}
							onKeyDown={(event) => {
								if (event.key === "Escape" && menu.current?.open) {
									event.preventDefault();
									event.stopPropagation();
									menu.current.open = false;
									menu.current.querySelector("summary")?.focus();
								}
							}}
							onBlur={(event) => {
								const { currentTarget, relatedTarget } = event;
								// WebKit briefly focuses the drawer during a mouse press on a menu button.
								// Pointer dismissal is handled separately, so wait for the button's click.
								if (
									relatedTarget &&
									relatedTarget !== currentTarget.closest("dialog") &&
									!currentTarget.contains(relatedTarget)
								)
									currentTarget.open = false;
							}}
						>
							<DisclosureSummary aria-label="更多事件操作">
								<Icon name="more" />
							</DisclosureSummary>
							<div className="detail-menu-items">
								{detail.manual_range_id && !detail.id && (
									<Button
										tone="quiet"
										disabled={busy || !detailReady}
										onClick={() => menuAction(openCompletion)}
									>
										确定成事件
									</Button>
								)}

								{canRunStrategy && (
									<Button
										tone="quiet"
										disabled={busy}
										onClick={() => menuAction(() => setStrategyOpen(true))}
									>
										执行策略
									</Button>
								)}
								{detail.id && (
									<Button
										tone="quiet"
										disabled={busy}
										onClick={() => menuAction(() => onEdit(detail))}
									>
										编辑
									</Button>
								)}
								{detail.id && (
									<Button
										tone="quiet"
										disabled={busy}
										onClick={() => menuAction(() => onTools(detail, "split"))}
									>
										调整分段
									</Button>
								)}
								<Button
									tone="quiet"
									disabled={
										busy ||
										!detailReady ||
										Boolean(detailError) ||
										transcriptStale
									}
									onClick={() =>
										menuAction(() => {
											leave();
											onDataAction("export", detail);
										})
									}
								>
									导出
								</Button>
								<hr className="detail-menu-separator" />
								{detail.id ? (
									<Button
										tone="quiet"
										className="detail-menu-cleanup"
										disabled={busy || suspended || detail.revision == null}
										onClick={() => {
											const { id, revision } = detail;
											if (!id || revision == null || !menu.current?.open)
												return;
											menuAction(() => {
												stopAudio();
												onDelete(id, revision);
											});
										}}
									>
										删除事件
									</Button>
								) : (
									<Button
										tone="quiet"
										className="detail-menu-cleanup"
										disabled={
											busy ||
											!detailReady ||
											Boolean(detailError) ||
											transcriptStale
										}
										onClick={() =>
											menuAction(() => {
												stopAudio();
												leave();
												onDataAction("cleanup", detail);
											})
										}
									>
										清理数据
									</Button>
								)}
							</div>
						</details>
						<IconButton
							type="button"
							label="关闭详情"
							disabled={busy}
							onClick={() => {
								stopAudio();
								onClose();
							}}
						>
							<Icon name="close" />
						</IconButton>
					</div>
				</header>
				<div className="detail-columns">
					<div className="detail-main">
						{hasAudio ? (
							<div className="audio-player">
								<SurfaceButton
									variant="media"
									className="play-button"
									disabled={playbackEpoch === null}
									aria-label={playing ? "暂停播放" : "播放录音"}
									onClick={() =>
										playing
											? stopAudio()
											: playFrom(
													playhead >= detail.ended_ms
														? detail.started_ms
														: playhead,
												)
									}
								>
									<Icon name={playing ? "pause" : "play"} />
								</SurfaceButton>
								<div className="player-timeline">
									<Slider
										className="player-track"
										style={{
											background: `linear-gradient(to right, var(--color-live) ${playbackProgress}%, var(--color-border) ${playbackProgress}%)`,
										}}
										min={detail.started_ms}
										max={detail.ended_ms}
										value={Math.min(playhead, detail.ended_ms)}
										aria-label="定位录音"
										aria-valuetext={wallClock(playhead, true, crossesDay)}
										onChange={(event) => seek(Number(event.target.value))}
										onKeyDown={(event) => {
											const { key } = event;
											const delta =
												key === "ArrowLeft" || key === "ArrowDown"
													? -1000
													: key === "ArrowRight" || key === "ArrowUp"
														? 1000
														: 0;
											if (
												!delta ||
												event.altKey ||
												event.metaKey ||
												event.ctrlKey
											)
												return;
											event.preventDefault();
											seek(
												Math.min(
													detail.ended_ms,
													Math.max(detail.started_ms, playhead + delta),
												),
											);
										}}
									/>
									<span>
										当前位置 {wallClock(playhead, true, crossesDay)} /{" "}
										{wallClock(detail.ended_ms, true, crossesDay)}
									</span>
								</div>
								<Select
									compact
									aria-label="播放来源"
									value={playSource}
									onChange={(event) => {
										const source = event.target.value as Sources;
										setPlaySource(source);
										sourceRef.current = source;
										if (playing) playFrom(playhead);
									}}
								>
									<option value="both">混合</option>
									<option value="microphone">麦克风</option>
									<option value="system">电脑声音</option>
								</Select>
							</div>
						) : (
							<div className="audio-missing">
								{detail.processing_state === "moment_only"
									? "暂无关联录音"
									: "暂无可回听的原声"}{" "}
								· {wallClock(playhead, true, crossesDay)}
							</div>
						)}
						<div className="detail-toolbar">
							<div className="workflow-detail-tabs">
								<Tabs
									id={tabsId}
									label="详情内容"
									value={tab}
									disabled={busy}
									items={[
										{ value: "transcript", label: "文本转录" },
										{ value: "info", label: "音频信息" },
										...(canRunStrategy
											? workflowTabs.tabs.map(({ run }) => ({
													value: `strategy-${run.strategy_id}`,
													label: run.name,
													description: workflowRunStatus(run),
												}))
											: []),
									]}
									onChange={(value) => {
										setAssigning(null);
										setTab(value);
									}}
								/>
								{canRunStrategy && (
									<IconButton
										tone="quiet"
										label="执行策略"
										disabled={busy}
										onClick={() => setStrategyOpen(true)}
									>
										<Icon name="plus" />
									</IconButton>
								)}
							</div>
							{canRunStrategy && !strategyTab && workflowTabs.message && (
								<div className="workflow-tab-error" role="status">
									{workflowTabs.message}
									<Button tone="quiet" onClick={workflowTabs.refresh}>
										重试读取策略
									</Button>
								</div>
							)}
							{tab === "transcript" && (
								<div className="transcript-toolbar">
									{unloadedCorrection && !correctionMissing && (
										<Button
											type="button"
											tone="quiet"
											disabled={busy || loadingPage || !!assigning}
											onClick={() => {
												pendingMoment.current = undefined;
												void load(
													0,
													false,
													false,
													"after",
													correctionHit(unloadedCorrection),
												);
											}}
										>
											定位到修正句
										</Button>
									)}
									{detail.coarse_segments.length > 0 &&
										detail.precise_segments.length > 0 && (
											<Button
												type="button"
												tone="quiet"
												disabled={busy}
												onClick={() => {
													setAssigning(null);
													setTranscriptSource(
														transcriptSource === "best" ? "coarse" : "best",
													);
												}}
											>
												{transcriptSource === "best"
													? "查看本地粗转"
													: "返回精转"}
											</Button>
										)}
									{!detail.id &&
										!detail.manual_range_id &&
										hasAudio &&
										segments.length > 0 && (
											<Button
												type="button"
												tone="quiet"
												onClick={() => {
													setAssigning(null);
													setTab("info");
												}}
											>
												选择范围精转
											</Button>
										)}
								</div>
							)}
						</div>
						{speakersError && (
							<LoadError
								message={`说话人读取失败：${speakersError}`}
								retry={() => void load(offset.current)}
							/>
						)}
						{detailError && (
							<LoadError
								message={`转录读取失败：${detailError}`}
								retry={() => void load(offset.current)}
							/>
						)}
						{tab === "transcript" && notice && (
							<div role="status" className="transcript-location">
								{notice}
							</div>
						)}
						<TabPanel
							tabsId={tabsId}
							value="transcript"
							selected={tab}
							className={`detail-scroll transcript-list${crossesDay ? " crosses-day" : ""}`}
							aria-hidden={transcriptStale || undefined}
							style={{ visibility: transcriptStale ? "hidden" : undefined }}
							key="transcript"
							ref={transcriptRef}
							onWheel={() => {
								initialScroll.current = undefined;
								pendingMoment.current = undefined;
							}}
							onPointerDown={() => {
								initialScroll.current = undefined;
								pendingMoment.current = undefined;
							}}
						>
							{!detailReady && !detailError && (restore || draftKey) && (
								<span role="status">正在定位…</span>
							)}
							{!detailReady && !detailError && <DetailSkeleton />}
							{reading?.before && (
								<div className="transcript-pagination">
									{beforeError ? (
										<LoadError
											message={`之前文字加载失败：${beforeError}`}
											retry={() => void load(0, true, false, "before")}
										/>
									) : (
										<Button
											type="button"
											tone="quiet"
											disabled={loadingPage || editorLoaded || !!assigning}
											onClick={() => void load(0, true, false, "before")}
										>
											加载更早的文字
										</Button>
									)}
								</div>
							)}
							{correctionMissing && draftForEdit && (
								<div className="draft-status">
									原句已变化。请复制草稿后重新核对。
									<TextArea
										readOnly
										aria-label="原句已变化的修正草稿"
										value={draftForEdit.value}
									/>
									<Button
										tone="quiet"
										onClick={() => {
											forgetDraft(draftForEdit);
											setEditing(null);
										}}
									>
										放弃修改
									</Button>
								</div>
							)}
							{detailReady && segments.length === 0 && !hasMore && (
								<div className="detail-empty">
									<strong>还没有转录文字</strong>
									{(detail.id || detail.manual_range_id) && (
										<span>
											{processingLabel(
												detail.processing_state,
												detail.transcription,
											)}
										</span>
									)}
									{!detail.id && !detail.manual_range_id && hasAudio && (
										<Button
											type="button"
											tone="secondary"
											onClick={() => {
												setAssigning(null);
												setTab("info");
											}}
										>
											选择范围精转
										</Button>
									)}
								</div>
							)}
							{(detailReady ? segments : []).map((segment, index) => {
								const current =
									(!focused || (matchIndex === index && !notice)) &&
									playhead >= segment.started_ms &&
									playhead < segment.ended_ms &&
									playhead < detail.ended_ms &&
									(playSource === "both" || playSource === segment.source);
								return (
									<div
										data-segment={segment.id}
										className={`transcript-row${current || index === positionedIndex ? (notice ? " is-nearby" : " is-current") : ""}`}
										aria-current={
											current
												? "time"
												: index === positionedIndex && !notice
													? true
													: undefined
										}
										key={segment.id}
									>
										<SurfaceButton
											className="transcript-time"
											title={
												!hasAudio
													? "定位到此刻"
													: current
														? "当前位置 · 点击回听"
														: index === positionedIndex
															? "定位到此处 · 点击回听"
															: "从这里播放"
											}
											onClick={() => playFrom(segment.started_ms)}
										>
											{wallClock(segment.started_ms, true, crossesDay)}
										</SurfaceButton>
										{rowContents[index]}
									</div>
								);
							})}
							{hasMore && (
								<div ref={moreRef} className="transcript-pagination">
									{pageError ? (
										<LoadError
											message={`后续文字加载失败：${pageError}`}
											retry={() => void load(offset.current + PAGE_SIZE, true)}
										/>
									) : (
										<span role="status">
											{loadingPage
												? "正在加载后续文字…"
												: "向下滚动加载更多文字"}
										</span>
									)}
								</div>
							)}
						</TabPanel>
						<TabPanel
							tabsId={tabsId}
							value="info"
							selected={tab}
							className="detail-scroll information-panel"
							key="info"
						>
							<div>
								<span>时间范围</span>
								<strong>
									{new Date(detail.started_ms).toLocaleString("zh-CN")} —{" "}
									{new Date(detail.ended_ms).toLocaleString("zh-CN")}
								</strong>
							</div>
							<div>
								<span>声音来源</span>
								<strong>
									{sourceText}
									{coverageText && (
										<span title={coverageText}> · {coverageText}</span>
									)}
								</strong>
							</div>
							{(detail.local_analysis_failures ?? 0) > 0 && (
								<div>
									<span>本地分析</span>
									<strong>
										部分本地分析失败 · {detail.local_analysis_failures}{" "}
										项；精转独立处理可用原声
									</strong>
								</div>
							)}
							{hasAudio &&
								(detail.transcription?.empty_ranges?.length ?? 0) > 0 && (
									<div className="empty-transcription-ranges">
										<span>
											这些片段已完成精转，但未识别出文字，可回听原声核对。
										</span>
										{detail.transcription?.empty_ranges
											?.filter(
												(range) =>
													range.started_ms < detail.ended_ms &&
													range.ended_ms > detail.started_ms,
											)
											.map((range) => (
												<Button
													type="button"
													tone="quiet"
													key={`${range.source}:${range.started_ms}:${range.ended_ms}`}
													onClick={() =>
														playFrom(range.started_ms, range.source)
													}
												>
													回听{" "}
													{range.source === "system" ? "电脑声音" : "麦克风"}{" "}
													{wallClock(
														Math.max(range.started_ms, detail.started_ms),
														true,
														crossesDay,
													)}
													—
													{wallClock(
														Math.min(range.ended_ms, detail.ended_ms),
														true,
														crossesDay,
													)}
												</Button>
											))}
									</div>
								)}
							{manualStatus && (
								<div>
									<span>手动精转</span>
									<strong>{manualStatus}</strong>
								</div>
							)}
							<div>
								<span>文字</span>
								<strong>
									{!detailReady ? (
										detailError ? (
											"读取失败"
										) : (
											<span
												className="skeleton-bar skeleton-meta"
												role="status"
												aria-label="正在加载文字信息"
											/>
										)
									) : detail.precise_segments.length > 0 ? (
										"精转"
									) : detail.coarse_segments.length > 0 ? (
										"本地粗转"
									) : (
										"尚无文字"
									)}
								</strong>
							</div>
							{infoError && <p className="inline-error">{infoError}</p>}
							{hasAudio && detail.id && (
								<Button
									tone="secondary"
									disabled={busy || !detailReady}
									onClick={() => setRetranscription(detail)}
								>
									重新识别录音
								</Button>
							)}
							{!detail.id && !detail.manual_range_id && hasAudio && (
								<div className="asr-range-form">
									<label>
										开始时间
										<TextInput
											type="datetime-local"
											step="1"
											value={asrFrom}
											onChange={(event) => setAsrFrom(event.target.value)}
										/>
									</label>
									<label>
										结束时间
										<TextInput
											type="datetime-local"
											step="1"
											value={asrTo}
											onChange={(event) => setAsrTo(event.target.value)}
										/>
									</label>
									{detail.sources === "both" && (
										<label>
											声音来源
											<Select
												value={asrSources}
												onChange={(event) =>
													setAsrSources(event.target.value as Sources)
												}
											>
												<option value="both">双路声音</option>
												<option value="microphone">麦克风</option>
												<option value="system">电脑声音</option>
											</Select>
										</label>
									)}
								</div>
							)}
							{!detail.id && !detail.manual_range_id && hasAudio && (
								<Button
									type="button"
									tone="secondary"
									onClick={() => void transcribe()}
									disabled={busy}
								>
									{manualStatus || detail.precise_segments.length > 0
										? "重新精转"
										: "开始精转"}
								</Button>
							)}
						</TabPanel>
						{canRunStrategy &&
							workflowTabs.tabs.map((strategy) => {
								const value = `strategy-${strategy.run.strategy_id}`;
								return (
									<TabPanel
										key={value}
										tabsId={tabsId}
										value={value}
										selected={tab}
										className="detail-scroll"
									>
										{value === tab && (
											<WorkflowResultPanel
												eventId={eventId}
												tab={strategy}
												message={workflowTabs.message}
												reload={workflowTabs.reload}
												onUpdate={workflowTabs.update}
												onRetry={workflowTabs.retry}
											/>
										)}
									</TabPanel>
								);
							})}
					</div>
					<aside className="notes-panel" ref={notesPanel}>
						<div className="notes-heading">
							<h3>现场记录</h3>
							{momentsReady && <span>{moments.length} 条</span>}
						</div>
						<p className="notes-hint">
							{hasAudio
								? "点击时间回听，点击截图查看画面"
								: "点击时间定位，点击截图查看画面"}
						</p>
						{momentsError && (
							<LoadError
								message={`现场记录读取失败：${momentsError}`}
								retry={() => void loadMoments()}
							/>
						)}
						{!momentsReady && !momentsScopeReady && detailError ? (
							<div className="notes-stream">
								<LoadError
									message="详情读取失败，现场记录暂未加载"
									retry={() => void load(offset.current)}
								/>
							</div>
						) : !momentsReady ? (
							momentsError ? (
								<div className="notes-stream" />
							) : (
								<DetailSkeleton notes />
							)
						) : (
							<MomentList
								moments={moments}
								formatTime={(at) => wallClock(at, true, crossesDay)}
								onPlay={locateMoment}
								hasAudio={hasAudio}
								newNote={newNote}
								onScreenshot={(id, trigger) => {
									imageTrigger.current = trigger;
									void showScreenshot(id);
								}}
								loadingImage={imageBusy}
							/>
						)}
						<NoteComposer
							item={detail}
							playhead={playhead}
							selected={selected}
							ready={detailReady}
							busy={busy}
							generation={cleanupGeneration.current}
							format={(at) =>
								wallClock(
									at,
									true,
									crossesDay || !sameLocalDay(detail.started_ms, at),
								)
							}
							onSave={sendNote}
							restore={draftKey}
							onLocate={onLocate}
						/>
					</aside>
				</div>
			</section>
			{(busy || feedback) && (
				<div className="dialog-feedback drawer-feedback" role="status">
					{busy ? "正在处理，请稍候…" : feedback}
				</div>
			)}
			{shownImage && (
				<Dialog
					className="image-preview"
					label="截图预览"
					returnFocusRef={imageTrigger}
					surfaceDismiss
					onClose={() => setShownImage(null)}
				>
					<Button
						className="image-preview-close"
						onClick={() => setShownImage(null)}
					>
						关闭
					</Button>
					<img src={shownImage} alt="主动截取的屏幕画面" />
				</Dialog>
			)}
			{retranscription && (
				<Modal
					title="重新识别录音？"
					description="将使用保留的录音重新识别，会产生新的识别用量。"
					busy={busy}
					onClose={() => setRetranscription(null)}
				>
					<div className="modal-actions">
						<Button tone="quiet" onClick={() => setRetranscription(null)}>
							取消
						</Button>
						<Button
							tone="primary"
							onClick={() => {
								setRetranscription(null);
								void mutate(
									{
										type: "retranscribe_event",
										event_id: retranscription.id,
										expected_revision: retranscription.revision,
									},
									"已加入精转队列",
								);
							}}
						>
							确认重新识别
						</Button>
					</div>
				</Modal>
			)}
			{strategyOpen && eventId && detail.revision != null && (
				<WorkflowPicker
					eventId={eventId}
					revision={detail.revision}
					onClose={() => setStrategyOpen(false)}
					onManage={() => {
						leave();
						onQueue("automation");
					}}
					onRun={(run) => {
						focusNewStrategy.current = true;
						workflowTabs.accept(run);
						setTab(`strategy-${run.strategy_id}`);
						setStrategyOpen(false);
					}}
				/>
			)}
			{tagEditor && (
				<WorkflowTagEditor
					item={detail}
					onClose={() => setTagEditor(false)}
					onManage={() => {
						leave();
						onQueue("labels");
					}}
					onSaved={() => {
						setTagEditor(false);
						void load(offset.current);
						onChanged();
					}}
				/>
			)}
			{completion && (
				<Modal
					title={
						completion.item.id ? "确认事件已结束？" : "确定这段素材为事件？"
					}
					busy={busy}
					feedback={completionError}
					onClose={() => setCompletion(null)}
				>
					<div className="field-grid">
						<label>
							开始时间
							<TextInput
								type="datetime-local"
								step="1"
								value={completion.from}
								disabled={busy || completionUncertain}
								onChange={(event) =>
									setCompletion({ ...completion, from: event.target.value })
								}
							/>
						</label>
						<label>
							结束时间
							<TextInput
								type="datetime-local"
								step="1"
								value={completion.to}
								disabled={busy || completionUncertain}
								onChange={(event) =>
									setCompletion({ ...completion, to: event.target.value })
								}
							/>
						</label>
					</div>
					{!completion.item.id && detail.sources === "both" && (
						<label>
							声音来源{" "}
							<Select
								value={completion.item.sources}
								disabled={busy || completionUncertain}
								onChange={(event) =>
									setCompletion({
										...completion,
										item: {
											...completion.item,
											sources: event.target.value as Sources,
										},
									})
								}
							>
								<option value="both">双路声音</option>
								<option value="microphone">麦克风</option>
								<option value="system">电脑声音</option>
							</Select>
						</label>
					)}
					<div className="modal-actions">
						<Button
							tone="quiet"
							disabled={busy}
							onClick={() => setCompletion(null)}
						>
							取消
						</Button>
						<Button
							tone="primary"
							disabled={busy}
							onClick={() => void confirmCompletion()}
						>
							{completionUncertain ? "确认上次提交" : "确认结束并开始处理"}
						</Button>
					</div>
				</Modal>
			)}
		</Dialog>
	);
}
