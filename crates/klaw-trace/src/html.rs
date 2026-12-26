//! Wraps a document and the viewer in one page.

use crate::Invalid;
use crate::json::Json;
use crate::text::verdict;
use crate::validate::read;

const SCRIPT: &str = include_str!("../assets/viewer.js");
const STYLE: &str = include_str!("../assets/viewer.css");

pub(crate) fn render_html(json: &str) -> Result<String, Invalid> {
	let document = read(json)?;
	let mut title = verdict(&document);
	if let Some(model) = document.get("model").and_then(Json::str) {
		title = format!("{model}: {title}");
	}
	let title = title.replace('&', "&amp;").replace('<', "&lt;");
	// In JSON a `<` is only ever inside a string, where the escape means the same. Left as it is,
	// `</script>` would end the element and `<!--` would hide its end.
	let json = json.replace('<', "\\u003c");
	// The policy stops the page from loading or sending anything.
	Ok(format!(
		"<!doctype html>
<html lang=\"en\">
<head>
<meta charset=\"utf-8\">
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">
<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:\">
<link rel=\"icon\" href=\"data:,\">
<title>{title}</title>
<style>
{STYLE}</style>
</head>
<body class=\"klaw-trace-page\">
<div id=\"klaw-trace-root\"></div>
<script type=\"application/json\" id=\"klaw-trace\">{json}</script>
<script>
{SCRIPT}</script>
</body>
</html>
"
	))
}
