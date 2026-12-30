import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
	createContext,
	type ReactNode,
	useContext,
	useEffect,
	useState,
} from "react";
import { Button, Dialog } from "./Controls";

type View = {
	sequence: number;
	observation_floor?: number | null;
	playback_epoch?: number;
	phase:
		| "running"
		| "connecting"
		| "disconnected"
		| "stopping"
		| "unconfirmed"
		| "checking"
		| "continuing"
		| "finished"
		| "updating";
	message: string;
};

const current: View = { phase: "running", sequence: -1, message: "" };
const Lifecycle = createContext(current);

export function useDesktopLifecycle() {
	return useContext(Lifecycle);
}

export function useReadsSuspended() {
	const { phase } = useDesktopLifecycle();
	return (
		phase !== "running" && phase !== "connecting" && phase !== "disconnected"
	);
}

// The native context is destroyed during exit/update even if the UI sees
// only the final running phase. A plain reconnect keeps the existing player.
export function usePlaybackEpoch() {
	const { playback_epoch = 0 } = useDesktopLifecycle();
	return useReadsSuspended() ? null : playback_epoch;
}

export function DesktopLifecycle({ children }: { children?: ReactNode }) {
	const [view, setView] = useState<View>(current);
	useEffect(() => {
		if (!isTauri()) return;
		let live = true;
		const accept = (next: View) => {
			if (live && next?.phase)
				setView((old) => (old.sequence >= next.sequence ? old : next));
		};
		const ready = listen<View>("loppi-lifecycle", (e) => accept(e.payload));
		void ready
			.then(() => invoke<View>("desktop_lifecycle"))
			.then(accept)
			.catch(() => {});
		return () => {
			live = false;
			void ready.then((stop) => stop()).catch(() => {});
		};
	}, []);
	return (
		<Lifecycle.Provider value={view}>
			{children}
			<Notice view={view} />
		</Lifecycle.Provider>
	);
}

function Notice({ view }: { view: View }) {
	const [error, setError] = useState("");
	function act(action: string) {
		setError("");
		void invoke("lifecycle_action", { action }).catch(() =>
			setError("操作未完成，请稍后再试"),
		);
	}
	// An initial handshake is normal. Only an actual failure warrants a notice.
	if (["running", "connecting", "finished", "updating"].includes(view.phase))
		return null;
	if (view.phase === "disconnected") {
		return (
			<aside className="connection-status" aria-live="polite">
				<span>
					{error ||
						(view.message.includes("版本")
							? "后台版本不匹配，请打开已安装的最新版本"
							: "后台暂时离线，正在尝试恢复")}
				</span>
				<Button tone="secondary" onClick={() => act("retry")}>
					重新连接
				</Button>
			</aside>
		);
	}
	return (
		<Dialog
			className="modal app-dialog"
			labelledBy="exit-state"
			closeDisabled
			onClose={() => {}}
		>
			<div className="modal-title">
				<h2 id="exit-state" data-dialog-title tabIndex={-1}>
					{view.phase === "stopping" ? "正在退出 loppi" : "后台退出尚未确认"}
				</h2>
			</div>
			<p role="status">
				{view.phase === "checking"
					? "正在核查后台状态…"
					: view.phase === "continuing"
						? "正在恢复连接…"
						: view.message || "正在等待进行中的任务结束并保存数据。"}
			</p>
			{error && (
				<p role="alert" className="form-error">
					{error}
				</p>
			)}
			{view.phase === "unconfirmed" && (
				<div className="modal-actions">
					<Button tone="secondary" onClick={() => act("check")}>
						核查状态
					</Button>
					<Button tone="secondary" onClick={() => act("continue")}>
						继续使用
					</Button>
					<Button tone="primary" onClick={() => act("quit")}>
						重试退出
					</Button>
				</div>
			)}
		</Dialog>
	);
}
