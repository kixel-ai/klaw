const copy = document.querySelector(".primary");
const feedback = document.querySelector('[role="status"]');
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

// The page is complete without this: the CSS draws both finished searches, and `.play` animates
// them where motion is allowed.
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
