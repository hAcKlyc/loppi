import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";
import { core, dayBounds, type TimelineItem } from "./api";
import { Button, Modal, SurfaceButton, TextArea } from "./Controls";
import { useReadsSuspended } from "./DesktopLifecycle";
import {
	contains,
	type DetailDraft,
	draftHidden,
	forgetDraft,
	getDrafts,
	intersectsCleanup,
	isCurrent,
	onCleanup,
	sameSource,
	useDrafts,
	verifyDrafts,
} from "./detail-drafts";

export function useDraftControls() {
	const suspended = useReadsSuspended();
	const [mode, setMode] = useState<"list" | "restart" | "quit" | null>(null);
	useEffect(() => {
		if (!isTauri()) return;
		const remove = listen("loppi-quit-request", () => {
			if (getDrafts().length) setMode("quit");
			else void invoke("quit_after_drafts");
		});
		return () => {
			void remove.then((unlisten) => unlisten());
		};
	}, []);
	useEffect(() => {
		if (!isTauri() || suspended) return;
		const refresh = () => {
			void verifyDrafts(true);
		};
		refresh();
		window.addEventListener("focus", refresh);
		const timer = window.setInterval(() => {
			if (document.visibilityState === "visible") refresh();
		}, 5000);
		return () => {
			window.removeEventListener("focus", refresh);
			window.clearInterval(timer);
		};
	}, [suspended]);
	return { mode, setMode };
}

export function DraftDialogs({
	control,
	open,
	install,
}: {
	control: ReturnType<typeof useDraftControls>;
	open: (draft: DetailDraft, item: TimelineItem) => void;
	install: () => Promise<void>;
}) {
	const drafts = useDrafts();
	const { mode, setMode } = control;
	const back = useRef<HTMLButtonElement>(null);
	const [checking, setChecking] = useState(false);
	const [error, setError] = useState("");
	const [orphan, setOrphan] = useState<DetailDraft>();
	const epoch = useRef(0);
	function close() {
		epoch.current++;
		setChecking(false);
		setError("");
		setOrphan(undefined);
		setMode(null);
	}
	async function locate(d: DetailDraft) {
		const key = ++epoch.current;
		let removed = false;
		const unsubscribe = onCleanup((ranges) => {
			removed ||= intersectsCleanup(d.item, ranges);
		});
		setChecking(true);
		setError("");
		try {
			const [from_ms, to_ms] = dayBounds(new Date(d.at));
			const { items } = await core<{
				type: "timeline";
				id: string;
				items: TimelineItem[];
			}>({ type: "timeline", from_ms, to_ms });
			if (
				!(await verifyDrafts()) ||
				removed ||
				key !== epoch.current ||
				!isCurrent(d)
			)
				return;
			const source = d.sentence?.source ?? d.item.sources;
			const atTime = items.filter(
				(i) => contains(i, d.at) && sameSource(source, i.sources),
			);
			const item =
				atTime.find(
					(i) =>
						(!!i.id && i.id === d.item.id) ||
						(!!i.manual_range_id &&
							i.manual_range_id === d.item.manual_range_id),
				) ??
				atTime.find((i) => i.sources === source) ??
				atTime[0];
			if (!item) {
				setOrphan(d);
				return;
			}
			close();
			open(d, item);
		} catch {
			if (key === epoch.current) setError("暂时无法定位原记录，请重试");
		} finally {
			unsubscribe();
			if (key === epoch.current) setChecking(false);
		}
	}
	if (!mode) return null;
	if (mode !== "list") {
		const restart = mode === "restart";
		return (
			<Modal
				title={
					drafts.length
						? `还有 ${drafts.length} 份草稿，${restart ? "重启" : "退出"}将丢失`
						: "已无未保存的草稿"
				}
				initialFocusRef={back}
				onClose={close}
				description={
					drafts.some((d) => d.submission)
						? "退出不会撤回已提交的保存请求"
						: undefined
				}
			>
				<div className="modal-actions">
					<Button
						ref={back}
						tone="primary"
						onClick={() => {
							close();
							if (drafts.length) setMode("list");
						}}
					>
						返回处理
					</Button>
					<Button
						tone="quiet"
						onClick={() => {
							close();
							if (restart) void install();
							else void invoke("quit_after_drafts");
						}}
					>
						{drafts.length ? "放弃并" : ""}
						{restart ? "重启" : "退出"}
					</Button>
				</div>
			</Modal>
		);
	}
	if (orphan && isCurrent(orphan))
		return (
			<Modal
				title="原记录已变化"
				description="没有找到原时刻的记录。可复制草稿后重新核对。"
				onClose={close}
			>
				<TextArea
					className="lost-draft"
					readOnly
					aria-label="保留的草稿"
					value={orphan.value}
				/>
				<div className="modal-actions">
					<Button
						tone="quiet"
						onClick={() => {
							forgetDraft(orphan);
							close();
						}}
					>
						放弃修改
					</Button>
					<Button tone="primary" onClick={() => setOrphan(undefined)}>
						返回草稿
					</Button>
				</div>
			</Modal>
		);
	return (
		<Modal
			title={`草稿 ${drafts.length}`}
			description="仅在本次运行期间保留"
			onClose={close}
			feedback={error || (checking ? "正在定位…" : undefined)}
		>
			<div className="draft-list">
				{!drafts.length && <p>暂无草稿</p>}
				{drafts.map((d) =>
					draftHidden(d) ? (
						<div className="draft-status" key={d.key}>
							正在核对清理结果
						</div>
					) : (
						<SurfaceButton
							variant="row"
							className="draft-link"
							key={d.key}
							disabled={checking}
							onClick={() => void locate(d)}
						>
							<strong>{d.item.title || "未整理素材"}</strong>
							<span>
								{new Date(d.at).toLocaleString("zh-CN", { hour12: false })} ·{" "}
								{d.sentence ? "文字修正" : "笔记"}
								{d.submission ? " · 保存结果待确认" : ""}
							</span>
						</SurfaceButton>
					),
				)}
			</div>
		</Modal>
	);
}
