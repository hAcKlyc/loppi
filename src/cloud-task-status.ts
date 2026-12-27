import type { CloudTask } from "./api";

export function taskStatus(task: CloudTask): string {
	const states: Record<string, string> = {
		pending: "等待处理",
		processing: "处理中",
		submitted: "正在找回结果",
		complete: "已完成",
		no_transcript: "无可识别文字",
		failed: "处理失败",
		superseded: "已由新范围替代",
	};
	const retrying =
		(task.state === "pending" || task.state === "submitted") &&
		!!task.error_code;
	if (task.state === "failed" && task.error_code === "paid_retry_exhausted")
		return "处理失败 · 已达到付费重试上限";
	if (
		task.state === "failed" &&
		task.error_code === "asr_submit_account_unverified"
	)
		return "原连接无法核实，已停止自动上传";
	if (retrying && task.error_code === "recovering_result")
		return "正在找回结果";
	const state = retrying ? "将自动重试" : (states[task.state] ?? "状态待确认");
	if ((!retrying && task.state !== "failed") || !task.error_code) return state;
	const reason = task.error_code;
	if (reason === "reorganization_revision_conflict")
		return `${state} · 内容已变化，可重试按最新内容整理`;
	if (reason === "reorganization_input_too_large")
		return `${state} · 相关内容过多，请缩小时间范围后重新提交`;
	if (reason === "no_coarse_text") return `${state} · 这段时间暂无可整理的文字`;
	if (reason === "provider_http_402")
		return `${state} · 云端余额不足，充值并继续云端整理后，符合条件的任务会自动补跑`;
	if (
		task.state === "failed" &&
		(reason === "provider_transport" ||
			reason === "provider_deadline" ||
			reason === "provider_read_failed" ||
			reason === "provider_read_timeout" ||
			reason === "provider_http_429" ||
			reason.startsWith("provider_http_5"))
	)
		return `${state} · 自动重试已停止，请检查网络或服务后手动重试`;
	if (/^(keychain|credential)_read_/.test(reason))
		return `${state} · 无法读取本机安全存储中的密钥，请重新打开 loppi；若仍失败，请在设置中重新保存密钥`;
	if (reason === "credential_missing" || reason === "provider_not_configured")
		return `${state} · 请检查云端配置`;
	if (reason === "audio_unavailable" || reason === "partial_audio")
		return `${state} · 原声不可用`;
	if (reason === "provider_unmapped_timing_audio_coverage")
		return `${state} · 结果未保存，可重试获取`;
	if (
		reason === "provider_unmapped_timing" ||
		reason.startsWith("provider_unmapped_timing_")
	)
		return `${state} · 识别时间与原声不匹配`;
	if (reason === "provider_invalid_timing")
		return `${state} · 识别时间超出录音范围`;
	if (reason.startsWith("provider_invalid_utterance"))
		return `${state} · 识别结果格式异常`;
	if (reason === "invalid_fit_boundary_uncovered_speech")
		return `${state} · 整理结果遗漏了语音片段`;
	if (
		reason === "invalid_fit_boundary" ||
		reason.startsWith("invalid_fit_boundary_")
	)
		return `${state} · 整理结果时间范围异常`;
	if (reason === "provider_status_45000092")
		return `${state} · 云端未找到识别任务，可重试`;
	if (reason.startsWith("provider_http_429"))
		return `${state} · 服务繁忙，请稍后重试`;
	if (reason.startsWith("provider_")) return `${state} · 云端服务异常`;
	return state;
}

// Mirror Core's rejected-result policy; transport/credential failures still
// query the original request and must not be described as a paid rerun.
export function taskNeedsRecognition(task: CloudTask): boolean {
	const error = task.error_code ?? "";
	return (
		task.provider === "asr" &&
		task.state === "failed" &&
		error !== "provider_unmapped_timing_audio_coverage" &&
		(error === "provider_unmapped_timing" ||
			error.startsWith("provider_unmapped_timing_") ||
			error.startsWith("provider_invalid_utterance_") ||
			[
				"provider_invalid_timing",
				"provider_invalid_utterance",
				"provider_missing_utterances",
			].includes(error))
	);
}
