// Runs klaw for site.js, off the page's thread. One search at a time runs to its end here: the page
// ends a longer one by terminating this worker and starting another.
//
// Takes { type: "load", module? } once, then any number of { type: "run", request, budgetMs }.
// Sends { type: "ready", models, module }, then for each run any number of "progress", and "done".
// After "failed", which can come at any time, this worker is of no more use.

const PROGRESS_MS = 1000 / 30;
// The phases of a search, as site/wasm/src/abi.rs numbers them.
const REPLAY = 1;
const DONE = 3;

let klaw;
let run = null;
let panic = null;

const imports = {
	env: {
		klaw_now_ms: () => performance.now(),
		klaw_progress(distinct, generated, depth, phase, levels, length) {
			const now = performance.now();
			if (phase === DONE) run.elapsedMs = now - run.started;
			if (phase === DONE || now - run.told >= PROGRESS_MS) {
				run.told = now;
				postMessage({
					type: "progress",
					distinct: distinct >>> 0,
					generated: generated >>> 0,
					depth: depth >>> 0,
					elapsedMs: now - run.started,
					// Copied, as the view is only good until WASM runs on.
					levels: Array.from(new Uint32Array(klaw.memory.buffer, levels, length)),
				});
			}
			// A replay only rebuilds the trace of a verdict already reached.
			return Number(phase !== REPLAY && phase !== DONE && now - run.started >= run.budgetMs);
		},
		klaw_panic(message, length) {
			panic = new TextDecoder().decode(new Uint8Array(klaw.memory.buffer, message, length));
		},
	},
};

/// Read and free the text WASM returned, its pointer in the high half of a `u64`.
function take(packed) {
	const bits = BigInt.asUintN(64, packed);
	const [at, length] = [Number(bits >> 32n), Number(bits & 0xffffffffn)];
	const text = new TextDecoder().decode(new Uint8Array(klaw.memory.buffer, at, length));
	klaw.dealloc(at, length);
	return text;
}

/// Give WASM a text, which it frees.
function give(text) {
	const bytes = new TextEncoder().encode(text);
	const at = klaw.alloc(bytes.length);
	new Uint8Array(klaw.memory.buffer, at, bytes.length).set(bytes);
	return [at, bytes.length];
}

async function instantiate(module) {
	// One a worker before this compiled.
	if (module) return { module, instance: await WebAssembly.instantiate(module, imports) };
	const response = await fetch("klaw_playground.wasm");
	if (!response.ok) throw new Error(`klaw_playground.wasm: ${response.status}`);
	// Compiling while it downloads takes a host that names the type.
	const typed = response.headers.get("content-type")?.startsWith("application/wasm");
	if (typed && WebAssembly.instantiateStreaming) return WebAssembly.instantiateStreaming(response, imports);
	return WebAssembly.instantiate(await response.arrayBuffer(), imports);
}

const handlers = {
	async load({ module }) {
		const loaded = await instantiate(module);
		klaw = loaded.instance.exports;
		postMessage({ type: "ready", models: JSON.parse(take(klaw.list_models())), module: loaded.module });
	},
	run({ request, budgetMs }) {
		const started = performance.now();
		run = { budgetMs, started, told: started, elapsedMs: 0 };
		const trace = JSON.parse(take(klaw.run_model(...give(request))));
		postMessage({ type: "done", trace, elapsedMs: run.elapsedMs });
	},
};

onmessage = async ({ data }) => {
	try {
		await handlers[data.type](data);
	} catch (error) {
		postMessage({ type: "failed", message: panic ?? error.message });
	}
};
