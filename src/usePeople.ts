import {
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { core, type Person, userError } from "./api";

type Directory = { people: Person[]; ready: boolean; error: string };
const empty: Directory = { people: [], ready: false, error: "" };

// The library and an open speaker picker share one read. An invalidation
// during that read discards its result and schedules exactly one fresh read.
export function usePeople(
	active: boolean,
	generation: string,
	speakerPhase?: string,
) {
	const [directory, setDirectory] = useState(empty);
	const flight = useRef<{ dirty: boolean; done: Promise<void> } | null>(null);
	const refresh = useCallback(
		(invalidate = false) => {
			if (!active) return Promise.resolve();
			if (flight.current) {
				flight.current.dirty ||= invalidate;
				return flight.current.done;
			}
			const job = { dirty: false, done: Promise.resolve() };
			flight.current = job;
			job.done = (async () => {
				do {
					job.dirty = false;
					try {
						const { people } = await core<{
							type: "people";
							id: string;
							people: Person[];
						}>({ type: "people" });
						if (job === flight.current && !job.dirty)
							setDirectory({ people, ready: true, error: "" });
					} catch (error) {
						if (job === flight.current && !job.dirty)
							setDirectory((current) => ({
								...current,
								error:
									(current.ready ? "未能刷新，显示上次结果。" : "") +
									userError(error),
							}));
					}
				} while (job === flight.current && job.dirty);
				if (job === flight.current) flight.current = null;
			})();
			return job.done;
		},
		[active],
	);

	// Cleanup can also come from another client. Drop the old directory and
	// invalidate late IPC responses synchronously before the next paint.
	// biome-ignore lint/correctness/useExhaustiveDependencies: generation invalidates snapshots even when active is unchanged.
	useLayoutEffect(() => {
		setDirectory(empty);
		if (active) void refresh();
		return () => {
			flight.current = null;
		};
	}, [active, generation, refresh]);
	const priorPhase = useRef(speakerPhase);
	useEffect(() => {
		if (priorPhase.current !== speakerPhase) void refresh(true);
		priorPhase.current = speakerPhase;
	}, [speakerPhase, refresh]);
	const learning = directory.people.some((p) => p.enrollment_pending);
	useEffect(() => {
		if (!active) return;
		const update = () => {
			if (document.visibilityState === "visible" && document.hasFocus())
				void refresh();
		};
		const timer = window.setInterval(update, learning ? 5000 : 30000);
		window.addEventListener("focus", update);
		document.addEventListener("visibilitychange", update);
		return () => {
			window.clearInterval(timer);
			window.removeEventListener("focus", update);
			document.removeEventListener("visibilitychange", update);
		};
	}, [active, refresh, learning]);
	return { ...directory, refresh };
}
