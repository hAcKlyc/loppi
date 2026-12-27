import type { ServiceState } from "./api";

export function recyclingStatus(
	storage: NonNullable<ServiceState["storage"]>,
): string {
	if (!storage.recycle_audio) return "未开启循环清理，请释放空间或提高上限";
	if (
		storage.recycle_delete_failed ||
		storage.recycling_phase === "delete_failed"
	)
		return storage.recycle_delete_denied
			? "部分原声删除失败，请检查目录权限或提高上限"
			: "部分原声删除失败，将自动重试，空间尚未释放";
	const phase = storage.recycling_phase;
	const status =
		phase === "scanning"
			? "正在查找可清理的原声"
			: phase === "busy"
				? "正在等待媒体操作完成"
				: phase === "ready"
					? "正在清理最早的可用原声"
					: phase === "deleting"
						? "等待文件删除，空间尚未释放"
						: phase === "protected"
							? "旧原声仍受保护，等待处理完成"
							: phase === "unavailable" || storage.can_recycle === false
								? "暂无可清理原声，请检查任务或提高上限"
								: phase === "failed"
									? "检查可清理原声失败，将自动重试"
									: phase === "stale"
										? "清理进度暂时无法确认"
										: "正在核实清理状态";
	return storage.recycling_stalled
		? `${status}。已超过一分钟未释放空间，可检查存储设置`
		: status;
}
