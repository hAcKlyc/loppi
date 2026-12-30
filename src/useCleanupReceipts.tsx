import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { cleanupResult } from "./api";
import { Button } from "./Controls";
import {
	type CleanupObserver,
	type CleanupSelection,
	type DataEntry,
	retryReason,
} from "./cleanup-review";
import { DataDialog } from "./DataDialog";
import { useReadsSuspended } from "./DesktopLifecycle";
import {
	invalidateCleanupReads,
	trackDraftCleanup,
	verifyDrafts,
} from "./detail-drafts";

const key = "loppi.pendingCleanupNotifications";
type Watch = {
	token: string;
	announced: boolean;
	confirming?: boolean;
	scope?: CleanupSelection;
};
type Failure = {
	token: string;
	scope?: CleanupSelection;
	message: string;
	unknown?: boolean;
};

function savedWatches(): Watch[] {
	try {
		const saved: unknown = JSON.parse(window.localStorage.getItem(key) ?? "[]");
		return Array.isArray(saved)
			? saved.flatMap((item) =>
					typeof item?.token === "string" &&
					typeof item?.announced === "boolean"
						? [{ token: item.token, announced: item.announced }]
						: [],
				)
			: [];
	} catch {
		return [];
	}
}

function failureReason(code: string, error: unknown) {
	const message = String(error);
	if (code === "cleanup_invalid") return retryReason(`${code}: ${message}`);
	if (message.includes("changed")) return "执行时所选资料发生了变化";
	if (/missing|not found|no such file|不可用/i.test(message))
		return "部分原声文件已不可用";
	if (/space|disk.*full/i.test(message)) return "没有足够的磁盘空间处理原声";
	if (/permission|denied/i.test(message)) return "无法访问本地文件，请检查权限";
	return /[\u4e00-\u9fff]/.test(message)
		? message
		: "本地服务未能处理所选资料，请稍后再试";
}

// A watch is installed before native submission and survives the view. Only
// opaque tokens and announcement state are persisted, never selected content.
export function useCleanupReceipts(
	date: Date,
	message: (text: string) => void,
	refresh: () => void,
) {
	const suspended = useReadsSuspended();
	const [jobs, setJobs] = useState(savedWatches);
	const current = useRef(jobs);
	const [failures, setFailures] = useState<Failure[]>([]);
	const [retry, setRetry] = useState<DataEntry | null>(null);
	const [uncertain, setUncertain] = useState(false);
	const refreshed = useRef(refresh);
	refreshed.current = refresh;
	const update = useCallback((fn: (prior: Watch[]) => Watch[]) => {
		const next = fn(current.current);
		current.current = next;
		try {
			window.localStorage.setItem(
				key,
				JSON.stringify(
					next.map(({ token, announced }) => ({ token, announced })),
				),
			);
		} catch {
			/* The Core job is durable if the view cannot persist notifications. */
		}
		setJobs(next);
	}, []);
	const watchCleanup: CleanupObserver = (token, phase, scope) => {
		if (scope.mode === "all_data")
			trackDraftCleanup(
				token,
				scope,
				phase === "rejected"
					? "rejected"
					: phase === "unknown"
						? "unknown"
						: "pending",
			);
		update((prior) => {
			const rest = prior.filter((j) => j.token !== token);
			return phase === "rejected"
				? rest
				: [
						...rest,
						{
							token,
							scope,
							announced: phase === "accepted",
							confirming: phase === "confirming",
						},
					];
		});
		if (phase === "accepted") message("已受理，将在后台清理");
		if (phase === "unknown") setUncertain(true);
	};
	useEffect(() => {
		if (suspended) return;
		if (!jobs.length || !isTauri()) {
			setUncertain(false);
			return;
		}
		let active = true;
		let timer: number | undefined;
		const poll = async () => {
			const finished = new Set<string>();
			const accepted = new Set<string>();
			const errors: Failure[] = [];
			let changed = false;
			let pending = false;
			let unknown = false;
			for (const { token, scope, announced, confirming } of jobs) {
				if (confirming) continue;
				try {
					const observation = await cleanupResult(token);
					if (!active) return;
					const { result } = observation;
					if (!result) {
						if (observation.accepted && !announced) accepted.add(token);
						if (!observation.accepted) unknown = true;
						continue;
					}
					if (result.type === "cleanup_complete" && observation.accepted) {
						changed = true;
						pending ||= Number(result.physical_deletions_pending) > 0;
						finished.add(token);
						trackDraftCleanup(token, null, "complete");
						if (scope?.mode === "all_data") invalidateCleanupReads([scope]);
					} else if (result.type === "error") {
						finished.add(token);
						trackDraftCleanup(token, null, "rejected");
						errors.push({
							token,
							scope,
							message: `清理未完成 · ${failureReason(String(result.code), result.message)}`,
						});
					} else unknown = true;
				} catch (error) {
					if (!active) return;
					if (String(error).includes("cleanup_not_found:")) {
						finished.add(token);
						// Expired notification: reconcile against actual tombstones before
						// releasing the in-memory hold. Failed checks leave drafts unverified.
						await verifyDrafts(true);
						if (!active) return;
						trackDraftCleanup(token, null, "rejected");
						errors.push({
							token,
							scope,
							message: "未能确认清理结果",
							unknown: true,
						});
					} else unknown = true;
				}
			}
			if (!active) return;
			setUncertain(unknown);
			if (errors.length) setFailures((previous) => [...previous, ...errors]);
			if (changed) {
				void verifyDrafts(true);
				message(pending ? "记录已清理，正在回收空间" : "清理完成");
				refreshed.current();
			} else if (accepted.size) message("已受理，将在后台清理");
			if (finished.size || accepted.size) {
				update((previous) =>
					previous
						.filter((job) => !finished.has(job.token))
						.map((job) =>
							accepted.has(job.token) ? { ...job, announced: true } : job,
						),
				);
			} else if (jobs.some((j) => !j.confirming))
				timer = window.setTimeout(poll, 1000);
		};
		void poll();
		return () => {
			active = false;
			window.clearTimeout(timer);
		};
	}, [jobs, message, update, suspended]);
	const failure = failures[0];
	const dismiss = () => setFailures((prior) => prior.slice(1));
	const notices = (
		<>
			{failure ? (
				<div className="cleanup-notice" role="alert">
					<span>{failure.message}</span>
					{!failure.unknown && (
						<Button
							tone="quiet"
							onClick={() => {
								setRetry({ kind: "cleanup", retry: failure.scope });
								dismiss();
							}}
						>
							重新查看影响
						</Button>
					)}
					<Button tone="quiet" onClick={dismiss}>
						关闭
					</Button>
				</div>
			) : (
				uncertain && (
					<div className="cleanup-notice" role="status">
						正在核对清理结果
					</div>
				)
			)}
			{retry && (
				<DataDialog
					date={date}
					entry={retry}
					onClose={() => setRetry(null)}
					onMessage={message}
					onCleanupWatch={watchCleanup}
				/>
			)}
		</>
	);
	return { watchCleanup, notices };
}
