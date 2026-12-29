import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import type { ServiceState } from "./api";
import { Button, Modal, Switch, TextInput } from "./Controls";
import { LoadBoundary } from "./LoadingState";
import { recyclingStatus } from "./recycling.ts";
import { useSettingMutation } from "./useSettingMutation";

const GIB = 1_073_741_824;
export function AudioStorageSettings({
	state,
	error,
	refresh,
}: {
	state: ServiceState | null;
	error?: string;
	refresh: () => Promise<void>;
}) {
	const [draft, setDraft] = useState<{
		value: string;
		revision?: number;
	} | null>(null);
	const mutation = useSettingMutation(refresh);
	const [locationError, setLocationError] = useState("");
	const [legacy, setLegacy] = useState<{
		bytes: number | null;
		complete: boolean;
	} | null>(null);
	useEffect(() => {
		let active = true;
		void invoke<{ bytes: number | null; complete: boolean } | null>(
			"legacy_audio_storage",
		)
			.then((value) => {
				if (active) setLegacy(value);
			})
			.catch(() => {});
		return () => {
			active = false;
		};
	}, []);
	const storage = state?.storage;
	const lastRecycled = storage?.last_recycled;
	async function openStorage(legacyDirectory: boolean) {
		setLocationError("");
		try {
			await invoke("open_local_diagnostics", { legacyDirectory });
		} catch (cause) {
			setLocationError(String(cause));
		}
	}
	const locked = mutation.busy || mutation.uncertain;
	const close = () => {
		setDraft(null);
		mutation.setError("");
	};
	const save = async () => {
		if (!draft || !state) return;
		const value = Number(draft.value);
		if (!Number.isFinite(value) || value < 0.0625 || value > 1024) {
			mutation.setError("请输入 0.0625 至 1024 GB 的上限");
			return;
		}
		const result = await mutation.submit({
			type: "set_audio_limit",
			limit_bytes: Math.round(value * GIB),
			expected_revision: draft.revision ?? state.revision,
		});
		if (result === "saved") setDraft(null);
		else if (result === "conflict") setDraft({ ...draft, revision: undefined });
	};
	return (
		<>
			<LoadBoundary
				ready={state !== null}
				error={error}
				retry={() => void refresh()}
				label="音频存储上限"
				rows={1}
			>
				<div className="setting-row">
					<div>
						<div className="setting-heading">
							<strong>
								音频存储上限 ·{" "}
								{state && +(state.audio_limit_bytes / GIB).toFixed(4)} GB
							</strong>
							<span className="setting-status" role="status">
								已用 {((state?.audio_used_bytes ?? 0) / GIB).toFixed(2)} GB
								{state?.storage_paused
									? " · 录音已暂停"
									: state?.storage_warning
										? " · 空间即将不足"
										: ""}
							</span>
						</div>
						<p>
							{storage?.system_disk_low
								? storage.disk_space_known
									? "系统盘空间不足。空间稳定恢复后将继续录音。"
									: "暂时无法读取磁盘空间。"
								: storage?.audio_quota_reached
									? recyclingStatus(storage)
									: "音频配额与系统盘空间分别计算。"}
						</p>
					</div>
					<Button
						type="button"
						tone="quiet"
						disabled={!state}
						onClick={() => {
							mutation.setError("");
							setDraft({
								value: String((state?.audio_limit_bytes ?? 0) / GIB),
								revision: state?.revision,
							});
						}}
					>
						修改上限
					</Button>
				</div>
			</LoadBoundary>
			<div className="setting-row">
				<div>
					<strong>循环清理原声</strong>
					<p>
						接近配额时清理最早且已完成处理的原声，保留转写、事件和笔记。关闭后满额将暂停录音并提醒。
					</p>
					{storage?.last_released_ms != null && (
						<p role="status">
							最近确认释放 ·{" "}
							{new Date(storage.last_released_ms).toLocaleString()} ·{" "}
							{((storage.last_released_bytes ?? 0) / 1_048_576).toFixed(2)} MB
						</p>
					)}
					{storage?.recycling_observed_ms != null &&
						storage.audio_quota_reached && (
							<p>
								上次检查 ·{" "}
								{new Date(storage.recycling_observed_ms).toLocaleTimeString()}
							</p>
						)}
					{lastRecycled && (
						<p role="status">
							最近清理 1 块原声 ·{" "}
							{new Date(lastRecycled.started_ms).toLocaleString()} 至{" "}
							{new Date(lastRecycled.ended_ms).toLocaleTimeString()} ·{" "}
							{(lastRecycled.bytes / 1_048_576).toFixed(2)} MB{" "}
							{lastRecycled.physical_deletion_pending ? "待释放" : "已释放"}
						</p>
					)}
				</div>
				<Switch
					label="循环清理原声"
					checked={storage?.recycle_audio ?? false}
					disabled={!storage || locked}
					onChange={() => {
						if (state && storage)
							void mutation.submit({
								type: "set_audio_recycling",
								enabled: !storage.recycle_audio,
								expected_revision: state.revision,
							});
					}}
				/>
			</div>
			<div className="setting-row">
				<div>
					<strong>运行日志</strong>
					<p>查看本机诊断日志，也可以执行 loppi logs 按时间和错误级别检索。</p>
				</div>
				<Button
					type="button"
					tone="quiet"
					onClick={() => void openStorage(false)}
				>
					打开日志目录
				</Button>
			</div>
			{legacy && (
				<div className="setting-row">
					<div>
						<strong>旧版 hear 数据</strong>
						<p>
							{legacy.bytes === null
								? "暂时无法读取大小"
								: `${legacy.complete ? "" : "至少 "}${(legacy.bytes / GIB).toFixed(2)} GB`}
							。归档前请先确认是否仍需要这些历史记录。
						</p>
					</div>
					<Button
						type="button"
						tone="quiet"
						onClick={() => void openStorage(true)}
					>
						查看旧版目录
					</Button>
				</div>
			)}
			{locationError && (
				<p role="alert" className="schedule-error">
					{locationError}
				</p>
			)}
			{!draft && mutation.error && (
				<p role="alert" className="schedule-error">
					{mutation.error}
				</p>
			)}
			{draft && (
				<Modal title="修改音频存储上限" busy={locked} onClose={close}>
					<form
						onSubmit={(event) => {
							event.preventDefault();
							void save();
						}}
					>
						<label>
							音频存储上限（GB）
							<TextInput
								type="number"
								min="0.0625"
								max="1024"
								step="any"
								required
								value={draft.value}
								disabled={locked}
								onChange={(event) => {
									setDraft({ ...draft, value: event.target.value });
									mutation.setError("");
								}}
							/>
						</label>
						<p className="schedule-note">
							范围为 0.0625 至 1024 GB。新上限将用于当前原声留存策略。
						</p>
						{state && Number(draft.value) * GIB <= state.audio_used_bytes && (
							<p className="warning-text">
								新上限不高于当前用量。保存后会按当前留存策略清理原声或暂停录音。
							</p>
						)}
						{mutation.error && (
							<p role="alert" className="schedule-error">
								{mutation.error}
							</p>
						)}
						<div className="modal-actions">
							<Button
								type="button"
								tone="quiet"
								disabled={locked}
								onClick={close}
							>
								取消
							</Button>
							<Button type="submit" tone="primary" disabled={mutation.busy}>
								{mutation.busy
									? "保存中…"
									: mutation.uncertain
										? "确认上次结果"
										: "保存上限"}
							</Button>
						</div>
					</form>
				</Modal>
			)}
		</>
	);
}
