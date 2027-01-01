// Run the bounded models off the page thread. Each request gets one complete trace.
let klaw;
let panic;

const imports = {
	env: {
		klaw_now_ms: () => performance.now(),
		klaw_panic(message, length) {
			// WASM passes i32 values to JavaScript as signed numbers.
			panic = new TextDecoder().decode(new Uint8Array(klaw.memory.buffer, message >>> 0, length >>> 0));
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
	const at = klaw.alloc(bytes.length) >>> 0;
	new Uint8Array(klaw.memory.buffer, at, bytes.length).set(bytes);
	return [at, bytes.length];
}

async function load() {
	const response = await fetch("klaw_playground.wasm");
	if (!response.ok) throw new Error(`klaw_playground.wasm: ${response.status}`);
	// Compiling while it downloads takes a host that names the type.
	const typed = response.headers.get("content-type")?.startsWith("application/wasm");
	if (typed && WebAssembly.instantiateStreaming) return WebAssembly.instantiateStreaming(response, imports);
	return WebAssembly.instantiate(await response.arrayBuffer(), imports);
}

// A panic traps the instance. Never call into it again.
function failed(error) {
	postMessage({ error: panic ?? error.message });
	close();
}

load().then(({ instance }) => {
	klaw = instance.exports;
	onmessage = ({ data: request }) => {
		try {
			const trace = JSON.parse(take(klaw.run_model(...give(request))));
			postMessage({ request, trace });
		} catch (error) {
			failed(error);
		}
	};
	postMessage({ models: JSON.parse(take(klaw.list_models())) });
}).catch(failed);
