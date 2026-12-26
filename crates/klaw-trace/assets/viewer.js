// The klaw.trace.v1 explorer: `KlawTrace.mount(element, trace)`. It needs no build step or other
// file but viewer.css, sends nothing anywhere, and shows a trace's text only as text.
globalThis.KlawTrace = (() => {
	"use strict";

	const FORMAT = "klaw.trace.v1";
	const PLAY_MS = 900;
	const calm = matchMedia("(prefers-reduced-motion: reduce)");

	/// The attributes of a picture this many pixels large, whatever size the page gives an `svg`.
	const sized = (width, height, label) => ({
		fill: "none",
		viewBox: `0 0 ${width} ${height}`,
		style: `width:${width}px;height:${height}px`,
		"aria-label": label,
	});

	/// Append `children`, strings as text, to a new HTML element.
	function el(tag, props = {}, ...children) {
		return fill(document.createElement(tag), props, children);
	}

	function svg(tag, props = {}, ...children) {
		return fill(document.createElementNS("http://www.w3.org/2000/svg", tag), props, children);
	}

	function fill(node, props, children) {
		for (const [name, value] of Object.entries(props)) {
			if (name.startsWith("on")) node.addEventListener(name.slice(2), value);
			else if (value === true) node.setAttribute(name, "");
			else if (value !== false && value != null) node.setAttribute(name, value);
		}
		node.append(...children.flat().filter((child) => child != null && child !== false));
		return node;
	}

	const plural = (n, noun) => `${n} ${noun}${n === 1 ? "" : "s"}`;
	const clip = (text, length) => (text.length > length ? `${text.slice(0, length - 1)}…` : text);

	// ---- Fields: the tree in `state.fields`, as Rust prints it ----

	const isObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
	const isRaw = (value) => isObject(value) && "$raw" in value;
	const isMap = (value) => isObject(value) && "$entries" in value;

	/// What `value` holds, as `[name shown, path, value]`, its paths as in a step's `diff`.
	function children(value, path) {
		if (Array.isArray(value)) return value.map((item, i) => [`${i}`, `${path}[${i}]`, item]);
		if (!isObject(value) || isRaw(value)) return [];
		if (isMap(value)) {
			return Object.entries(value.$entries).map(([key, item]) => [key, `${path}[${JSON.stringify(key)}]`, item]);
		}
		return Object.entries(value)
			.filter(([name]) => !name.startsWith("$"))
			.map(([name, item]) => [name, path ? `${path}.${name}` : name, item]);
	}

	/// The text a value was read from.
	function text(value) {
		if (value === null) return "";
		if (typeof value === "string") return JSON.stringify(value);
		if (typeof value !== "object") return String(value);
		if (isRaw(value)) return value.$raw;
		const items = children(value, "");
		if (Array.isArray(value)) return `[${items.map(([, , item]) => text(item)).join(", ")}]`;
		const named = items.map(([name, , item]) => (item === null ? name : `${name}: ${text(item)}`));
		if (isMap(value)) return `{${named.join(", ")}}`;
		const type = value.$type === "()" ? "" : value.$type;
		if (type === "" || "0" in value) {
			const tuple = items.map(([, , item]) => text(item)).join(", ");
			return `${type}(${tuple}${type === "" && items.length === 1 ? "," : ""})`;
		}
		if (value.$rest) named.push("..");
		return named.length ? `${type} { ${named.join(", ")} }` : type;
	}

	/// The brackets shown around a value whose members have their own lines.
	function brackets(value) {
		if (Array.isArray(value)) return ["[", "]"];
		if (isMap(value)) return ["{", "}"];
		const type = value.$type === "()" ? "" : value.$type;
		return type === "" || "0" in value ? [`${type}(`, ")"] : [`${type} {`, value.$rest ? ".. }" : "}"];
	}

	/// A state as nested rows, marking what `changes` say the step changed.
	function tree(fields, changes) {
		const byPath = new Map(changes.map((change) => [change.path, change]));
		const changedIn = (path) =>
			changes.some((change) => change.path.startsWith(path) && ".[".includes(change.path[path.length] ?? "]"));
		// A removed field is in no later state, so show it where it was.
		const removed = new Map();
		for (const change of changes) {
			if (change.op !== "removed") continue;
			const [parent, name] = split(change.path);
			removed.set(parent, [...(removed.get(parent) ?? []), [name, change.before]]);
		}

		function row(name, path, value) {
			const change = byPath.get(path);
			const label = name === "" ? null : el("span", { class: "kt-name" }, value === null ? name : `${name}: `);
			if (change?.op === "changed") {
				return el(
					"div",
					{ class: "kt-field kt-changed" },
					label,
					el("del", {}, text(change.before)),
					el("span", { class: "kt-arrow", "aria-label": "changed to" }, " → "),
					el("ins", {}, text(change.after)),
				);
			}
			if (change?.op === "added") {
				const addedLabel = value === null && name !== "" ? el("span", { class: "kt-name" }, `${name}: `) : label;
				return el("div", { class: "kt-field kt-added" }, addedLabel, el("ins", {}, value === null ? "added" : text(value)));
			}
			const items = children(value, path);
			const gone = removed.get(path) ?? [];
			const whole = text(value);
			const open = path === "" || gone.length || changedIn(path) || whole.length > 72;
			if (!open || !(items.length || gone.length)) {
				return el("div", { class: "kt-field" }, label, value === null ? null : el("span", { class: "kt-value" }, whole));
			}
			const [before, after] = brackets(value);
			return el(
				"div",
				{ class: "kt-field" },
				label,
				el("span", { class: "kt-value" }, before),
				el(
					"div",
					{ class: "kt-nest" },
					items.map((item) => row(...item)),
					gone.map(([name, before]) =>
						el(
							"div",
							{ class: "kt-field kt-removed" },
							el("span", { class: "kt-name" }, `${name}: `),
							el("del", {}, before === null ? "removed" : text(before)),
						),
					),
				),
				el("span", { class: "kt-value" }, after),
			);
		}
		return row("", "", fields);
	}

	/// The path of what holds `path`, and its name there.
	function split(path) {
		if (path.endsWith('"]')) {
			// The key is a JSON string: the first `[` from which the rest is one starts it.
			for (let at = path.indexOf('["'); at >= 0; at = path.indexOf('["', at + 1)) {
				try {
					return [path.slice(0, at), JSON.parse(path.slice(at + 1, -1))];
				} catch {}
			}
		}
		const at = path.search(/\.[^.[\]]*$|\[\d+\]$|^[^.[\]]*$/);
		return [path.slice(0, at), path.slice(at).replace(/[.[\]]/g, "")];
	}

	// ---- Pictures: each returns its element and a function that marks the current step ----

	/// Mark `on` among `nodes`, and scroll the picture, not the page, to it.
	function follow(frame, nodes, on) {
		for (const node of nodes) node.classList.toggle("kt-now", node === on);
		if (!on) return;
		const [outer, inner] = [frame.getBoundingClientRect(), on.getBoundingClientRect()];
		const behavior = calm.matches ? "auto" : "smooth";
		const past = (low, high, min, max) => (low < min ? low - min - 12 : high > max ? high - max + 12 : 0);
		frame.scrollBy({
			left: past(inner.left, inner.right, outer.left, outer.right),
			top: past(inner.top, inner.bottom, outer.top, outer.bottom),
			behavior,
		});
	}

	/// Make a shape act as a button.
	function pressable(label, press) {
		return {
			role: "button",
			tabindex: 0,
			"aria-label": label,
			onclick: press,
			onkeydown(event) {
				if (event.key !== "Enter" && event.key !== " ") return;
				event.preventDefault();
				press();
			},
		};
	}

	/// Messages between actors, down the page.
	function sequence(trace, steps, seek) {
		const actors = trace.actors ?? [];
		if (!actors.length) return [el("p", { class: "kt-empty" }, "There are no actors in this sequence."), () => {}];
		const flows = steps.flatMap((step) => step.flow ?? []);
		const widthOf = (flow) => Math.min(120, flow.label.length * 7.4);
		const loopLabel = Math.max(0, ...flows.filter((flow) => flow.from === flow.to).map(widthOf));
		const droppedLabel = Math.max(0, ...flows.filter((flow) => flow.dropped).map(widthOf));
		const [lane, row, top] = [Math.max(120, 432 / actors.length, loopLabel * 2 + 80, droppedLabel * 2 + 36), 34, 44];
		const x = (actor) => lane * (actors.indexOf(actor) + 0.5);
		const width = lane * actors.length;
		let y = top;
		const groups = steps.slice(1).map((step) => {
			const stepFlows = step.flow ?? [];
			const height = Math.max(stepFlows.length, 1) * row;
			const cycle = step.segment === "cycle" ? " kt-in-cycle" : "";
			const group = svg(
				"g",
				{ class: `kt-hit${cycle}`, ...pressable(`Step ${step.index}: ${step.event}`, () => seek(step.index)) },
				svg("rect", { class: "kt-row", x: 1, y: y + 1, width: width - 2, height: height - 2, rx: 5 }),
				svg("title", {}, `${step.index}: ${step.event}`),
			);
			if (!stepFlows.length) {
				group.append(
					svg("text", { class: "kt-quiet", x: width / 2, y: y + row / 2 + 4 }, clip(`${step.index}: ${step.event}`, width / 7)),
				);
			}
			stepFlows.forEach((flow, i) => {
				const [from, to, at] = [x(flow.from), x(flow.to), y + i * row + 23];
				const own = from === to;
				const side = to < from ? -1 : 1;
				const loop = own ? (from === x(actors.at(-1)) ? -1 : 1) : 0;
				// A lost message stops half way.
				const end = flow.dropped ? (from + to) / 2 : to - side * 2;
				const names = `kt-flow${flow.dropped ? " kt-dropped" : ""}`;
				const line = own
					? `M${from} ${at - 9}c${loop * 26} -16 ${loop * 26} 16 ${loop * 2} 12`
					: `M${from} ${at}H${end}`;
				const tip = own
					? `M${from + loop * 8} ${at - 1}L${from + loop * 2} ${at + 3}L${from + loop * 8} ${at + 7}`
					: `M${end - side * 6} ${at - 4}L${end} ${at}L${end - side * 6} ${at + 4}`;
				const cross = own ? [from + loop * 20, at - 2] : [end, at];
				const labelX = own ? from + loop * 32 : (from + end) / 2;
				const available = own
					? Math.min(lane - 40, loop > 0 ? width - labelX - 8 : labelX - 8)
					: Math.abs(end - from) - 12;
				const label = clip(flow.label, Math.max(1, Math.floor(available / 7.4)));
				group.append(
					svg(
						"g",
						{ class: names },
						svg("path", { d: line }),
						flow.dropped
							? svg("path", { class: "kt-cross", d: `M${cross[0] - 5} ${cross[1] - 5}l10 10m0 -10l-10 10` })
							: svg("path", { d: tip }),
						svg(
							"text",
							own
								? { class: loop > 0 ? "kt-start" : "kt-end", x: labelX, y: at }
								: { x: labelX, y: at - 7 },
							label,
						),
					),
				);
			});
			y += height;
			return group;
		});
		const picture = svg(
			"svg",
			sized(width, y + 8, "Messages between actors"),
			actors.map((actor) =>
				svg(
					"g",
					{ class: "kt-lane" },
					svg("path", { d: `M${x(actor)} ${top - 8}V${y + 8}` }),
					svg("rect", { x: x(actor) - lane / 2 + 6, y: 6, width: lane - 12, height: 26, rx: 6 }),
					svg("text", { x: x(actor), y: 23 }, clip(actor, lane / 8)),
					svg("title", {}, actor),
				),
			),
			groups,
		);
		const frame = el("div", { class: "kt-frame" }, picture);
		return [frame, (index) => follow(frame, groups, groups[index - 1])];
	}

	const GLYPH = { ready: "R", parked: "P", done: "✓", cancelled: "×" };

	/// What each task is doing, across the page.
	function timeline(steps, seek) {
		const roles = new Map(steps.flatMap((step) => step.tasks ?? []).map((task) => [task.id, task.role]));
		const ids = [...roles.keys()].sort((a, b) => a - b);
		const labels = ids.map((id) => `task ${id}${roles.get(id) === "background" ? " (bg)" : ""}`);
		const left = Math.max(92, 8 + Math.max(0, ...labels.map((label) => label.length * 7.2)));
		const [cell, row, top] = [34, 34, 26];
		const count = ids.length;
		const [width, height] = [left + steps.length * cell + 6, top + count * row + 6];
		const columns = steps.map((step, i) => {
			const x = left + i * cell;
			return svg(
				"g",
				{ class: "kt-hit", ...pressable(`Step ${i}: ${step.event ?? "start"}`, () => seek(i)) },
				svg("rect", { class: "kt-row", x, y: 2, width: cell, height: height - 4, rx: 5 }),
				svg("text", { class: step.segment === "cycle" ? "kt-in-cycle" : "", x: x + cell / 2, y: 18 }, `${i}`),
				svg("title", {}, `${i}: ${step.event ?? "start"}`),
				(step.tasks ?? []).map((task) => {
					const y = top + ids.indexOf(task.id) * row;
					const state = task.orphaned ? "orphaned" : task.state;
					return svg(
						"g",
						{ class: `kt-task kt-${state}` },
						svg("title", {}, `task ${task.id}: ${task.orphaned ? "parked, and nothing can wake it" : task.state}`),
						svg("rect", { x: x + 3, y: y + 4, width: cell - 6, height: row - 8, rx: 5 }),
						svg("text", { x: x + cell / 2, y: y + row / 2 + 4 }, task.orphaned ? "!" : GLYPH[task.state]),
					);
				}),
			);
		});
		const picture = svg(
			"svg",
			sized(width, height, "What each task is doing"),
			columns,
			ids.map((id, i) =>
				svg(
					"text",
					{ class: "kt-task-name", x: 4, y: top + i * row + row / 2 + 4 },
					`task ${id}${roles.get(id) === "background" ? " (bg)" : ""}`,
				),
			),
		);
		const frame = el("div", { class: "kt-frame" }, picture);
		const key = [
			["ready", "ready"],
			["parked", "parked"],
			["done", "done"],
			["cancelled", "cancelled"],
			["orphaned", "never woken"],
		].map(([state, name]) =>
			el("span", {}, el("b", { class: `kt-key kt-${state}`, "aria-hidden": "true" }, GLYPH[state] ?? "!"), name),
		);
		return [el("div", {}, frame, el("p", { class: "kt-legend" }, key)), (index) => follow(frame, columns, columns[index])];
	}

	/// The searched states a level at a time, with the path of `steps`, if any, through them.
	function graph(trace, steps, main, seek) {
		const { nodes, edges } = trace.graph;
		if (!nodes.length) return [el("p", { class: "kt-empty" }, "There are no states in this graph."), () => {}];
		// Only the main path is given. A witness's states are found by walking its events.
		const byText = new Map(nodes.map((node, i) => [node.debug, i]));
		const witnessPath = () => {
			const path = [0];
			for (let i = 1; i < steps.length; i++) {
				const from = path[i - 1];
				const event = steps[i].event;
				const choices = edges.filter((edge) => edge.from === from && edge.event === event);
				const debug = steps[i].state?.debug;
				const byDebug = choices.find((edge) => nodes[edge.to].debug === debug);
				const to = byDebug?.to ?? (choices.length === 1 ? choices[0].to : byText.get(debug) ?? -1);
				path.push(to);
			}
			return path;
		};
		const path = main ? trace.graph.path : steps.length ? witnessPath() : [];
		const entry = trace.path.cycle_entry_step;
		const levels = [];
		nodes.forEach((node, i) => {
			levels[node.depth] ??= [];
			levels[node.depth].push(i);
		});
		const above = nodes.map(() => []);
		for (const { from, to } of edges) if (nodes[from].depth < nodes[to].depth) above[to].push(from);
		const wide = Math.max(1, ...Array.from(levels, (level) => level?.length ?? 0));
		const [gap, rise, r] = [Math.max(40, Math.min(110, 420 / wide)), 74, 12];
		const width = Math.max(300, wide * gap + 40);
		const x = [];
		const y = nodes.map((node) => 26 + node.depth * rise);
		for (const level of levels) {
			// Under its parents, which keeps edges from crossing.
			const middle = (i) => above[i].reduce((sum, from) => sum + (x[from] ?? 0), 0) / (above[i].length || 1);
			const order = (level ?? []).map((i) => [middle(i), i]).sort(([a], [b]) => a - b);
			order.forEach(([, i], column) => {
				x[i] = width / 2 + (column - (order.length - 1) / 2) * gap;
			});
		}

		/// The curve of an edge, and where its label goes.
		function route(from, to, rank, count, hasReverse) {
			const offset = (rank - (count - 1) / 2) * 18;
			const fan = hasReverse && y[to] > y[from] ? rank * 18 : offset;
			if (from === to) {
				const loop = rank * 18;
				const size = 26 + loop;
				const lift = 16 + loop * 0.7;
				return [
					`M${x[from] + 8} ${y[from] - 9}c${size} -${lift} ${size} ${lift + 18} 2 19`,
					x[from] + 30 + loop,
					y[from] + 4 + rank * 14,
					"kt-start",
				];
			}
			const [dx, dy] = [x[to] - x[from], y[to] - y[from]];
			const length = Math.hypot(dx, dy);
			const [ux, uy] = [dx / length, dy / length];
			// Down is straight. Other edges bow aside, so that both ways between two states show.
			const bow = (dy === rise ? 0 : Math.min(60, 14 + length * 0.18)) + fan;
			const [cx, cy] = [x[from] + dx / 2 - uy * bow * 2, y[from] + dy / 2 + ux * bow * 2];
			const toward = (px, py, tx, ty, by) => {
				const l = Math.hypot(tx - px, ty - py) || 1;
				return [px + ((tx - px) / l) * by, py + ((ty - py) / l) * by];
			};
			const [sx, sy] = toward(x[from], y[from], cx, cy, r);
			const [ex, ey] = toward(x[to], y[to], cx, cy, r + 2);
			const [ax, ay] = toward(ex, ey, cx, cy, 7);
			const [nx, ny] = [(ey - ay) * 0.6, (ax - ex) * 0.6];
			const head = `M${ax + nx} ${ay + ny}L${ex} ${ey}L${ax - nx} ${ay - ny}`;
			const [lx, ly] = [(sx + 2 * cx + ex) / 4, (sy + 2 * cy + ey) / 4];
			const labelOffset = (rank - (count - 1) / 2) * 14;
			return [`M${sx} ${sy}Q${cx} ${cy} ${ex} ${ey}${head}`, lx, ly + 4 + labelOffset, ""];
		}

		const bundles = new Map();
		const loopCounts = new Map();
		edges.forEach((edge, i) => {
			const key = `${edge.from},${edge.to}`;
			const bundle = bundles.get(key) ?? [];
			bundle.push(i);
			bundles.set(key, bundle);
			if (edge.from === edge.to) loopCounts.set(edge.from, (loopCounts.get(edge.from) ?? 0) + 1);
		});
		const loopRows = Math.max(0, ...loopCounts.values());
		const height = 52 + Math.max(0, levels.length - 1) * rise + Math.max(0, loopRows - 2) * 14;
		const reverse = new Set(edges.map((edge) => `${edge.to},${edge.from}`));
		const onPath = new Map(); // The path's edges, each with the steps taking it.
		for (let i = 1; i < steps.length; i++) {
			const key = JSON.stringify([path[i - 1], path[i], steps[i].event]);
			onPath.set(key, [...(onPath.get(key) ?? []), i]);
		}
		const lines = edges.map((edge, i) => {
			const taken = onPath.get(JSON.stringify([edge.from, edge.to, edge.event]));
			const kind = !taken ? "" : taken.some((i) => i > (entry ?? Infinity)) ? " kt-in-cycle" : " kt-on-path";
			const bundle = bundles.get(`${edge.from},${edge.to}`);
			const [d, lx, ly, names] = route(
				edge.from,
				edge.to,
				bundle.indexOf(i),
				bundle.length,
				reverse.has(`${edge.from},${edge.to}`),
			);
			return svg(
				"g",
				{ class: `kt-edge${kind}` },
				svg("title", {}, edge.event),
				svg("path", { d }),
				taken && svg("text", { class: names, x: lx, y: ly }, clip(edge.event, 28)),
			);
		});
		// Draw the path over the rest.
		const under = lines.filter((line, i) => !onPath.has(JSON.stringify([edges[i].from, edges[i].to, edges[i].event])));
		const circles = nodes.map((node, i) => {
			const at = path.indexOf(i);
			const cycle = entry != null && path.lastIndexOf(i) >= entry;
			const bad = trace.outcome === "violation" && entry == null && i === path.at(-1);
			const kind = bad ? " kt-bad" : at < 0 ? "" : cycle ? " kt-in-cycle" : " kt-on-path";
			return svg(
				"g",
				{ class: `kt-node${kind}`, ...(at < 0 ? {} : pressable(`State at step ${at}`, () => seek(at))) },
				svg("title", {}, node.debug),
				svg("circle", { cx: x[i], cy: y[i], r: at < 0 ? 7 : r }),
				at >= 0 && svg("text", { x: x[i], y: y[i] + 4 }, `${at}`),
			);
		});
		const picture = svg(
			"svg",
			sized(width, height, "States by their distance from the first"),
			under,
			lines.filter((line) => !under.includes(line)),
			circles,
		);
		const frame = el("div", { class: "kt-frame" }, picture);
		const about = `${plural(nodes.length, "state")} and ${plural(edges.length, "step")}. Hover for a state.`;
		return [
			el("div", {}, frame, el("p", { class: "kt-legend" }, about)),
			(index) => follow(frame, circles, circles[path[index]]),
		];
	}

	// ---- The explorer ----

	const KINDS = {
		invariant: "broken invariant",
		step_rule: "broken step rule",
		transition: "broken transition rule",
		quiet: "broken quiet rule",
		liveness: "broken liveness property",
		recoverability: "no way back",
		deadline: "missed deadline",
		past: "broken past property",
	};

	/// The verdict: its class, badge, title, and what it means at the path's last step.
	function verdict(trace) {
		const steps = plural(trace.path.stem ?? 0, "step");
		switch (trace.outcome) {
			case "violation":
				return ["bad", KINDS[trace.violation_kind], trace.rule, `${trace.rule} is broken here, after ${steps}.`];
			case "exceeded": {
				const { kind, limit } = trace.bound;
				const why = limit == null ? "The caller stopped the search" : `The search passed its bound of ${limit} (${kind})`;
				return ["warn", "no verdict", why, `${why}. This path leads into what is left.`];
			}
			case "uncovered":
				return ["warn", "uncovered", `Never reached: ${trace.missing.join(", ")}`, ""];
			default:
				return ["good", "passed", trace.path.kind === "witness" ? `Reached after ${steps}` : "Every rule holds", ""];
		}
	}

	/// Show search-depth growth or the goals of an uncovered search.
	function diagnostics(trace) {
		if (trace.outcome === "exceeded" && trace.levels?.length) {
			const highest = Math.max(1, ...trace.levels);
			const rows = trace.levels.map((count, depth) =>
				el(
					"div",
					{ class: "kt-depth-row" },
					el("span", { class: "kt-depth-label" }, `depth ${depth}`),
					el("span", { class: "kt-depth-bar" }, el("i", { style: `width:${Math.max(1, (count / highest) * 100)}%` })),
					el("b", {}, count.toLocaleString()),
				),
			);
			return el("section", { class: "kt-diagnostics kt-depths" }, el("h2", {}, "Depth growth"), rows);
		}
		if (trace.outcome !== "uncovered") return null;
		const goals = (title, items, tone, render) =>
			el(
				"section",
				{ class: "kt-goals-section" },
				el("h2", {}, title),
				el(
					"ul",
					{},
					items.map((item) =>
						el(
							"li",
							{},
							el("span", { class: `kt-goal-badge kt-goal-${tone}` }, tone),
							el("span", {}, render(item)),
						),
					),
				),
			);
		return el(
			"section",
			{ class: "kt-diagnostics kt-goals" },
			el("h2", {}, "Coverage goals"),
			el(
				"div",
				{ class: "kt-goals-grid" },
				goals("Missing", trace.missing ?? [], "bad", (name) => name),
				goals("Reached", trace.reached ?? [], "good", ({ name, depth }) => `${name} at depth ${depth.toLocaleString()}`),
			),
		);
	}

	const ICONS = {
		first: "M6 5v14M19 5l-9 7l9 7z",
		back: "M16 5l-9 7l9 7z",
		play: "M7 4l12 8l-12 8z",
		pause: "M8 5v14M16 5v14",
		next: "M8 5l9 7l-9 7z",
		last: "M18 5v14M5 5l9 7l-9 7z",
	};
	const icon = (name) =>
		svg("svg", { fill: "none", class: "kt-icon", viewBox: "0 0 24 24", "aria-hidden": "true" }, svg("path", { d: ICONS[name] }));

	/// Ask for a file, by picking or dropping one.
	function loader(root, show, opened) {
		const problem = el("p", { class: "kt-problem", role: "alert" });
		const read = async (file) => {
			try {
				const trace = JSON.parse(await file.text());
				if (trace?.format !== FORMAT) throw new Error(`its format is not ${FORMAT}`);
				try {
					show(trace);
				} catch (cause) {
					throw new Error(`it is not a whole ${FORMAT} document`, { cause });
				}
				opened?.(trace, file.name);
			} catch (error) {
				problem.textContent = `Cannot show ${file.name}: ${error.message}`;
			}
		};
		const input = el("input", {
			type: "file",
			accept: ".json,application/json",
			onchange: () => input.files[0] && read(input.files[0]),
		});
		const drop = (event) => {
			if (!event.dataTransfer?.types.includes("Files")) return;
			event.preventDefault();
			root.classList.toggle("kt-dropping", event.type === "dragover");
			if (event.type === "drop" && event.dataTransfer.files[0]) read(event.dataTransfer.files[0]);
		};
		for (const type of ["dragover", "dragleave", "drop"]) root.addEventListener(type, drop);
		return [el("label", { class: "kt-load" }, "Load .klaw-trace.json", input), problem];
	}

	/// Show `trace`, a parsed klaw.trace.v1 document, in `container`, or ask for one if it is
	/// missing. Returns `{ seek(step), destroy() }`. `keys` is the element whose keys step through
	/// it, by default its own, and `opened(trace, name)` hears of each file the reader opens.
	function mount(container, trace, { keys, opened } = {}) {
		if (trace != null && trace.format !== FORMAT) throw new Error(`expected a ${FORMAT} document`);
		const root = el("div", { class: "klaw-trace", tabindex: -1 });
		container.replaceChildren(root);
		let view = null;

		const show = (next) => {
			const previous = view;
			// Built first, so a document that is malformed further in leaves the last one shown.
			const built = explore(next);
			previous?.stop();
			view = built;
			root.replaceChildren(...built.parts, ...loading);
			built.start();
			problem.textContent = "";
		};
		const [load, problem] = loader(root, show, opened);
		const loading = [el("div", { class: "kt-foot" }, load, el("span", {}, "or drop a file here. It stays in your browser.")), problem];
		root.append(...loading);

		const onkey = (event) => {
			if (!view || event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
			// Leave a control the keys it uses itself.
			const control = event.target.closest?.("button, input, select, textarea, summary, a, [contenteditable]");
			if (control && (event.key === " " || !control.matches("button, summary, a"))) return;
			const move = { ArrowLeft: "back", ArrowRight: "next", " ": "play", Home: "first", End: "last" }[event.key];
			if (!move) return;
			event.preventDefault();
			view.move(move);
		};
		const listen = keys ?? root;
		listen.addEventListener("keydown", onkey);
		if (trace != null) show(trace);
		return {
			seek: (step) => view?.seek(step),
			destroy() {
				view?.stop();
				listen.removeEventListener("keydown", onkey);
				root.remove();
			},
		};
	}

	/// Build the explorer of one document.
	function explore(trace) {
		const [tone, badge, title, meaning] = verdict(trace);
		const paths = trace.steps.length
			? [{ name: "", steps: trace.steps, main: true }]
			: (trace.witnesses ?? []).map(({ name, steps }) => ({ name, steps, main: false }));
		const stats = trace.stats;
		const facts = [
			stats && `${stats.distinct.toLocaleString()} distinct`,
			stats && `${stats.generated.toLocaleString()} steps`,
			stats && `depth ${stats.depth}`,
			trace.matching && `${trace.matching} matching`,
			trace.elapsed_ms != null && `${trace.elapsed_ms.toLocaleString()} ms`,
		].filter(Boolean);
		const head = el(
			"div",
			{ class: `kt-head kt-tone-${tone}` },
			el("span", { class: "kt-badge" }, badge),
			el("strong", { class: "kt-title" }, title),
			trace.model != null && el("span", { class: "kt-model" }, trace.model),
			el("span", { class: "kt-facts" }, facts.join(" · ")),
		);
		const notice = diagnostics(trace);
		if (!paths.length) {
			const body = trace.graph
				? el("div", { class: "kt-pane kt-visual kt-alone" }, graph(trace, [], false)[0])
				: el("p", { class: "kt-empty" }, "There is no path to step through.");
			return { parts: [head, notice, body].filter(Boolean), start() {}, stop() {}, seek() {}, move() {} };
		}

		const body = el("div", { class: "kt-body" });
		let current = null;
		const choose = (path) => {
			current?.stop();
			current = stepper(trace, path, meaning, tone);
			body.replaceChildren(...current.parts);
			current.seek(0);
			choices.forEach((choice, i) => choice.setAttribute("aria-pressed", String(paths[i] === path)));
		};
		const choices = paths[0].main
			? []
			: paths.map((path) =>
					el(
						"button",
						{ type: "button", onclick: () => choose(path) },
						`${path.name} `,
						el("span", {}, plural(path.steps.length - 1, "step")),
					),
				);
		const picker =
			choices.length > 0 &&
			el("div", { class: "kt-picker", role: "group", "aria-label": "Witnesses" }, el("span", {}, "Reached:"), choices);
		choose(paths[0]);
		return {
			parts: [head, notice, picker, body].filter(Boolean),
			start: () => current.seek(0),
			stop: () => current.stop(),
			seek: (step) => current.seek(step),
			move: (name) => current.move(name),
		};
	}

	/// Build the controls and panes of one path.
	function stepper(trace, { steps, main }, meaning, tone) {
		const last = steps.length - 1;
		const entry = main ? trace.path.cycle_entry_step : undefined;
		const cycle = entry == null ? 0 : trace.path.cycle;
		let index = 0;
		let timer = null;

		const pause = () => {
			clearInterval(timer);
			timer = null;
			drawPlay();
		};
		const seek = (step) => {
			index = Math.min(last, Math.max(0, Math.trunc(step) || 0));
			draw();
		};
		const jump = (step) => {
			pause();
			seek(step);
		};
		const tick = () => {
			if (index < last) seek(index + 1);
			// The state after a cycle is the one it starts from, so go on to the step after that.
			else if (cycle) seek(entry + 1);
			if (index === last && !cycle) pause();
		};
		const moves = {
			first: () => jump(0),
			back: () => jump(index - 1),
			next: () => jump(index === last && cycle ? entry + 1 : index + 1),
			last: () => jump(last),
			play() {
				if (last === 0 && !cycle) return;
				if (timer) return pause();
				if (index === last && !cycle) seek(0);
				timer = setInterval(tick, PLAY_MS);
				drawPlay();
			},
		};

		const button = (name, label) =>
			el("button", { type: "button", "aria-label": label, title: label, onclick: moves[name] }, icon(name));
		const buttons = {
			first: button("first", "First step (Home)"),
			back: button("back", "Previous step (←)"),
			play: button("play", "Play (Space)"),
			next: button("next", "Next step (→)"),
			last: button("last", "Last step (End)"),
		};
		buttons.play.classList.add("kt-play");
		const drawPlay = () => {
			const label = timer ? "Pause (Space)" : "Play (Space)";
			buttons.play.replaceChildren(icon(timer ? "pause" : "play"));
			buttons.play.setAttribute("aria-label", label);
			buttons.play.title = label;
		};
		const slider = el("input", {
			type: "range",
			min: 0,
			max: last,
			value: 0,
			"aria-label": "Step",
			oninput: () => jump(slider.valueAsNumber),
		});
		const place = el("output", { class: "kt-place" });
		const controls = el("div", { class: "kt-controls" }, Object.values(buttons), slider, place);

		const entries = steps.map((step, i) =>
			el(
				"button",
				{
					type: "button",
					class: `kt-step${i === last && meaning && !cycle ? ` kt-tone-${tone}` : ""}`,
					onclick: () => jump(i),
				},
				el("span", { class: "kt-index" }, `${i}`),
				el("code", {}, clip(step.event ?? "initial state", 200)),
			),
		);
		const stem = entry == null ? entries : entries.slice(0, entry + 1);
		const list = el("div", { class: "kt-steps", role: "group", "aria-label": "Steps" }, stem);
		if (entry != null) {
			const note = cycle ? `↻ ${cycle === 1 ? "this step repeats" : `these ${cycle} steps repeat`} forever` : "↻ nothing changes, forever";
			list.append(
				el("div", { class: "kt-cycle", role: "group", "aria-label": "Cycle" }, el("span", { class: "kt-cycle-note" }, note), entries.slice(entry + 1)),
			);
		}

		const detail = el("div", { class: "kt-pane kt-state", "aria-live": "polite" });
		const views = [];
		if (steps.some((step) => step.tasks?.length)) views.push(["Tasks", ...timeline(steps, jump)]);
		if (steps.some((step) => step.flow?.length)) views.push(["Sequence", ...sequence(trace, steps, jump)]);
		if (trace.graph) views.push(["Graph", ...graph(trace, steps, main, jump)]);
		let shown = 0;
		const tabs = views.map(([name], i) =>
			el(
				"button",
				{
					type: "button",
					onclick() {
						shown = i;
						draw();
					},
				},
				name,
			),
		);
		const visual =
			views.length > 0 &&
			el(
				"div",
				{ class: "kt-pane kt-visual" },
				el("div", { class: "kt-tabs", role: "group", "aria-label": "Picture" }, tabs),
				views.map(([, view]) => view),
			);

		/// What the verdict says of this step, if anything.
		const callout = () => {
			if (!main || !meaning) return null;
			if (entry == null) return index === last ? meaning : null;
			if (index < entry) return null;
			return cycle
				? `${trace.rule} is broken: steps ${entry + 1} to ${last} repeat forever.`
				: `${trace.rule} is broken: this state never changes again.`;
		};

		const draw = () => {
			const step = steps[index];
			slider.value = index;
			slider.setAttribute("aria-valuetext", `${index}: ${step.event ?? "initial state"}`);
			slider.style.setProperty("--kt-at", last ? index / last : 1);
			place.textContent = `${index} / ${last}${step.segment === "cycle" ? " · cycle" : ""}`;
			buttons.first.disabled = buttons.back.disabled = index === 0;
			buttons.last.disabled = index === last;
			buttons.next.disabled = index === last && !cycle;
			buttons.play.disabled = last === 0 && !cycle;
			entries.forEach((entry, i) => {
				if (i === index) entry.setAttribute("aria-current", "step");
				else entry.removeAttribute("aria-current");
			});
			// Scroll the list alone, not the page.
			const [item, box] = [entries[index].getBoundingClientRect(), list.getBoundingClientRect()];
			if (item.top < box.top) list.scrollTop -= box.top - item.top;
			else if (item.bottom > box.bottom) list.scrollTop += item.bottom - box.bottom;

			const warning = callout();
			const changes = step.diff.length;
			detail.replaceChildren(
				...[
					el("div", { class: "kt-event" }, el("code", {}, step.event ?? "initial state")),
					warning && el("p", { class: `kt-callout kt-tone-${tone}` }, warning),
					step.outputs.length > 0 &&
						el("div", { class: "kt-outputs" }, el("span", {}, "emits"), step.outputs.map((output) => el("code", {}, output))),
					index > 0 && step.state && el("p", { class: "kt-legend" }, changes ? plural(changes, "change") : "Nothing in the state changed."),
					step.state
						? el("div", { class: "kt-tree" }, tree(step.state.fields, step.diff))
						: el("p", { class: "kt-legend" }, "This trace holds only events, not states."),
					step.state && el("details", { open: false }, el("summary", {}, "Debug text"), el("pre", {}, step.state.debug)),
				].filter(Boolean),
			);
			views.forEach(([, view, mark], i) => {
				view.hidden = i !== shown;
				tabs[i].setAttribute("aria-pressed", String(i === shown));
				if (i === shown) mark(index);
			});
		};
		return {
			parts: [controls, el("div", { class: `kt-panes${visual ? "" : " kt-no-visual"}` }, list, detail, visual)],
			seek,
			stop: pause,
			move: (name) => moves[name](),
		};
	}

	const embedded = document.getElementById("klaw-trace");
	if (embedded?.type === "application/json") {
		const holder = document.getElementById("klaw-trace-root") ?? el("div");
		if (!holder.isConnected) embedded.after(holder);
		// The page is only this trace, so it takes the keys from anywhere.
		mount(holder, JSON.parse(embedded.textContent), { keys: document });
	}
	return { mount };
})();
