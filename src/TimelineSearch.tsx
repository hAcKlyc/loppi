import { useRef, useState } from "react";
import { core, type Source, time } from "./api";
import { Button } from "./Controls";

export type TranscriptHit = {
	item_id: string;
	source: Source | null;
	started_ms: number;
	ended_ms: number;
	text: string;
};

const PAGE_SIZE = 30;

export function TimelineSearch({
	from,
	to,
	select,
}: {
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
		<section className="transcript-search" aria-label="搜索当天转写">
			<form
				onSubmit={(event) => {
					event.preventDefault();
					if (draft.trim()) void search(draft.trim(), 0);
				}}
			>
				<input
					type="search"
					aria-label="搜索当天转写"
					placeholder="搜索当天转写"
					maxLength={256}
					value={draft}
					onChange={(event) => {
						setDraft(event.target.value);
						if (!event.target.value.trim()) {
							version.current += 1;
							setResults(null);
							setBusy(false);
							setError("");
						}
					}}
				/>
				<Button type="submit" tone="quiet" disabled={!draft.trim()}>
					搜索
				</Button>
			</form>
			{error && <p role="alert">{error}</p>}
			{busy && <p role="status">正在搜索…</p>}
			{results?.length === 0 && <p role="status">当天没有匹配的记录</p>}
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
		</section>
	);
}
