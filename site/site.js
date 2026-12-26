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
const count = (n) => Math.round(n).toLocaleString();
const BUDGET_MS = 5000;
const LOGGED = 6;

/// Make an element with these properties, holding `children`.
function make(tag, props = {}, ...children) {
	const node = Object.assign(document.createElement(tag), props);
	node.append(...children);
	return node;
}

let models = [];
let model = null;
let variant = "buggy";
let worker = null;
let module = null; // The compiled WASM, which the next worker reuses.
let ready = false;
let job = null; // The run in progress, or waiting for a worker.
let shown = null; // The mounted viewer.

/// Replace the worker, ending whatever it runs.
function respawn() {
	worker?.terminate();
	ready = false;
	worker = new Worker("worker.js");
	worker.onmessage = ({ data }) => hear[data.type](data);
	// Its script did not load.
	worker.onerror = (event) => hear.failed({ message: event.message || "the worker did not load" });
	worker.postMessage({ type: "load", module });
}

const hear = {
	ready(data) {
		ready = true;
		module = data.module;
		if (!models.length) {
			models = data.models;
			open();
		} else if (job) send();
	},
	progress(data) {
		job.distinct = data.distinct;
		tell(data);
	},
	done({ trace, elapsedMs }) {
		const { label, budgetMs } = job;
		finish();
		const { distinct, generated, depth } = trace.stats;
		tell({ distinct, generated, depth, elapsedMs });
		say(trace.bound?.kind === "stopped" ? `Stopped after ${budgetMs / 1000} seconds, the most a search may take here.` : "");
		view(trace);
		log(label, trace, elapsedMs);
	},
	failed({ message }) {
		// The example stays where the models never loaded.
		if (!models.length) return worker.terminate();
		const running = job !== null;
		finish();
		view(null);
		say(`klaw stopped: ${message}`, true);
		// A worker that cannot start would fail again, so the next run tries.
		if (running && ready) respawn();
		else {
			worker.terminate();
			worker = null;
		}
	},
};

function send() {
	worker.postMessage({ type: "run", request: job.request, budgetMs: job.budgetMs });
}

/// Run what the controls say, in place of any run in progress.
function start() {
	lab.classList.remove("foreign");
	draw();
	const chosen = [];
	for (const knob of model.knobs) {
		if (applies(knob)) chosen.push([knob, knob.options.find((option) => option.value === knob.value)]);
	}
	const request = new URLSearchParams({ model: model.id, variant });
	for (const [knob, option] of chosen) request.set(knob.id, option.value);
	const settings = chosen.map(([knob, option]) => `${knob.label.toLowerCase()}: ${option.label}`);
	const busy = job !== null;
	job = {
		request: request.toString(),
		label: [model.title, variant, ...settings].join(" · "),
		budgetMs: Math.max(BUDGET_MS, ...chosen.map(([, option]) => option.budget_ms ?? 0)),
		distinct: 0,
	};
	lab.classList.add("running");
	part(".go").textContent = "Stop";
	part(".unit").textContent = `Distinct ${model.unit}`;
	part(".rate").textContent = `${model.unit}/sec`;
	say("Searching…");
	if (busy || !worker) respawn();
	else if (ready) send();
}

function finish() {
	job = null;
	lab.classList.remove("running");
	part(".go").textContent = "Run";
}

function stop() {
	const { distinct } = job;
	finish();
	respawn();
	view(null);
	say(`Stopped after ${count(distinct)} ${model.unit}.`);
}

function say(text, bad = false) {
	const status = part(".status");
	status.textContent = text;
	status.classList.toggle("bad", bad);
}

/// Show how far a search is. The last word on a search has no levels of its own.
function tell({ distinct, generated, depth, elapsedMs, levels }) {
	const stats = { distinct, generated, depth, rate: elapsedMs > 0 ? (distinct / elapsedMs) * 1000 : 0 };
	for (const [name, value] of Object.entries(stats)) part(`[data-stat=${name}]`).textContent = count(value);
	if (!levels) return;
	const bars = part(".bars");
	while (bars.children.length > levels.length) bars.lastChild.remove();
	while (bars.children.length < levels.length) bars.append(make("i"));
	const widest = Math.max(...levels);
	levels.forEach((width, i) => {
		bars.children[i].style.setProperty("--height", width / widest);
		bars.children[i].title = `Depth ${i}: ${count(width)}`;
	});
	bars.setAttribute("aria-label", `${count(widest)} ${model.unit} at the widest of ${levels.length} depths`);
}

/// Show a trace, or only the way to load one.
function view(trace) {
	shown?.destroy();
	shown = KlawTrace.mount(part(".viewer"), trace, { opened: foreign });
}

/// The reader opened a trace of their own, which none of the rest is about.
function foreign(_, name) {
	if (job) {
		finish();
		respawn();
	}
	lab.classList.add("foreign");
	say(`Showing ${name}. Run a model to go back.`);
}

function log(label, trace, elapsedMs) {
	const verdict = {
		violation: `${trace.rule} broken`,
		passed: "Every rule holds",
		exceeded: "No verdict: out of bounds",
		uncovered: "A goal was never reached",
	}[trace.outcome];
	const time = elapsedMs < 1 ? "< 1 ms" : elapsedMs < 1000 ? `${Math.round(elapsedMs)} ms` : `${(elapsedMs / 1000).toFixed(2)} s`;
	const cells = [verdict, `${count(trace.stats.distinct)} ${model.unit}`, time];
	const row = make("tr", { className: trace.outcome }, make("th", { scope: "row" }, label));
	row.append(...cells.map((text) => make("td", {}, text)));
	const rows = part(".log tbody");
	rows.prepend(row);
	while (rows.children.length > LOGGED) rows.lastChild.remove();
	part(".log").hidden = false;
}

/// Whether what a setting depends on is chosen.
function applies(knob) {
	return Object.entries(knob.when).every(([id, value]) => model.knobs.find((other) => other.id === id).value === value);
}

/// Bring the controls and the code in line with what is chosen.
function draw() {
	for (const pill of part(".pills").children) pill.setAttribute("aria-pressed", String(pill.value === model.id));
	for (const button of lab.querySelectorAll("[data-variant]")) {
		button.setAttribute("aria-pressed", String(button.dataset.variant === variant));
	}
	for (const [i, knob] of model.knobs.entries()) part(".knobs").children[i].hidden = !applies(knob);
	const shows = model.knobs.map((knob) => knob.options.find((option) => option.value === knob.value).shows).find(Boolean);
	const { code, bug, fix } = shows ?? { ...model, code: model.id };
	part(".code").dataset.variant = variant;
	part(".why").textContent = variant === "buggy" ? bug : fix;
	if (part(".code").dataset.shown !== code) reveal(code);
}

/// Show a part of the source, scrolled to its marked line.
function reveal(code) {
	part(".code").dataset.shown = code;
	const { content, dataset } = document.querySelector(`[data-code="${code}"]`);
	part(".source").textContent = dataset.file;
	part(".source").href = `https://github.com/kixel-ai/klaw/blob/main/${dataset.file}`;
	const pre = part("pre");
	pre.setAttribute("aria-label", `Rust source: ${dataset.file}`);
	pre.firstChild.replaceChildren(content.cloneNode(true));
	// Scroll the code, not the page.
	const fix = pre.querySelector(".fix");
	pre.scrollTop += fix.getBoundingClientRect().top - pre.getBoundingClientRect().top - pre.clientHeight / 2;
}

function choose(next) {
	model = next;
	part(".about").textContent = model.about;
	part(".knobs").replaceChildren(
		...model.knobs.map((knob) => {
			const options = knob.options.map(({ label, value }) => make("option", { value, selected: value === knob.value }, label));
			const change = (event) => {
				knob.value = event.target.value;
				start();
			};
			return make("label", {}, make("span", {}, knob.label), make("select", { onchange: change }, ...options));
		}),
	);
	start();
}

/// Put the live models in place of the example, now that they run.
function open() {
	for (const each of models) for (const knob of each.knobs) knob.value = knob.options[0].value;
	part(".pills").append(
		...models.map((each) => make("button", { type: "button", value: each.id, onclick: () => choose(each) }, each.title)),
	);
	for (const button of lab.querySelectorAll("[data-variant]")) {
		button.addEventListener("click", () => {
			variant = button.dataset.variant;
			start();
		});
	}
	part(".go").addEventListener("click", () => (job ? stop() : start()));
	document.querySelector(".static").hidden = true;
	lab.hidden = false;
	choose(models[0]);
}

if (globalThis.Worker && globalThis.WebAssembly) respawn();
