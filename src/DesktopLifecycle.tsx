import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { Dialog } from "./Controls";

type View = {
	sequence: number;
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

export function DesktopLifecycle() {
	const [view, setView] = useState<View>();
	const [error, setError] = useState("");
	useEffect(() => {
		if (!isTauri()) return;
		let live = true;
		const accept = (next: View) => {
			if (live)
				setView((old) => (old && old.sequence >= next.sequence ? old : next));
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
	function act(action: string) {
		setError("");
		void invoke("lifecycle_action", { action }).catch((e) =>
			setError(String(e)),
		);
	}
	if (!view || ["running", "finished", "updating"].includes(view.phase))
		return null;
	if (view.phase === "connecting" || view.phase === "disconnected") {
		return (
			<aside className="connection-status" aria-live="polite">
				<span>
					{view.phase === "connecting"
						? "正在连接后台…"
						: view.message || "后台连接已断开"}
				</span>
				{view.phase === "disconnected" && (
					<button
						type="button"
						className="secondary-button"
						onClick={() => act("retry")}
					>
						重新连接
					</button>
				)}
				{error && <span>{error}</span>}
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
			{error && <p role="alert">{error}</p>}
			{view.phase === "unconfirmed" && (
				<div className="modal-actions">
					<button
						type="button"
						className="secondary-button"
						onClick={() => act("check")}
					>
						核查状态
					</button>
					<button
						type="button"
						className="secondary-button"
						onClick={() => act("continue")}
					>
						继续使用
					</button>
					<button
						type="button"
						className="primary-button"
						onClick={() => act("quit")}
					>
						重试退出
					</button>
				</div>
			)}
		</Dialog>
	);
}
