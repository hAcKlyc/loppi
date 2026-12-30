import { invoke, isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef } from "react";

type Phase =
	| "shell"
	| "timeline_request"
	| "timeline_retry"
	| "timeline_stale"
	| "timeline_error"
	| "timeline_ready"
	| "timeline_recovered"
	| "visible"
	| "hidden"
	| "focus"
	| "blur";

// A response is not a painted view. Wait until a frame has been presented
// between two callbacks, and cancel if navigation revokes it in the meantime.
function afterFrame(callback: () => void) {
	let frame = window.requestAnimationFrame(() => {
		frame = window.requestAnimationFrame(callback);
	});
	return () => window.cancelAnimationFrame(frame);
}

// Bounded to the first screen. Neither the trace nor its transport participates
// in application readiness. Never send dates, text, paths or exception strings.
export function useStartupTrace(shell: boolean, ready: boolean) {
	const progress = useRef({
		shell: false,
		failed: false,
		done: false,
		count: 0,
	});
	const mark = useCallback((phase: Phase) => {
		const state = progress.current;
		if (state.done || !isTauri() || state.count >= 48) return;
		state.count++;
		if (phase === "timeline_error") state.failed = true;
		void invoke("startup_trace", {
			phase,
			elapsedMs: Math.round(performance.now()),
		}).catch(() => {});
	}, []);
	useEffect(() => {
		if (!shell || progress.current.shell) return;
		return afterFrame(() => {
			progress.current.shell = true;
			mark("shell");
		});
	}, [shell, mark]);
	useEffect(() => {
		if (!shell || !ready || progress.current.done) return;
		return afterFrame(() => {
			if (progress.current.failed) mark("timeline_recovered");
			mark("timeline_ready");
			progress.current.done = true;
		});
	}, [shell, ready, mark]);
	useEffect(() => {
		const visibility = () => mark(document.hidden ? "hidden" : "visible");
		const focus = () => mark("focus");
		const blur = () => mark("blur");
		visibility();
		if (!document.hasFocus()) blur();
		document.addEventListener("visibilitychange", visibility);
		window.addEventListener("focus", focus);
		window.addEventListener("blur", blur);
		return () => {
			document.removeEventListener("visibilitychange", visibility);
			window.removeEventListener("focus", focus);
			window.removeEventListener("blur", blur);
		};
	}, [mark]);
	return mark;
}
