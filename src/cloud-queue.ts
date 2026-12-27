import type { CloudProvider, CloudQueue, CoreRequest } from "./api.ts";

type QueueResponse = { type: "cloud_status"; id: string; queues: CloudQueue[] };
type Send = (request: CoreRequest, id?: string) => Promise<QueueResponse>;
type Intent = { request: CoreRequest; id: string };

// Retain only the boolean intent, expected revision and operation identity.
// Transport uncertainty never becomes a toggle. App-level polling resolves
// the original ID even after navigating away from the queue page.
export class QueueIntents {
	private pending = new Map<CloudProvider, Intent>();
	private checking = new Set<CloudProvider>();

	async set(send: Send, request: CoreRequest) {
		const provider = request.provider as CloudProvider;
		if (!this.pending.has(provider)) {
			this.pending.set(provider, { request, id: crypto.randomUUID() });
		}
		return this.check(send, provider);
	}

	private async check(send: Send, provider: CloudProvider) {
		const intent = this.pending.get(provider);
		if (!intent || this.checking.has(provider)) return;
		this.checking.add(provider);
		try {
			const result = await send(intent.request, intent.id);
			this.pending.delete(provider);
			return result.queues;
		} catch (error) {
			const message = error instanceof Error ? error.message : String(error);
			const code = message.split(":", 1)[0];
			// The write may already have committed. Preserve the same request ID
			// even for older cores reporting the status read failure directly.
			if (
				code === "core_transport" ||
				code === "cloud_pause_unconfirmed" ||
				code === "read_busy" ||
				code === "query_timeout" ||
				code === "query_failed" ||
				code === "db_locked"
			)
				return;
			this.pending.delete(provider);
			if (code === "cloud_revision_conflict")
				return (await send({ type: "cloud_status" })).queues;
			throw error;
		} finally {
			this.checking.delete(provider);
		}
	}

	async read(send: Send) {
		await Promise.all(
			[...this.pending.keys()].map((provider) => this.check(send, provider)),
		);
		return (await send({ type: "cloud_status" })).queues;
	}

	merge(previous: CloudQueue[], incoming: CloudQueue[]) {
		return incoming.map((queue) => {
			const old = previous.find((q) => q.provider === queue.provider);
			const latest =
				old && (old.progress?.revision ?? 0) > (queue.progress?.revision ?? 0)
					? old
					: queue;
			return { ...latest, checking: this.pending.has(queue.provider) };
		});
	}
}

export function queueNote(queue: CloudQueue) {
	if (queue.checking) return "正在核对暂停状态";
	const progress = queue.progress;
	if (!progress) return "";
	const notes: string[] = [];
	if (queue.paused) {
		notes.push(
			progress.in_flight
				? "新请求已暂停，仍有 1 项处理中，可能产生费用"
				: "新请求已暂停",
		);
	}
	if (progress.saving) notes.push("结果等待保存");
	if (
		!queue.paused &&
		!queue.blocked_reason &&
		progress.cooldown_ms > Date.now()
	)
		notes.push("服务限流，稍后自动重试");
	if (progress.oldest_wait_ms !== null) {
		const seconds = Math.floor(progress.oldest_wait_ms / 1000);
		const duration =
			seconds < 60
				? "不足 1 分钟"
				: seconds < 3600
					? `${Math.floor(seconds / 60)} 分钟`
					: `${Math.floor(seconds / 3600)} 小时`;
		notes.push(`可执行 ${progress.ready} 项，最久等待 ${duration}`);
	}
	if (progress.waiting_input)
		notes.push(`${progress.waiting_input} 项等待本地文字或前序整理`);
	if (progress.deferred) notes.push(`${progress.deferred} 项等待查询或重试`);
	return notes.join(" · ");
}
