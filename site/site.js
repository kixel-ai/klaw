const copy = document.querySelector("[data-prompt]");
const feedback = document.querySelector('.actions [role="status"]');
let reset;

function copyFallback(text) {
	const area = document.createElement("textarea");
	area.value = text;
	area.setAttribute("readonly", "");
	area.style.position = "fixed";
	area.style.opacity = "0";
	document.body.append(area);
	try {
		area.select();
		return document.execCommand("copy");
	} catch {
		return false;
	} finally {
		area.remove();
	}
}

copy.addEventListener("click", async () => {
	const text = copy.dataset.prompt;
	let copied = false;
	try {
		await navigator.clipboard.writeText(text);
		copied = true;
	} catch {
		copied = copyFallback(text);
	}
	feedback.textContent = copied
		? "Copied! Paste into your coding agent."
		: "Could not copy automatically. See SKILL.md below.";
	clearTimeout(reset);
	reset = setTimeout(() => feedback.textContent = "", 3000);
});

// The page is complete without this: the CSS draws both finished searches of one example, and `.play`
// animates them where motion is allowed. The live models below take their place once they load.
const search = document.querySelector(".search");
const runs = search.querySelectorAll(".run");
const modes = search.querySelectorAll("[data-show]");

function show(mode) {
	for (const run of runs) run.hidden = run.dataset.run !== mode;
	for (const button of modes) button.setAttribute("aria-pressed", String(button.dataset.show === mode));
	replay();
}

function replay() {
	search.classList.remove("wait");
	for (const run of runs) run.classList.remove("play");
	// Restart the animations by laying out the page without them.
	void search.offsetWidth;
	for (const run of runs) run.classList.add("play");
}

for (const button of modes) button.addEventListener("click", () => show(button.dataset.show));
search.querySelector(".replay").addEventListener("click", replay);
search.querySelector(".fixed .graph").removeAttribute("hidden");
search.querySelector(".controls").hidden = false;
show("broken");

// Hold the first frame until the graph is in view.
search.classList.add("wait");
new IntersectionObserver((entries, observer) => {
	if (!entries.some((entry) => entry.isIntersecting)) return;
	observer.disconnect();
	search.classList.remove("wait");
}, { rootMargin: "0px 0px -40% 0px" }).observe(search);

// ---- The live models ----

const lab = document.querySelector(".lab");
const part = (selector) => lab.querySelector(selector);
const headline = part(".headline");
const proof = part(".proof");

function make(tag, className, ...children) {
	const node = document.createElement(tag);
	node.className = className;
	node.append(...children);
	return node;
}

// The Rust Debug values in klaw.trace.v1, including tuple variants such as Some(Late).
function valueText(value) {
	if (value === undefined) return "∅";
	if (value === null || typeof value !== "object") return JSON.stringify(value);
	if (Array.isArray(value)) return `[${value.map(valueText).join(", ")}]`;
	if ("$raw" in value) return value.$raw;
	const { $type, $rest, $entries, ...fields } = value;
	if ($type === "()" || "0" in fields) {
		const tuple = Object.values(fields).map(valueText);
		const comma = $type === "()" && tuple.length === 1 ? "," : "";
		return `${$type === "()" ? "" : $type}(${tuple.join(", ")}${comma})`;
	}
	const items = Object.entries($entries ?? fields).map(([key, item]) =>
		item === null ? key : `${key}: ${valueText(item)}`
	);
	if ($rest) items.push("..");
	if ($entries) return `{${items.join(", ")}}`;
	return items.length ? `${$type} { ${items.join(", ")} }` : $type;
}

function stepsList(steps, rule) {
	const list = make("ol", "steps");
	list.start = 0;
	list.tabIndex = 0;
	list.setAttribute("aria-label", rule ? "Shortest counterexample" : "Witness trace");
	for (const [index, step] of steps.entries()) {
		const failed = rule && index === steps.length - 1;
		const event = make("div", "event", make("strong", "", step.event ?? "Initial state"));
		for (const output of step.outputs) event.append(make("span", "output", output));
		const details = make("div", "details", event);
		const changes = make("div", "changes");
		for (const { path, before, after } of step.diff) {
			// Tasks are shown by id below, in spawn order.
			if (step.tasks && /^tasks\[\d+\]$/.test(path)) continue;
			changes.append(make("span", "", `${path}: ${valueText(before)} → ${valueText(after)}`));
		}
		if (changes.childElementCount) details.append(changes);
		for (const task of step.tasks ?? []) {
			const old = steps[index - 1]?.tasks?.find(({ id }) => id === task.id);
			if (!failed && old?.state === task.state && old.orphaned === task.orphaned) continue;
			// A parked task can still have a waker in the queue after the last wakeup was lost.
			const stuck = task.orphaned || (failed && rule === "LostWakeup" && task.state === "parked");
			const label = `task ${task.id} ${task.state}${task.orphaned ? " · orphaned" : ""}`;
			details.append(make("span", stuck ? "task stuck" : "task", label));
		}
		if (failed) event.append(make("span", "callout", `${rule} broken`));
		list.append(make("li", failed ? "failed" : "", make("span", "index", step.index), details));
	}
	return list;
}

function message(text) {
	headline.replaceChildren(make("p", "problem", text));
	proof.replaceChildren();
}

function render(trace, unit) {
	if (trace.bound?.kind === "stopped") return message("The search stopped after five seconds without a verdict.");
	if (trace.outcome === "uncovered") return message(`Unreachable goals — ${trace.missing.join(", ")}.`);
	if (trace.outcome !== "passed" && trace.outcome !== "violation") return message("The search exceeded its bounds.");
	const passed = trace.outcome === "passed";
	const title = passed ? "Every rule holds" : `${trace.rule} broken in ${trace.path.stem} steps`;
	const count = `${trace.stats.distinct.toLocaleString()} ${unit}`;
	const time = trace.elapsed_ms || "< 1";
	const badge = make("span", "badge", passed ? "✓" : "×");
	badge.setAttribute("aria-hidden", "true");
	headline.className = `headline ${trace.outcome}`;
	headline.replaceChildren(badge, make("h3", "", title), make("span", "stats", `${count} · ${time} ms`));
	if (!passed) {
		proof.replaceChildren(stepsList(trace.steps, trace.rule));
		return;
	}

	const summary = make("p", "summary", `Checked all ${count} — every order satisfies the rules.`);
	const picker = make("div", "witnesses");
	picker.setAttribute("role", "group");
	picker.setAttribute("aria-label", "Verified reachable");
	const buttons = trace.witnesses.map(({ name, steps }, index) => {
		const button = make("button", "", name);
		button.type = "button";
		button.setAttribute("aria-pressed", String(index === 0));
		button.onclick = () => {
			for (const other of buttons) other.setAttribute("aria-pressed", String(other === button));
			proof.querySelector(".steps").replaceWith(stepsList(steps));
		};
		return button;
	});
	picker.append(make("h4", "", "Verified reachable"), ...buttons);
	proof.replaceChildren(summary, picker, stepsList(trace.witnesses[0].steps));
}

let model;
let variant = "buggy";
let worker;
let request;

function reveal() {
	const { content, dataset } = document.querySelector(`[data-code="${model.id}"]`);
	part(".source span").textContent = `${model.id}.rs`;
	part(".source").href = `https://github.com/kixel-ai/klaw/blob/main/${dataset.file}`;
	const pre = part("pre");
	pre.setAttribute("aria-label", `Rust source for ${model.title}`);
	pre.firstChild.replaceChildren(content.cloneNode(true));
	// Center the marked line without scrolling the page.
	const line = pre.querySelector(".fix");
	pre.scrollTop += line.getBoundingClientRect().top - pre.getBoundingClientRect().top - pre.clientHeight / 2;
}

function choose(next, mode) {
	model = next;
	variant = mode;
	for (const pill of part(".pills").children) pill.setAttribute("aria-pressed", String(pill.value === model.id));
	for (const button of part(".variant").children) {
		button.setAttribute("aria-pressed", String(button.dataset.variant === variant));
	}
	lab.dataset.variant = variant;
	part(".about").textContent = model.about;
	part(".why").textContent = variant === "buggy" ? model.bug : model.fix;
	part(".flag").textContent = `fixed = ${variant === "fixed"}`;
	request = new URLSearchParams({ model: model.id, variant }).toString();
	if (!lab.hidden) {
		reveal();
		headline.textContent = "Checking…";
		proof.replaceChildren();
	}
	if (worker) worker.postMessage(request);
	else connect();
}

function connect() {
	function failed(detail) {
		worker?.terminate();
		worker = null;
		if (!lab.hidden) message(`The search failed. ${detail}`);
	}
	try {
		worker = new Worker("worker.js");
	} catch (error) {
		return failed(error.message);
	}
	worker.onerror = (event) => failed(event.message || "The worker could not start.");
	worker.onmessage = ({ data }) => {
		if (data.error) return failed(data.error);
		if (data.models) {
			if (model) return worker.postMessage(request);
			for (const each of data.models) {
				const pill = make("button", "", each.title);
				pill.type = "button";
				pill.value = each.id;
				pill.onclick = () => choose(each, variant);
				part(".pills").append(pill);
			}
			for (const button of part(".variant").children) button.onclick = () => choose(model, button.dataset.variant);
			return choose(data.models[0], variant);
		}
		// A fast switch can leave an older answer in the message queue.
		if (data.request !== request) return;
		render(data.trace, model.unit);
		if (lab.hidden) {
			document.querySelector(".static").hidden = true;
			lab.hidden = false;
			reveal();
		}
	};
}

if (globalThis.Worker && globalThis.WebAssembly) connect();
