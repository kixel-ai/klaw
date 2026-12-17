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
