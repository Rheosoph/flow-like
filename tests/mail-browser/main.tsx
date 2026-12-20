import { createRoot } from "react-dom/client";
import { MailFrame } from "../../packages/ui/components/bots-tab/mail/mail-body";
import {
	mailHtmlDocument,
	mailHtmlSupported,
} from "../../packages/ui/components/bots-tab/mail/mail-html";

const PIXEL =
	"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

export const CASES = {
	hostile: `<html><head><script>document.documentElement.dataset.pwned='head'</script><base href="https://evil.example/"></head><body onload="document.documentElement.dataset.pwned='onload'"><p>Hello <b>there</b></p><script>document.documentElement.dataset.pwned='script'</script><img src="x" onerror="document.documentElement.dataset.pwned='onerror'"><a id="js" href="javascript:document.documentElement.dataset.pwned='href'">js</a> <a id="web" href="https://example.com/a">web</a> <a id="mail" href="mailto:anna@example.com">mail</a><form action="https://evil.example"><input name="p"><button>Go</button></form><iframe src="https://evil.example"></iframe><object data="x"></object><meta http-equiv="refresh" content="0;url=https://evil.example"><link rel="stylesheet" href="https://evil.example/s.css"><svg><a href="javascript:document.documentElement.dataset.pwned='svg'"><text>svg</text></a></svg></body></html>`,
	remote: `<style>@import url("https://evil.example/s.css"); .hero { background: url('https://tracker.example/bg.png') } p { color: #333 }</style><img id="pixel" src="https://tracker.example/open.gif" width="1" height="1"><img id="srcset" src="${PIXEL}" srcset="https://tracker.example/2x.png 2x"><div id="bg" style="background-image:url(https://tracker.example/div.png);color:red">styled</div><table id="table" background="//tracker.example/t.png"><tr><td>t</td></tr></table><p class="hero">hero</p>`,
	cid: `<p><img id="logo" src="cid:Logo@Mail" alt="logo" width="40" height="40"><img id="missing" src="cid:nope@mail" alt="missing"></p>`,
	body: `<html><head><style>.brand{color:#a0522d}</style></head><body bgcolor="#fdf6e3" style="color:#123456"><p id="p" class="brand">Body look</p></body></html>`,
	wide: `<table width="720" style="width:720px" cellpadding="0" cellspacing="0"><tr><td style="height:300px;background:#cde;font-size:28px">Newsletter wide table</td></tr></table>`,
	tall: `<div style="height:900px;background:linear-gradient(#fee,#eef)">Tall</div><p id="end">End</p>`,
	newsletter: `<html><body style="margin:0;background:#f4f4f5"><table width="600" align="center" cellpadding="0" cellspacing="0" style="background:#ffffff;font-family:Georgia,serif"><tr><td style="padding:24px;background:#0f766e;color:#fff;font-size:22px">Weekly numbers</td></tr><tr><td style="padding:24px"><p>Hi Scout,</p><p>Revenue grew <b>12%</b> this week. The full table is attached.</p><img src="cid:chart@mail" width="552" height="120" alt="chart" style="display:block;background:#e2e8f0"><p><a href="https://example.com/report">Open the report</a></p><img src="https://tracker.example/open.gif" width="1" height="1"></td></tr></table></body></html>`,
} as const;

type CaseName = keyof typeof CASES;

const inline = new Map([
	["logo@mail", PIXEL],
	["chart@mail", PIXEL],
]);

function documentFor(name: CaseName, remote = false) {
	return mailHtmlDocument(CASES[name], { inline, remote });
}

function parsed(html: string | undefined) {
	return new DOMParser().parseFromString(html ?? "", "text/html");
}

function summary(name: CaseName, remote = false) {
	const result = documentFor(name, remote);
	const doc = parsed(result?.html);
	return {
		html: result?.html ?? "",
		blockedRemote: result?.blockedRemote ?? null,
		scripts: [...doc.querySelectorAll("script")].map((script) => ({
			nonce: script.getAttribute("nonce"),
			reader: script.textContent?.includes("flow-like:mail-frame") ?? false,
		})),
		forbidden: doc.querySelectorAll(
			"iframe, form, input, button, object, embed, link, base",
		).length,
		metas: [...doc.querySelectorAll("meta")].map(
			(meta) =>
				meta.getAttribute("http-equiv") ?? meta.getAttribute("charset") ?? "",
		),
		csp:
			doc
				.querySelector('meta[http-equiv="Content-Security-Policy"]')
				?.getAttribute("content") ?? "",
		handlers: [...doc.querySelectorAll("*")].flatMap((element) =>
			[...element.attributes]
				.filter((attribute) => attribute.name.startsWith("on"))
				.map((attribute) => attribute.name),
		),
		links: [...doc.querySelectorAll("a")].map((anchor) => ({
			id: anchor.id,
			href: anchor.getAttribute("href"),
			target: anchor.getAttribute("target"),
			rel: anchor.getAttribute("rel"),
		})),
		images: [...doc.querySelectorAll("img")].map((image) => ({
			id: image.id,
			src: image.getAttribute("src"),
			srcset: image.getAttribute("srcset"),
		})),
		styles: [...doc.querySelectorAll("style")].map(
			(style) => style.textContent,
		),
		styleAttributes: [...doc.querySelectorAll("[style]")].map((element) =>
			element.getAttribute("style"),
		),
		tableBackground: doc.querySelector("#table")?.getAttribute("background"),
		wrapper: (() => {
			const first = doc.body.firstElementChild;
			return {
				bgcolor: first?.getAttribute("bgcolor"),
				style: first?.getAttribute("style"),
			};
		})(),
	};
}

declare global {
	interface Window {
		__mail: unknown;
		__ready: boolean;
	}
}

const hosted = new Map([
	["logo@mail", "asset://localhost/bot/inbox/f/logo.png"],
	["chart@mail", "https://cdn.example/apps/a/chart.png?sig=1"],
]);

window.__mail = {
	supported: mailHtmlSupported(),
	cspLocal: mailHtmlDocument(CASES.cid, { inline: hosted, remote: false }),
	cspRemote: mailHtmlDocument(CASES.cid, { inline: hosted, remote: true }),
	hostile: summary("hostile"),
	remote: summary("remote"),
	remoteAllowed: summary("remote", true),
	cid: summary("cid"),
	body: summary("body"),
};

const FRAMES: readonly CaseName[] = [
	"hostile",
	"cid",
	"body",
	"wide",
	"tall",
	"newsletter",
];

function App() {
	return (
		<div style={{ display: "flex", flexWrap: "wrap", gap: 16, padding: 16 }}>
			{FRAMES.map((name) => {
				const result = documentFor(name);
				return (
					<section
						key={name}
						id={`frame-${name}`}
						style={{ width: 360, flex: "none" }}
					>
						<h2 style={{ font: "600 12px system-ui", margin: "0 0 6px" }}>
							{name}
						</h2>
						{result && <MailFrame html={result.html} title={name} />}
					</section>
				);
			})}
		</div>
	);
}

const root = document.getElementById("app");
if (root) createRoot(root).render(<App />);
window.__ready = true;
