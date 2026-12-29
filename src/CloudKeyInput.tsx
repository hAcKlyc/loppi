import { useEffect, useId, useRef, useState } from "react";
import { type CloudProvider, userError } from "./api";
import { Button, SurfaceButton, TextInput } from "./Controls";
import { cloudOperation, confirmCloud, saveCloud } from "./setup";

const SAVED_MASK = "••••••••••••";

// Provider and transport messages may echo input. Only show mapped codes.
function validationError(error: unknown) {
	const code = /^([a-z_0-9]+):/.exec(
		error instanceof Error ? error.message : String(error),
	)?.[1];
	const fallback = "验证未通过，请检查密钥或网络后重试";
	if (!code) return fallback;
	const safe = userError(`${code}:`);
	return safe === `${code}:` ? fallback : safe;
}
export function CloudKeyInput({
	provider,
	configured,
	onRefresh,
	onActivity,
	onSaved,
	onDirty,
	onCancel,
	compact = false,
}: {
	provider: CloudProvider;
	configured?: boolean;
	onRefresh: () => Promise<void>;
	onActivity?: (busy: boolean) => void;
	onSaved?: () => void;
	onDirty?: (dirty: boolean) => void;
	onCancel?: () => void;
	compact?: boolean;
}) {
	const [draft, setDraft] = useState<string | null>(null);
	const [saving, setSaving] = useState(false);
	const [error, setError] = useState("");
	const [uncertain, setUncertain] = useState(!!cloudOperation(provider));
	const pending = useRef(false);
	const id = useId();
	const dirty = Boolean(draft?.trim()) && !saving && !uncertain;
	useEffect(() => {
		onDirty?.(dirty);
		return () => onDirty?.(false);
	}, [onDirty, dirty]);
	useEffect(() => {
		onActivity?.(saving || uncertain);
		return () => onActivity?.(false);
	}, [saving, uncertain, onActivity]);
	const confirm = async () => {
		if (pending.current) return;
		pending.current = true;
		setSaving(true);
		let saved = false;
		try {
			const result = await confirmCloud(provider);
			if (result === "saved") {
				setDraft(null);
				setError("");
				setUncertain(false);
				saved = true;
			} else if (result === "pending") setError("验证仍在进行，请稍后再次确认");
			else {
				setUncertain(false);
				setError("上次结果未确认，请核对已保存状态。再次验证可能产生费用");
			}
		} catch (e) {
			setError(
				cloudOperation(provider)
					? "暂时无法核对，请稍后重试"
					: validationError(e),
			);
			setUncertain(!!cloudOperation(provider));
		} finally {
			try {
				await onRefresh();
			} catch {
				setError(
					saved
						? "密钥已保存，状态刷新失败，请关闭后重新读取"
						: "状态刷新失败，请稍后重试",
				);
				saved = false;
			} finally {
				pending.current = false;
				setSaving(false);
				if (saved) onSaved?.();
			}
		}
	};
	const commit = async () => {
		if (draft === null || pending.current || uncertain) return;
		const key = draft.trim();
		if (!key) {
			setDraft(null);
			return;
		}
		if (key.includes("•")) return;
		pending.current = true;
		setSaving(true);
		setError("");
		let saved = false;
		try {
			await saveCloud(provider, key);
			setDraft(null);
			saved = true;
		} catch (e) {
			setUncertain(!!cloudOperation(provider));
			setError(
				cloudOperation(provider)
					? "验证结果待确认，请先查询上次结果"
					: `${validationError(e)}${configured ? " · 原配置仍保留" : ""}`,
			);
		} finally {
			try {
				await onRefresh();
			} catch {
				setError(
					saved
						? "密钥已保存，状态刷新失败，请关闭后重新读取"
						: "状态刷新失败，请稍后重试",
				);
				saved = false;
			} finally {
				pending.current = false;
				setSaving(false);
				if (saved) onSaved?.();
			}
		}
	};
	return (
		<div
			className={`cloud-provider-key${compact ? " cloud-provider-key-compact" : ""}`}
		>
			<label
				htmlFor={id}
				className={compact ? "setup-visually-hidden" : undefined}
			>
				API Key
			</label>
			<div className={compact ? "setup-key-field" : undefined}>
				<TextInput
					id={id}
					aria-label={
						provider === "llm" ? "DeepSeek API Key" : "火山引擎 API Key"
					}
					type="password"
					autoComplete="off"
					spellCheck={false}
					value={draft ?? (configured ? SAVED_MASK : "")}
					disabled={saving || uncertain || configured === undefined}
					aria-invalid={!!error}
					aria-describedby={`${id}-status`}
					placeholder={
						configured === undefined
							? "正在读取配置…"
							: compact
								? "API Key"
								: "输入密钥"
					}
					onFocus={(e) => {
						if (draft === null && configured) e.currentTarget.select();
					}}
					onBlur={() => {
						if (!draft?.trim()) setDraft(null);
					}}
					onChange={(e) => {
						setDraft(e.target.value.replace(/•/g, ""));
						setError("");
					}}
					onKeyDown={(e) => {
						if (e.key === "Enter" && !e.nativeEvent.isComposing)
							e.preventDefault();
						if (e.key === "Escape" && !e.nativeEvent.isComposing) {
							setDraft(null);
							setError("");
						}
					}}
				/>
				{compact && !uncertain && (
					<Button
						type="button"
						tone="secondary"
						size="compact"
						disabled={saving || !draft?.trim() || configured === undefined}
						onClick={() => void commit()}
					>
						{saving
							? "验证中…"
							: error && draft?.trim()
								? "重新验证"
								: "验证并保存"}
					</Button>
				)}
				{uncertain && (
					<Button
						type="button"
						tone="quiet"
						disabled={saving}
						onClick={() => void confirm()}
					>
						{saving ? "核对中…" : "核对上次结果"}
					</Button>
				)}
			</div>
			<div className="cloud-key-result">
				<span
					id={`${id}-status`}
					className={`cloud-key-feedback${error ? " error" : ""}${configured && !dirty && !error && !uncertain ? " is-saved" : ""}`}
					aria-live="polite"
				>
					{saving
						? uncertain
							? "正在核对上次结果…"
							: "正在验证…"
						: error ||
							(uncertain
								? "验证结果待确认"
								: dirty
									? "未保存"
									: configured
										? "已保存 · 选中后输入可替换"
										: compact
											? "未配置"
											: "输入新密钥后，点击验证并保存")}
				</span>
				{compact && configured && dirty && (
					<SurfaceButton
						variant="text"
						className="setup-text-button"
						onClick={() => {
							setDraft(null);
							setError("");
						}}
					>
						放弃更改，使用原配置
					</SurfaceButton>
				)}
			</div>
			{!compact && (
				<div className="modal-actions">
					<Button
						type="button"
						tone="quiet"
						disabled={saving || uncertain}
						onClick={onCancel}
					>
						取消
					</Button>
					{!uncertain && (
						<Button
							type="button"
							tone="primary"
							disabled={saving || !draft?.trim()}
							onClick={() => void commit()}
						>
							{saving ? "正在验证…" : "验证并保存"}
						</Button>
					)}
				</div>
			)}
		</div>
	);
}
