import { useLayoutEffect, useRef, useState } from "react";
import { core, type Source, type TimelineItem, time } from "./api";
import { Button, Icon, IconButton } from "./Controls";
import { onCleanup } from "./detail-drafts";

export type DetailHit = {
	kind: "coarse" | "precise" | "mark" | "note" | "ocr";
	item_id: string;
	source: Source | null;
	started_ms: number;
	ended_ms: number;
};

export type TranscriptHit = DetailHit & {
	text: string;
	owner?: Pick<
		TimelineItem,
		"id" | "manual_range_id" | "started_ms" | "ended_ms" | "sources"
	>;
};

const PAGE_SIZE = 30;

export function TimelineSearch({
	cleanupKey,
	from,
	to,
	select,
}: {
	cleanupKey?: string;
	from: number;
	to: number;
	select: (hit: TranscriptHit) => void;
}) {
	const [draft, setDraft] = useState("");
	const [results, setResults] = useState<TranscriptHit[] | null>(null);
	const [searched, setSearched] = useState("");
	const [more, setMore] = useState(false);
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState("");
	const version = useRef(0);
	const input = useRef<HTMLInputElement>(null);

	function edit(value: string) {
		setDraft(value);
		if (value.trim()) return;
		version.current++;
		setResults(null);
		setBusy(false);
		setError("");
		setMore(false);
	}
	// Preserve what the user is typing, but never reuse hits or an in-flight
	// continuation from the previous material generation.
	// biome-ignore lint/correctness/useExhaustiveDependencies: cleanupKey invalidates ongoing search.
	useLayoutEffect(() => {
		version.current++;
		setResults(null);
		setMore(false);
		setBusy(false);
		setError("");
	}, [cleanupKey]);

	useLayoutEffect(
		() =>
			onCleanup((ranges) => {
				// The index returns whole sentences, including those crossing midnight.
				// Invalidate in-flight reads too, as their endpoints are still unknown.
				const affected = ranges.some(
					(r) =>
						(r.from_ms < to && r.to_ms > from) ||
						results?.some(
							(hit) => hit.started_ms < r.to_ms && hit.ended_ms > r.from_ms,
						),
				);
				if (!affected && !busy) return;
				version.current++;
				setBusy(false);
				if (!affected) return;
				setResults(null);
				setSearched("");
				setMore(false);
				setError("");
			}),
		[from, to, busy, results],
	);

	async function search(query: string, offset: number) {
		const request = ++version.current;
		setBusy(true);
		setError("");
		if (!offset) {
			setSearched(query);
			setResults(null);
			setMore(false);
		}
		try {
			const response = await core<{
				type: "search";
				id: string;
				hits: TranscriptHit[];
			}>({
				type: "search",
				query,
				from_ms: from,
				to_ms: to,
				offset,
				limit: PAGE_SIZE,
			});
			if (version.current === request) {
				setResults((current) =>
					offset ? [...(current ?? []), ...response.hits] : response.hits,
				);
				setMore(response.hits.length === PAGE_SIZE);
			}
		} catch (cause) {
			if (version.current === request) setError(String(cause));
		} finally {
			if (version.current === request) setBusy(false);
		}
	}

	return (
		<search className="transcript-search" aria-label="搜索当天转写">
			<form
				onSubmit={(event) => {
					event.preventDefault();
					input.current?.focus();
					if (draft.trim()) void search(draft.trim(), 0);
				}}
			>
				<IconButton type="submit" label="搜索">
					<Icon name="search" />
				</IconButton>
				<input
					ref={input}
					type="search"
					aria-label="搜索当天转写"
					placeholder="搜索当天转写"
					maxLength={256}
					value={draft}
					onChange={(event) => edit(event.target.value)}
					onKeyDown={(event) => {
						if (
							event.key === "Escape" &&
							draft &&
							!event.nativeEvent.isComposing
						) {
							event.preventDefault();
							edit("");
						}
					}}
				/>
				{draft && (
					<IconButton
						label="清空搜索"
						onClick={() => {
							edit("");
							input.current?.focus();
						}}
					>
						<Icon name="close" />
					</IconButton>
				)}
			</form>
			{(error || busy || results) && (
				<div className="transcript-results">
					{error && <p role="alert">{error}</p>}
					{busy && <p role="status">正在搜索…</p>}
					{results?.length === 0 && <p role="status">未找到相关记录</p>}
					{results && results.length > 0 && (
						<ul>
							{results.map((hit) => (
								<li key={hit.item_id}>
									<button type="button" onClick={() => select(hit)}>
										<time>{time(hit.started_ms)}</time> {hit.text.slice(0, 160)}
									</button>
								</li>
							))}
						</ul>
					)}
					{more && results && (
						<Button
							type="button"
							tone="quiet"
							disabled={busy}
							onClick={() => void search(searched, results.length)}
						>
							更多结果
						</Button>
					)}
				</div>
			)}
		</search>
	);
}
