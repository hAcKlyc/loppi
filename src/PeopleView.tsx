import {
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { core, type Person, userError, type VoiceSample } from "./api";
import {
	Button,
	Icon,
	IconButton,
	Modal,
	SurfaceButton,
	TabPanel,
	Tabs,
	TextInput,
} from "./Controls";
import { usePlaybackEpoch } from "./DesktopLifecycle";
import { LoadBoundary, LoadingSkeleton } from "./LoadingState";
import { PersonAvatar } from "./PersonAvatar";
import { SamplePlayback, sampleParts } from "./sample-playback";
import { VocabularyView } from "./VocabularyView";
import "./vocabulary.css";

type Mutation = (
	request: { type: string; [key: string]: unknown },
	success: string,
) => Promise<boolean>;
type PeopleViewProps = {
	onPeopleActive?: (active: boolean) => void;
	people: Person[];
	ready?: boolean;
	loadError?: string;
	onRetry?: () => void;
	busy: boolean;
	onMutate: Mutation;
};

export function PeopleView(props: PeopleViewProps) {
	const [tab, setTab] = useState<"people" | "vocabulary">("people");
	const onPeopleActive = props.onPeopleActive;
	useEffect(() => {
		if (tab !== "people") return;
		onPeopleActive?.(true);
		return () => onPeopleActive?.(false);
	}, [tab, onPeopleActive]);
	return (
		<section className="page-container people-page">
			<header className="library-heading" data-tauri-drag-region>
				<h1 className="library-page-title">
					{tab === "people" ? "人物库" : "词库"}
				</h1>
				<Tabs
					id="library"
					label="人物与词库"
					value={tab}
					items={[
						{ value: "people", label: "人物库" },
						{ value: "vocabulary", label: "词库" },
					]}
					onChange={setTab}
					disabled={props.busy}
					className="library-tabs"
				/>
			</header>
			<TabPanel tabsId="library" value="people" selected={tab}>
				{tab === "people" && <PeopleContent {...props} />}
			</TabPanel>
			<TabPanel tabsId="library" value="vocabulary" selected={tab}>
				{tab === "vocabulary" && <VocabularyView />}
			</TabPanel>
		</section>
	);
}

function SampleCount({ person }: { person: Person }) {
	return (
		<span className="person-sample-count">
			{(person.enrollment_pending || person.sample_count > 0) && (
				<Icon name="voice" />
			)}
			{person.enrollment_pending
				? "正在学习声纹"
				: person.sample_count
					? `${person.sample_count} 个声纹样例`
					: "待补充声纹"}
		</span>
	);
}

type RenameDraft = { id: string; name: string; revision: Person["revision"] };

function PeopleContent({
	people,
	ready = true,
	loadError,
	onRetry,
	busy,
	onMutate,
}: {
	people: Person[];
	ready?: boolean;
	loadError?: string;
	onRetry?: () => void;
	busy: boolean;
	onMutate: Mutation;
}) {
	const [selected, setSelected] = useState<string | null>(null);
	const [creating, setCreating] = useState(false);
	// Directory invalidation may temporarily remove PersonDetail. Keep the
	// user input and the original optimistic revision outside that projection.
	const [draft, setDraft] = useState<RenameDraft | null>(null);
	const person = people.find((p) => p.id === selected);
	return (
		<div className="people-content">
			{person && loadError && (
				<div role="alert" className="detail-load-error">
					<span>{loadError}</span>
					<Button type="button" tone="quiet" onClick={onRetry}>
						重试
					</Button>
				</div>
			)}
			{person ? (
				<PersonDetail
					key={person.id}
					person={person}
					busy={busy}
					onMutate={onMutate}
					draft={draft?.id === person.id ? draft : null}
					setDraft={setDraft}
					onBack={() => {
						setSelected(null);
						setDraft(null);
					}}
				/>
			) : (
				<>
					<div className="people-list-actions">
						{ready && people.length > 0 && (
							<h2>
								全部人物 <span>{people.length}</span>
							</h2>
						)}
						<Button
							type="button"
							tone="primary"
							className="button-with-icon"
							disabled={busy}
							onClick={() => setCreating(true)}
						>
							<Icon name="plus" />
							新建人物
						</Button>
					</div>
					<div className="panel-card people-list">
						<LoadBoundary
							ready={ready}
							error={loadError}
							retry={onRetry}
							label="人物库"
						>
							{!people.length && (
								<div className="list-empty">
									<Icon name="people" />
									<strong>还没有人物</strong>
									可以新建人物，也可以在精转中为说话人命名。
								</div>
							)}
							{people.map((p) => (
								<SurfaceButton
									variant="row"
									className="people-list-row"
									key={p.id}
									onClick={() => {
										setSelected(p.id);
										setDraft(null);
									}}
								>
									<PersonAvatar person={p} />
									<strong title={p.display_name}>{p.display_name}</strong>
									<SampleCount person={p} />
									<Icon name="next" />
								</SurfaceButton>
							))}
						</LoadBoundary>
					</div>
				</>
			)}
			{creating && (
				<CreatePerson
					busy={busy}
					onClose={() => setCreating(false)}
					onMutate={onMutate}
				/>
			)}
		</div>
	);
}

function CreatePerson({
	busy,
	onClose,
	onMutate,
}: {
	busy: boolean;
	onClose: () => void;
	onMutate: Mutation;
}) {
	const [name, setName] = useState("");
	const [error, setError] = useState("");
	const submitting = useRef(false);
	return (
		<Modal title="新建人物" busy={busy} onClose={onClose}>
			<form
				className="person-create"
				onSubmit={async (event) => {
					event.preventDefault();
					if (submitting.current || !name.trim()) return;
					submitting.current = true;
					try {
						if (
							await onMutate(
								{ type: "create_person", display_name: name.trim() },
								"人物已添加",
							)
						)
							onClose();
						else setError("创建未完成，请重试");
					} finally {
						submitting.current = false;
					}
				}}
			>
				<label className="form-field">
					姓名
					<TextInput
						value={name}
						maxLength={80}
						placeholder="输入人物姓名"
						disabled={busy}
						onChange={(e) => {
							setName(e.target.value);
							setError("");
						}}
					/>
				</label>
				{error && (
					<p className="form-error" role="alert">
						{error}
					</p>
				)}
				<div className="modal-actions">
					<SurfaceButton
						variant="text"
						className="text-action"
						disabled={busy}
						onClick={onClose}
					>
						取消
					</SurfaceButton>
					<Button type="submit" tone="primary" disabled={busy || !name.trim()}>
						{busy ? "创建中…" : "创建人物"}
					</Button>
				</div>
			</form>
		</Modal>
	);
}

function describeSamples(samples: VoiceSample[]) {
	const clock = new Intl.DateTimeFormat("zh-CN", {
		hour: "2-digit",
		minute: "2-digit",
		second: "2-digit",
		hourCycle: "h23",
	});
	const calendar = new Intl.DateTimeFormat("zh-CN", {
		year: "numeric",
		month: "2-digit",
		day: "2-digit",
	});
	return samples.map((sample) => {
		const parts = sampleParts(sample);
		return {
			sample,
			clockTime: clock.format(sample.started_ms),
			date: calendar.format(sample.started_ms),
			partCount: parts.length,
			duration: parts.reduce(
				(sum, part) => sum + part.ended_ms - part.started_ms,
				0,
			),
		};
	});
}

function PersonDetail({
	draft,
	setDraft,
	person,
	busy,
	onMutate,
	onBack,
}: {
	person: Person;
	busy: boolean;
	onMutate: Mutation;
	onBack: () => void;
	draft: RenameDraft | null;
	setDraft: (draft: RenameDraft | null) => void;
}) {
	const editing = draft !== null;
	const name = draft?.name ?? person.display_name;
	const deleteRevision = useRef(person.revision);
	const [samples, setSamples] = useState<VoiceSample[] | null>(null);
	// A playback tick changes the progress, not every row's timestamps.
	const rows = useMemo(() => samples && describeSamples(samples), [samples]);
	const [loadError, setLoadError] = useState("");
	const [error, setError] = useState("");
	const [confirm, setConfirm] = useState<"person" | VoiceSample | null>(null);
	const [playing, setPlaying] = useState<string | null>(null);
	const [elapsed, setElapsed] = useState(0);
	const request = useRef(0);
	const currentPerson = useRef(person);
	currentPerson.current = person;
	const submitting = useRef(false);
	const player = useRef<SamplePlayback | null>(null);
	const nameInput = useRef<HTMLInputElement>(null);
	const playbackEpoch = usePlaybackEpoch();
	useLayoutEffect(() => {
		setPlaying(null);
		setElapsed(0);
		if (playbackEpoch === null) return;
		const playback = new SamplePlayback(
			(id, at) => {
				setPlaying(id);
				setElapsed(at);
			},
			(cause) => setError(userError(cause)),
		);
		player.current = playback;
		return () => {
			playback.dispose();
			player.current = null;
		};
	}, [playbackEpoch]);
	const load = useCallback(async () => {
		const token = ++request.current;
		setLoadError("");
		try {
			const result = await core<{
				type: "voice_samples";
				id: string;
				samples: VoiceSample[];
			}>({ type: "voice_samples", person_id: person.id });
			if (
				token !== request.current ||
				currentPerson.current.revision !== person.revision
			)
				return;
			setSamples(result.samples);
			setLoadError("");
		} catch (cause) {
			if (token === request.current) setLoadError(userError(cause));
		}
	}, [person.id, person.revision]);
	useEffect(() => {
		void load();
		return () => {
			request.current++;
		};
	}, [load]);
	useEffect(() => {
		if (
			playing &&
			samples &&
			!samples.some((s) => s.id === playing && s.audio_available !== false)
		)
			player.current?.stop();
	}, [playing, samples]);
	useEffect(() => {
		if (editing) {
			nameInput.current?.focus();
			nameInput.current?.select();
		}
	}, [editing]);
	const rename = async () => {
		if (!draft || submitting.current || !name.trim()) return;
		if (name.trim() === person.display_name) {
			setDraft(null);
			return;
		}
		submitting.current = true;
		setError("");
		try {
			if (
				await onMutate(
					{
						type: "rename_person",
						person_id: person.id,
						display_name: name.trim(),
						expected_revision: draft.revision,
					},
					"姓名已更新",
				)
			)
				setDraft(null);
			else setError("姓名未保存。若资料已更新，请取消并核对后重新编辑。");
		} finally {
			submitting.current = false;
		}
	};
	return (
		<>
			<div
				className="page-heading person-detail-heading"
				data-tauri-drag-region
			>
				<SurfaceButton
					variant="text"
					className="text-action button-with-icon"
					disabled={busy}
					onClick={onBack}
				>
					<Icon name="back" />
					全部人物
				</SurfaceButton>
				<SurfaceButton
					variant="text"
					focusOnPress
					className="text-action destructive button-with-icon"
					disabled={busy}
					onClick={() => {
						deleteRevision.current = person.revision;
						setConfirm("person");
						setError("");
					}}
				>
					<Icon name="delete" />
					删除人物
				</SurfaceButton>
			</div>
			<div className="panel-card person-sheet">
				<div className="person-profile">
					<PersonAvatar person={person} className="profile-avatar" />
					<div className="person-profile-info">
						{editing ? (
							<form
								className="person-name-editor"
								onSubmit={(e) => {
									e.preventDefault();
									void rename();
								}}
							>
								<TextInput
									ref={nameInput}
									aria-label="人物姓名"
									value={name}
									maxLength={80}
									disabled={busy}
									onChange={(e) => setDraft({ ...draft, name: e.target.value })}
									onKeyDown={(e) => {
										if (e.key === "Escape" && !busy) setDraft(null);
									}}
								/>
								<Button
									type="submit"
									tone="quiet"
									disabled={busy || !name.trim()}
								>
									保存
								</Button>
								<SurfaceButton
									variant="text"
									className="text-action"
									disabled={busy}
									onClick={() => setDraft(null)}
								>
									取消
								</SurfaceButton>
							</form>
						) : (
							<SurfaceButton
								className="person-name-button"
								aria-label={`修改${person.display_name}的姓名`}
								disabled={busy}
								onClick={() => {
									setDraft({
										id: person.id,
										name: person.display_name,
										revision: person.revision,
									});
									setError("");
								}}
							>
								<span title={person.display_name}>{person.display_name}</span>
								<Icon name="edit" />
							</SurfaceButton>
						)}
						<h2>
							<SampleCount person={person} />
						</h2>
					</div>
				</div>
				{error && !confirm && (
					<p role="alert" className="form-error">
						{error}
					</p>
				)}
				<div className="voice-sample-list">
					{loadError && (
						<div className="list-empty" role="alert">
							{loadError}
							<SurfaceButton
								variant="text"
								className="text-action"
								onClick={() => void load()}
							>
								重试
							</SurfaceButton>
						</div>
					)}
					{!samples && !loadError && (
						<LoadingSkeleton label="正在加载声纹样例" />
					)}
					{samples?.length === 0 && !loadError && (
						<div className="list-empty">
							<strong>暂无声纹样例</strong>
							在精转中点击说话人，选择「加入声纹样例」。
						</div>
					)}
					{rows?.map(
						({ sample, clockTime, date, partCount, duration }, index) => {
							const active = sample.id === playing;
							return (
								<div
									className={`voice-sample-row${active ? " playing" : ""}`}
									key={sample.id}
								>
									<SurfaceButton
										variant="media"
										className="sample-play-button"
										aria-label={
											active
												? `停止播放样例 ${index + 1}`
												: `播放样例 ${index + 1}`
										}
										title={
											sample.audio_available === false
												? undefined
												: active
													? "停止播放"
													: "播放样例"
										}
										disabled={
											playbackEpoch === null || sample.audio_available === false
										}
										onClick={() => {
											setError("");
											if (active) player.current?.stop();
											else player.current?.start(sample);
										}}
									>
										{active && (
											<svg
												className="sample-progress-ring"
												viewBox="0 0 40 40"
												aria-hidden="true"
											>
												<circle
													cx="20"
													cy="20"
													r="19"
													pathLength="1"
													strokeDasharray="1"
													strokeDashoffset={
														1 - Math.min(1, elapsed / Math.max(1, duration))
													}
												/>
											</svg>
										)}
										<Icon name={active ? "stop" : "play"} />
									</SurfaceButton>
									<div className="sample-description">
										<strong>{clockTime}</strong>
										<span>{date}</span>
									</div>
									<div className="sample-source">
										<Icon
											name={
												sample.source === "system" ? "speaker" : "microphone"
											}
										/>
										{sample.source === "system" ? "电脑声音" : "麦克风"}
										{partCount > 1 ? ` · ${partCount} 个片段` : ""}
									</div>
									<div className="sample-state">
										{sample.audio_available === false && (
											<span className="sample-unavailable">原音不可用</span>
										)}
									</div>
									<span className="sample-progress" aria-live="off">
										{active && `${(elapsed / 1000).toFixed(1)} / `}
										{(duration / 1000).toFixed(1)} 秒
									</span>
									<IconButton
										type="button"
										className="destructive"
										label={`删除样例 ${index + 1}`}
										disabled={busy}
										onClick={() => {
											player.current?.stop();
											setConfirm(sample);
											setError("");
										}}
									>
										<Icon name="delete" />
									</IconButton>
								</div>
							);
						},
					)}
				</div>
			</div>
			{confirm && (
				<Modal
					title={confirm === "person" ? "删除人物？" : "删除声纹样例？"}
					busy={busy}
					onClose={() => setConfirm(null)}
				>
					<p className="person-delete">
						{confirm === "person"
							? `将删除「${person.display_name}」及其声纹样例，历史转录与录音仍保留。`
							: "这份样例将不再用于识别人物，原始录音与转录仍保留。"}
					</p>
					{error && (
						<p role="alert" className="form-error">
							{error}
						</p>
					)}
					<div className="modal-actions">
						<Button
							type="button"
							tone="quiet"
							disabled={busy}
							onClick={() => setConfirm(null)}
						>
							取消
						</Button>
						<Button
							type="button"
							tone="danger"
							disabled={busy}
							onClick={async () => {
								if (submitting.current) return;
								submitting.current = true;
								player.current?.stop();
								try {
									const saved = await onMutate(
										confirm === "person"
											? {
													type: "delete_person",
													person_id: person.id,
													expected_revision: deleteRevision.current,
												}
											: {
													type: "remove_voice_sample",
													sample_id: confirm.id,
													expected_revision: confirm.revision,
												},
										confirm === "person" ? "人物已删除" : "声纹样例已删除",
									);
									if (saved) {
										setConfirm(null);
										if (confirm === "person") onBack();
										else await load();
									} else {
										setError("删除未完成，请取消后重试");
										await load();
									}
								} finally {
									submitting.current = false;
								}
							}}
						>
							{busy ? "删除中…" : "确认删除"}
						</Button>
					</div>
				</Modal>
			)}
		</>
	);
}
