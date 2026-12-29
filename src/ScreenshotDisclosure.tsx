import type { Ref } from "react";
import { SurfaceButton } from "./Controls";
import type { ScreenshotScope } from "./entry-api";

export type Disclosure =
	| "checking"
	| "error"
	| Exclude<ScreenshotScope, "local">;
export function ScreenshotDisclosure({
	state,
	cancelRef,
	cancel,
	proceed,
}: {
	state: Disclosure;
	cancelRef: Ref<HTMLButtonElement>;
	cancel: () => void;
	proceed: (confirm?: ScreenshotScope) => void;
}) {
	const paused = state === "deepseek_original_paused_v1";
	const checking = state === "checking";
	const failed = state === "error";
	return (
		<div
			className="entry-disclosure"
			role="dialog"
			aria-labelledby="screenshot-heading"
			aria-describedby="screenshot-use"
		>
			<strong id="screenshot-heading" aria-live="polite">
				{checking
					? "正在核对截图设置"
					: failed
						? "无法核对截图设置"
						: paused
							? "截图原图会先排队"
							: "截图原图将发送给 DeepSeek"}
			</strong>
			<p id="screenshot-use">
				{checking
					? "确认去向前不会截图。"
					: failed
						? "尚未截图。请检查本机设置后重试。"
						: paused
							? "恢复后可能发送给 DeepSeek，用于生成摘要、提取文字，可能产生费用。此后截图不再询问。"
							: "本次和之后的截图会用于生成摘要、提取文字，可能产生费用。后续不再询问。"}
			</p>
			<div>
				<SurfaceButton ref={cancelRef} onClick={cancel}>
					取消
				</SurfaceButton>
				{!checking && (
					<SurfaceButton
						className="entry-approve"
						onClick={() => proceed(failed ? undefined : state)}
					>
						{failed ? "重试" : "确认并截图"}
					</SurfaceButton>
				)}
			</div>
		</div>
	);
}

export function screenshotFeedback(response: unknown) {
	const result = response as {
		moment?: { image_state?: string | null };
	} | null;
	const state = result?.moment?.image_state;
	if (state === null) return "截图已保存在本机";
	if (state === "paused") return "已保存 · 等待队列恢复";
	if (state === "pending") return "已保存 · 等待云端处理";
	return "截图已保存";
}
