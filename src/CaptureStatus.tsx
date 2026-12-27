import { useEffect, useId, useRef, useState } from "react";
import { core, userError } from "./api";
import { Button, Icon } from "./Controls";
import {
	type CaptureSource,
	type CaptureStatusAction,
	type CaptureTarget,
	captureStatusView,
	sourceNames,
} from "./capture-status";
import {
	EntryRequests,
	type EntrySnapshot,
	entryAppearance,
} from "./entry-api";
import { LoadBoundary } from "./LoadingState";
import { Rabbit } from "./Rabbit";
import "./capture-status.css";

const labels: Record<CaptureStatusAction, string> = {
	pause: "暂停记录",
	resume: "继续记录",
	start: "开始记录",
	settings: "查看设置",
	retry: "重新检查",
};

function useSourceRetry(
	source: CaptureSource,
	snapshot: EntrySnapshot | null,
	onRefresh: () => Promise<void>,
) {
	// The retry command only wakes the source supervisor. Acknowledgement
	// does not mean audio is flowing. Never issue a resume from this path.
	const state = snapshot?.state;
	const wanted =
		!snapshot?.error &&
		!!state?.enabled_intent &&
		!state.paused_intent &&
		state[`${source}_enabled`] &&
		!state.storage_paused &&
		!state[`${source}_recording`];
	const canRetry = wanted && state?.[`${source}_phase`] === "unavailable";
	const retryId = useRef(0);
	const retrying = useRef(false);
	const [recovery, setRecovery] = useState<
		"requesting" | "accepted" | "timeout" | null
	>(null);
	const [retryError, setRetryError] = useState("");
	useEffect(() => {
		if (!wanted) {
			++retryId.current;
			retrying.current = false;
			setRecovery(null);
			setRetryError("");
		}
	}, [wanted]);
	useEffect(() => {
		if (recovery !== "accepted") return;
		// A timeout only restores the retry affordance, never declares success.
		const timer = window.setTimeout(() => {
			retrying.current = false;
			setRecovery("timeout");
			void onRefresh();
		}, 10000);
		return () => window.clearTimeout(timer);
	}, [recovery, onRefresh]);
	const retry = async () => {
		if (!canRetry || retrying.current) return;
		const id = ++retryId.current;
		retrying.current = true;
		setRecovery("requesting");
		setRetryError("");
		try {
			await core({ type: "retry_audio_source", source });
			if (id !== retryId.current) return;
			setRecovery("accepted");
			await onRefresh();
		} catch (error) {
			if (id !== retryId.current) return;
			retrying.current = false;
			setRecovery(null);
			setRetryError(userError(error));
		}
	};
	const recovering = wanted && !!recovery && recovery !== "timeout";
	return {
		source,
		recovering,
		canRetry,
		retry,
		retryError:
			retryError ||
			(recovery === "timeout" && canRetry
				? `${sourceNames[source]}仍未恢复，请检查设备和权限`
				: ""),
	};
}

export function useCaptureControl({
	snapshot,
	onRefresh,
	onSettings,
}: {
	snapshot: EntrySnapshot | null;
	onRefresh: () => Promise<void>;
	onSettings: (target?: CaptureTarget) => void;
}) {
	const view = captureStatusView(snapshot);
	const requests = useRef(new EntryRequests());
	const active = useRef(false);
	const [busy, setBusy] = useState(false);
	const [uncertain, setUncertain] = useState(false);
	const [feedback, setFeedback] = useState<string | null>(null);
	const intent = useRef<CaptureStatusAction | null>(null);
	const perform = async () => {
		if (active.current) return;
		if (!uncertain && view.action === "settings") {
			onSettings();
			return;
		}
		if (!uncertain && !view.action) return;
		if (!uncertain) intent.current = view.action;
		active.current = true;
		setBusy(true);
		setFeedback(null);
		try {
			if (!uncertain && view.action === "retry") {
				await onRefresh();
			} else {
				const result = await requests.current.send(
					"control",
					Date.now(),
					null,
					{ control: snapshot?.control },
				);
				setUncertain(result.outcome === "uncertain");
				if (result.outcome === "rejected")
					setFeedback(userError(result.message ?? "操作未完成，请重试"));
				// Only a fresh observation can change recording or paused state.
				await onRefresh();
			}
		} catch (cause) {
			setUncertain(requests.current.isUncertain("control"));
			setFeedback(userError(cause));
		} finally {
			active.current = false;
			setBusy(false);
		}
	};

	const microphone = useSourceRetry("microphone", snapshot, onRefresh);
	const system = useSourceRetry("system", snapshot, onRefresh);
	const actionLabel = busy
		? intent.current === "pause"
			? "正在暂停"
			: "处理中"
		: uncertain
			? "核对结果"
			: view.action
				? labels[view.action]
				: "";
	const notice = uncertain
		? intent.current === "pause"
			? "正在核对暂停结果"
			: "正在核对操作结果"
		: feedback;
	return {
		busy,
		uncertain,
		notice,
		actionLabel,
		perform,
		onSettings,
		onRefresh,
		retries: [microphone, system],
	};
}

export function CaptureStatus({
	loadError,
	onRetry,
	snapshot,
	control,
	banner = false,
}: {
	snapshot: EntrySnapshot | null;
	loadError?: string;
	onRetry?: () => void;
	control: ReturnType<typeof useCaptureControl>;
	banner?: boolean;
}) {
	const view = captureStatusView(snapshot);
	const {
		busy,
		uncertain,
		notice,
		actionLabel,
		perform,
		retries,
		onSettings,
		onRefresh,
	} = control;
	const statusId = useId();
	const issues = view.issues ?? [];
	const repairs = retries.filter(
		({ source, canRetry, recovering }) =>
			recovering || (canRetry && issues.includes(source)),
	);
	const retryError = repairs
		.map(({ retryError }) => retryError)
		.filter(Boolean)
		.join(" · ");
	const hasFault = issues.length > 0 || repairs.length > 0;
	const indexing = view.indexing
		?.map((source) => sourceNames[source])
		.join("、");
	if (
		banner &&
		!hasFault &&
		!indexing &&
		!(view.plan && snapshot?.state?.recording_schedule?.enabled) &&
		!busy &&
		!uncertain
	)
		return null;
	if (!snapshot)
		return (
			<div className="capture-status-wrap">
				<LoadBoundary
					ready={false}
					error={loadError}
					retry={onRetry}
					label="记录状态"
					rows={1}
					compact
				>
					{null}
				</LoadBoundary>
			</div>
		);
	return (
		<section
			className={`capture-status-wrap capture-status ${hasFault ? "warning" : view.tone}${banner ? " capture-banner" : ""}`}
			aria-label="声音记录状态"
			title={view.detail || undefined}
		>
			{!banner && (
				<span className="capture-status-rabbit">
					<Rabbit state={entryAppearance(snapshot)} action={null} />
				</span>
			)}
			<div
				className="capture-status-copy"
				id={statusId}
				role="status"
				aria-live="polite"
				aria-atomic="false"
			>
				<strong>{view.label}</strong>
				<span
					aria-live={view.subtitle.startsWith("已保存到") ? "off" : undefined}
				>
					{view.plan?.when ? (
						<>
							下次自动开录 <b>{view.plan.when}</b>
						</>
					) : (
						view.subtitle
					)}
				</span>
				{view.saved && <span aria-live="off">{view.saved}</span>}
				{indexing && <span>{indexing} · 音频已保存，时间线更新中</span>}
				{view.plan?.stop && (
					<span className="capture-stop">{view.plan.stop}</span>
				)}
			</div>
			{(view.action || busy || uncertain) && (
				<Button
					type="button"
					className="capture-status-control button-with-icon"
					tone={view.action === "start" ? "primary" : "secondary"}
					disabled={busy}
					onClick={() => void perform()}
					aria-busy={busy}
					aria-describedby={statusId}
				>
					{!busy &&
						!uncertain &&
						(view.action === "pause" ||
							view.action === "resume" ||
							view.action === "start") && (
							<Icon name={view.action === "pause" ? "pause" : "play"} />
						)}
					{actionLabel}
				</Button>
			)}
			{(hasFault || view.plan) && (
				<div className="capture-actions">
					{repairs.map(({ source, recovering, retry }) => (
						<Button
							key={source}
							size="compact"
							type="button"
							disabled={recovering}
							onClick={() => void retry()}
						>
							{recovering
								? `${sourceNames[source]}恢复中…`
								: `重试${sourceNames[source]}`}
						</Button>
					))}
					{issues.map((source) => (
						<Button
							key={source}
							size="compact"
							type="button"
							onClick={() => onSettings(source)}
						>
							检查{sourceNames[source]}
						</Button>
					))}
					{view.plan?.check && (
						<Button
							size="compact"
							type="button"
							onClick={() => void onRefresh()}
						>
							重新检查
						</Button>
					)}
					{view.plan && (
						<Button
							size="compact"
							type="button"
							onClick={() => onSettings("schedule")}
						>
							查看计划
						</Button>
					)}
				</div>
			)}
			{(notice || (hasFault && retryError)) && (
				<div className="capture-status-feedback" role="alert">
					{notice || retryError}
				</div>
			)}
		</section>
	);
}
