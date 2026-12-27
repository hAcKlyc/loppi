import React from "react";
import { createRoot } from "react-dom/client";
import { core } from "../src/api";
import { QueueIntents } from "../src/cloud-queue";
import { QueueView } from "../src/WorkspaceViews";
import "../src/App.css";
import "../src/analysis.css";

const post = async (value) =>
	JSON.parse(
		await window.webkit.messageHandlers.bench.postMessage(
			JSON.stringify(value),
		),
	);
window.isTauri = true;
window.__TAURI_INTERNALS__ = {
	invoke: async (name, args) => {
		if (name !== "core_request") throw new Error(`unknown invocation ${name}`);
		return post({ request: args.request, requestId: args.requestId });
	},
};
const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
const fail = (err) => post({ failure: String(err) });
const intent = new QueueIntents();
let last, refresh;
function Harness() {
	const [queues, setQueues] = React.useState(window.fixture.queues);
	const [busy, setBusy] = React.useState(false);
	refresh = setQueues;
	async function mutate(req) {
		try {
			setBusy(true);
			const res = await intent.set(core, req);
			if (
				!res ||
				res.find((x) => x.provider === req.provider).paused !== req.paused
			)
				throw new Error("intent mismatch");
			last = req;
			setQueues((prev) => intent.merge(prev, res));
		} catch (e) {
			fail(e);
		} finally {
			setBusy(false);
		}
	}
	return (
		<QueueView
			queues={queues}
			tasks={[]}
			reviews={[]}
			busy={busy}
			onMutate={mutate}
			onRefresh={async () => {}}
			onSettings={() => {}}
		/>
	);
}
async function main() {
	const root = createRoot(document.getElementById("root"));
	root.render(<Harness />);
	const samples = {
		llm_pause: [],
		llm_resume: [],
		asr_pause: [],
		asr_resume: [],
	};
	const cards = () =>
		Array.from(document.querySelectorAll(".queue-grid .recognition-card"));
	const mount = performance.now();
	while (cards().length !== 2) {
		if (performance.now() - mount > 5000)
			throw new Error("queue failed to mount");
		await frame();
	}
	await frame();
	document
		.querySelector(".queue-grid")
		.scrollIntoView({ block: "center", behavior: "instant" });
	await frame();
	for (let i = 0; i < window.fixture.n + 5; i++) {
		if (i && ["401", "402"].includes(window.fixture.mode)) {
			refresh(await post({ repeat: true }));
			await frame();
			await frame();
		}
		for (const paused of [true, false])
			for (const idx of i % 2 === 0 ? [0, 1] : [1, 0]) {
				const provider = ["llm", "asr"][idx];
				const card = cards()[idx];
				const button = card.querySelector("button[role=switch]");
				if (
					!button ||
					button.disabled ||
					button.getAttribute("aria-checked") !== String(paused)
				)
					throw new Error("initial switch mismatch");
				if (
					paused &&
					["401", "402"].includes(window.fixture.mode) &&
					!card.querySelector(".queue-blocked button")
				)
					throw new Error("missing separate account retry");
				last = null;
				const t = performance.now();
				button.click();
				while (true) {
					await frame();
					if (performance.now() - t > 5000)
						throw new Error("not visible within 5s");
					if (
						button.disabled ||
						button.getAttribute("aria-checked") !== String(!paused)
					)
						continue;
					const notification = Array.from(
						card.querySelectorAll("p[role=status]"),
					).find((x) => x.textContent.includes("新请求已暂停"));
					if (!!notification !== paused) continue;
					if (
						paused &&
						notification.textContent.includes("仍有 1 项处理中") !==
							["silent", "stream"].includes(window.fixture.mode)
					)
						throw new Error("wrong in-flight count");
					if (paused && card.querySelector(".queue-blocked button"))
						throw new Error("retry visible while paused");
					if (
						last.provider !== provider ||
						last.paused !== paused ||
						last.expected_revision !== 2 * i + Number(!paused)
					)
						throw new Error("wrong request");
					for (const el of [button, ...(paused ? [notification] : [])]) {
						const r = el.getBoundingClientRect();
						if (
							r.top < 0 ||
							r.bottom > innerHeight ||
							r.left < 0 ||
							r.right > innerWidth ||
							r.height <= 0 ||
							r.width <= 0
						)
							throw new Error(`not in view ${provider}`);
					}
					// Allow a frame to paint the validated state.
					await frame();
					samples[provider + (paused ? "_pause" : "_resume")].push(
						performance.now() - t,
					);
					break;
				}
			}
	}
	await post({ samples });
}
main().catch(fail);
