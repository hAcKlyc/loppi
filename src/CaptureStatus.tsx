import { useEffect, useId, useRef, useState } from "react";
import { core, userError } from "./api";
import { Button, Icon } from "./Controls";
import {
	type CaptureStatusAction,
	type CaptureTarget,
	captureStatusView,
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

	// The retry command only wakes the source supervisor. Acknowledgement
	// does not mean audio is flowing. Never issue a resume from this path.
	const state = snapshot?.state;
	const wantsSystem =
		!!state?.enabled_intent &&
		!state.paused_intent &&
		state.system_enabled &&
		!state.storage_paused &&
		!state.system_recording;
	const canRetry = wantsSystem && state?.system_phase === "unavailable";
	const retryId = useRef(0);
	const retrying = useRef(false);
	const [recovery, setRecovery] = useState<
		"requesting" | "accepted" | "timeout" | null
	>(null);
	const [retryError, setRetryError] = useState("");
	useEffect(() => {
		if (!wantsSystem) {
			++retryId.current;
			retrying.current = false;
			setRecovery(null);
			setRetryError("");
		}
	}, [wantsSystem]);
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
			await core({ type: "retry_system_audio" });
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
	const recovering = wantsSystem && !!recovery && recovery !== "timeout";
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
		recovering,
		canRetry,
		retry,
		retryError:
			retryError ||
			(recovery === "timeout" && canRetry
				? "电脑声音仍未恢复，请检查设备和权限"
				: ""),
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
		recovering,
		retry,
		canRetry,
		retryError,
		onSettings,
		onRefresh,
	} = control;
	const statusId = useId();
	const issues = view.issues ?? [];
	const hasFault = issues.length > 0 || recovering;
	if (
		banner &&
		!hasFault &&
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
				aria-atomic="true"
			>
				<strong>{view.label}</strong>
				<span>
					{view.plan?.when ? (
						<>
							下次自动开录 <b>{view.plan.when}</b>
						</>
					) : (
						view.subtitle
					)}
				</span>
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
					{(canRetry || recovering) && (
						<Button
							size="compact"
							type="button"
							disabled={recovering}
							onClick={() => void retry()}
						>
							{recovering ? "电脑声音恢复中…" : "重试电脑声音"}
						</Button>
					)}
					{issues.map((source) => (
						<Button
							key={source}
							size="compact"
							type="button"
							onClick={() => onSettings(source)}
						>
							检查{source === "system" ? "电脑声音" : "麦克风"}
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
