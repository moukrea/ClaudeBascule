// Bascule mini-app. Every value comes from the daemon (`state`), every action is a daemon call.
// Strings: i18n.js (en, fr, de, es, it, pt). Drawing: dom.js.
"use strict";

const T = window.__TAURI__;
const invoke = (m, p) => T.core.invoke(m, p);
const call = (method, params = {}) => invoke("call", { method, params });
const win = () => T.window.getCurrentWindow();

// ---------- strings ----------
let S = null, lang = "en";
function tr(key, vars = {}) {
  const s = (I18N[lang] && I18N[lang][key]) ?? I18N.en[key] ?? key;
  return spaced(s.replace(/\{(\w+)\}/g, (_, k) => vars[k] ?? (k === "b" ? theBrowser() : "")), lang);
}
// The plural each language wants (French has the singular for none); « pt » here is Portugal's.
const trn = (base, n, vars = {}) => tr(base + (new Intl.PluralRules(lang === "pt" ? "pt-PT" : lang).select(n) === "one" ? "_one" : "_other"), { n, ...vars });

// ---------- icons ----------
const ICON = {
  more: "M5 12h.01M12 12h.01M19 12h.01", swap: "M4 8h13l-3.5-3.5M20 16H7l3.5 3.5", key: "M15 7a4 4 0 1 1-3.9 5H3v3h3v3h3v-3h2.1A4 4 0 0 1 15 7z",
  refresh: "M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7", rotate: "M17 1l4 4-4 4M3 11V9a4 4 0 0 1 4-4h14M7 23l-4-4 4-4M21 13v2a4 4 0 0 1-4 4H3",
  gift: "M20 12v9H4v-9M2 7h20v5H2zM12 22V7M12 7H7.5a2.5 2.5 0 0 1 0-5C11 2 12 7 12 7zM12 7h4.5a2.5 2.5 0 0 0 0-5C13 2 12 7 12 7z",
  check: "M20 6 9 17l-5-5", alert: "M12 9v4M12 17h.01M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z",
  x: "M18 6 6 18M6 6l12 12", up: "M18 15l-6-6-6 6", down: "M6 9l6 6 6-6", send: "M22 2 11 13M22 2l-7 20-4-9-9-4z", plus: "M12 5v14M5 12h14", minus: "M5 12h14",
  bolt: "M13 2 4 14h7l-1 8 9-12h-7z",
  smile: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM8 14s1.5 2 4 2 4-2 4-2M9 9h.01M15 9h.01",
  pencil: "M17 3a2.8 2.8 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5z",
  terminal: "M4 17l6-6-6-6M12 19h8",
  moreV: "M12 5h.01M12 12h.01M12 19h.01",
  puzzle: "M10 4a2 2 0 1 1 4 0v1h4a1 1 0 0 1 1 1v4h1a2 2 0 1 1 0 4h-1v4a1 1 0 0 1-1 1h-4v-1a2 2 0 1 0-4 0v1H6a1 1 0 0 1-1-1v-4h1a2 2 0 1 0 0-4H5V6a1 1 0 0 1 1-1h4z",
  globe: "M12 22a10 10 0 1 0 0-20 10 10 0 0 0 0 20zM2 12h20M12 2a15 15 0 0 1 4 10 15 15 0 0 1-4 10 15 15 0 0 1-4-10 15 15 0 0 1 4-10z",
  folder: "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
  trash: "M3 6h18M8 6V4h8v2M19 6l-1 14H6L5 6M10 11v6M14 11v6", download: "M12 3v12M7 10l5 5 5-5M5 21h14", upload: "M12 15V3M7 8l5-5 5 5M5 21h14",
  link: "M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7",
  file: "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8zM14 2v6h6M9 13h6M9 17h6",
  user: "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM19 8v6M22 11h-6",
};
// An account's icon (Lucide shapes), or null when it has none.
function avatarIcon(key) {
  const shapes = typeof AVATAR_ICONS !== "undefined" && AVATAR_ICONS[key];
  if (!shapes) return null;
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  svg.innerHTML = shapes;
  return svg;
}
const iconOf = (name) => ((S && S.settings && S.settings.avatar_icons) || {})[name];
function avatar(a, extra = "") {
  const key = iconOf(a.name);
  const svg = key ? avatarIcon(key) : null;
  const initial = (a.label || "?").replace(/[^\p{L}\p{N}]/gu, "").slice(0, 1).toUpperCase() || "?";
  const style = `--hue:${hueOf(a.name)}`;
  return svg ? el("div", { class: "avatar ico " + extra, style }, svg) : el("div", { class: "avatar " + extra, style, text: initial });
}
// Brand marks, filled (Simple Icons 15.0.0, CC0): Claude for claude.ai, Chrome for Claude in Chrome.
const BRAND = {
  claude: "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z",
  chrome: "M12 0C8.21 0 4.831 1.757 2.632 4.501l3.953 6.848A5.454 5.454 0 0 1 12 6.545h10.691A12 12 0 0 0 12 0zM1.931 5.47A11.943 11.943 0 0 0 0 12c0 6.012 4.42 10.991 10.189 11.864l3.953-6.847a5.45 5.45 0 0 1-6.865-2.29zm13.342 2.166a5.446 5.446 0 0 1 1.45 7.09l.002.001h-.002l-5.344 9.257c.206.01.413.016.621.016 6.627 0 12-5.373 12-12 0-1.54-.29-3.011-.818-4.364zM12 16.364a4.364 4.364 0 1 1 0-8.728 4.364 4.364 0 0 1 0 8.728Z",
};
function brandIcon(name) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("class", "brand");
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("d", BRAND[name] || "");
  svg.append(p);
  return svg;
}
function icon(name) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("d", ICON[name] || "");
  svg.append(p);
  return svg;
}

// ---------- helpers ----------
const store = {
  get: (k, d) => { try { return localStorage.getItem("bascule." + k) || d; } catch { return d; } },
  set: (k, v) => { try { localStorage.setItem("bascule." + k, v); } catch { /* per-viewer convenience only */ } },
};
let page = store.get("page", "accounts");
const fmtTime = (ms) => new Date(ms).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" });
// A coming time: the hour today, the weekday and hour within a week, else the date and hour.
const fmtWhen = (when) => {
  const d = new Date(when);
  if (d.toDateString() === new Date().toDateString()) return fmtTime(d);
  if (d - Date.now() < 6 * 86400000) return d.toLocaleString(lang, { weekday: "short", hour: "2-digit", minute: "2-digit" });
  return d.toLocaleString(lang, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
};
const fmtDate = (iso) => new Date(iso).toLocaleDateString(lang, { day: "numeric", month: "long", year: "numeric" });
// A deadline, in full: the weekday, the date and the hour.
const fmtDeadline = (ms) => new Date(ms).toLocaleString(lang, { weekday: "long", day: "numeric", month: "long", hour: "2-digit", minute: "2-digit" });
const acct = (id) => ((S && S.accounts) || []).find((a) => a.name === id);
const lab = (id) => (id ? (acct(id) || {}).label || id : "");
// A session, by its id: the journal's file has no title (it is what the person typed), so one that is
// closed is only named by the events the service still holds.
const sessOf = (id) => [...(S.sessions || []), ...(S.resume || []), ...(S.events || []).map((e) => e.data || {})].find((s) => s.session === id && s.title) || {};
const sess = (id) => sessOf(id).title || tr("a_session");
// The terminal sessions the Claude Code mod connected (a `claude -p` run is not resumed).
const termSessions = () => ((S && S.sessions) || []).filter((s) => s.interactive);
function plan(a) {
  const m = String(a.tier || "").match(/max_(\d+)x/);
  return m ? `Max ${m[1]}x` : a.subscription ? a.subscription[0].toUpperCase() + a.subscription.slice(1) : "";
}
// claude-fable-5-2 → Fable 5.2
function prettyModel(id) {
  const m = String(id || "").match(/^claude-([a-z]+)-(\d+)(?:-(\d+))?/);
  return m ? `${m[1][0].toUpperCase()}${m[1].slice(1)} ${m[2]}${m[3] ? "." + m[3] : ""}` : id || "—";
}
// A text named after a value the service sends (a window, a state…); one this version has no words
// for shows as it is, never as the name of a missing text.
const known = (prefix, value, vars) => (I18N.en[prefix + value] ? tr(prefix + value, vars) : String(value || "").replace(/[_.]/g, " "));
const winName = (w) => (w.startsWith("model:") ? w.slice(6) : w === "seven_day_overage_included" ? tr("clear_model_week") : known("w_", w.replace(/^limit:/, "")));
// The limit something is about, in brackets after it; nothing when the service does not know which.
const whichLimit = (w) => (w && w !== "unknown" ? ` (${prettyWindows(w)})` : "");
const prettyWindows = (s) => String(s || "").replace(/(model:[^,%]+?(?= \d|,|$)|limit:\w+|seven_day\w*|five_hour)/g, (m) => winName(m)).replace(/(\d)%/g, "$1 %");
function why(reason, manual) {
  if (manual || reason === "manual") return tr("why_manual");
  const r = String(reason || "");
  const w = prettyWindows(r.replace(/^[a-z_]+( \([^)]*\))?:?/, "").trim());
  if (r.startsWith("anticipate:")) return tr("why_anticipate", { w });
  if (r.startsWith("limit")) return !w || w === "unknown" ? tr("lt_limit") : tr("why_limit", { w });
  if (r.startsWith("wall:")) return tr("why_wall", { w });
  if (r.startsWith("return")) return tr("why_return");
  if (r === "signed_out: no_plan") return tr("why_no_plan");
  if (r.startsWith("signed_out")) return tr("why_signed_out");
  if (r === "first sign-in") return tr("why_first");
  return r;
}
const rotationOf = (st) => (st.rotation && st.rotation.length ? st.rotation : S.accounts.map((a) => a.name));
// Accounts in the order Settings → Accounts shows them: the rotation, then those out of it.
function orderedAccounts() {
  const rot = rotationOf(S.settings || {});
  const pos = (n) => { const i = rot.indexOf(n); return i < 0 ? rot.length + S.accounts.findIndex((a) => a.name === n) : i; };
  return [...S.accounts].sort((x, y) => pos(x.name) - pos(y.name));
}
function thresholdFor(name) {
  const k = name.startsWith("model:") || name === "seven_day_opus" || name === "seven_day_sonnet" ? "model" : name;
  return (S.settings.thresholds || {})[k] ?? S.settings.threshold_percent;
}

// ---------- appearance (per viewer) ----------
const THEMES = ["system", "light", "dark"];
let theme = store.get("theme", "system");
const isDark = () => (theme === "dark" ? true : theme === "light" ? false : matchMedia("(prefers-color-scheme: dark)").matches);
function applyTheme() {
  if (theme === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = theme;
}
const ACCENTS = { coral: ["#e0532d", "#ff8a65"], amber: ["#c27a0a", "#f2b44f"], rose: ["#d83c79", "#ff7fae"], violet: ["#7055f0", "#a594ff"],
  blue: ["#3f63f0", "#86a0ff"], teal: ["#0d8c9c", "#43c8d6"], emerald: ["#11905e", "#4fcf93"], graphite: ["#1d1d1f", "#ededeb"] };
let accent = store.get("accent", "coral");
function applyAccent() {
  const [l, d] = ACCENTS[accent] || ACCENTS.coral;
  document.documentElement.style.setProperty("--accent-l", l);
  document.documentElement.style.setProperty("--accent-d", d);
}
// Window buttons, two settings: their order (Windows / Linux: minimise, maximise, close; macOS: close, minimise,
// maximise) and their side. Defaults: Windows / Linux order on the right; on a Mac, macOS order on the left.
const onMac = /Mac/i.test(navigator.platform || navigator.userAgent);
let wcOrder = store.get("wcorder", onMac ? "macos" : "classic");
let wcSide = store.get("wcside", onMac ? "left" : "right");
applyTheme();
applyAccent();

// ---------- the window: own title bar, buttons, resize ----------
const frame = document.getElementById("frame");
// Glyphs drawn on a 12-unit grid, centred, for the 14 px window buttons.
const WGLYPH = { close: "M3.6 3.6l4.8 4.8M8.4 3.6 3.6 8.4", min: "M3.2 6h5.6", max: "M6 3.2v5.6M3.2 6h5.6" };
function wglyph(name) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 12 12");
  svg.setAttribute("aria-hidden", "true");
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("d", WGLYPH[name]);
  svg.append(p);
  return svg;
}
// The top bar holds on one line whatever the language and the links' states: when its content is
// wider than the window, it sheds one step more (style.css, .bar.shed1 to .shed5) until it fits.
const BAR_SHEDS = 5;
function fitBar() {
  const bar = frame.querySelector(".bar");
  const fits = () => {
    const s = getComputedStyle(bar);
    const kids = [...bar.children].filter((c) => c.offsetWidth);
    const need = kids.reduce((n, c) => n + c.scrollWidth, 0) + parseFloat(s.columnGap) * (kids.length - 1) + parseFloat(s.paddingLeft) + parseFloat(s.paddingRight);
    return need + 2 <= bar.clientWidth; // scrollWidth is rounded
  };
  for (let step = 0; step <= BAR_SHEDS; step++) {
    for (let k = 1; k <= BAR_SHEDS; k++) bar.classList.toggle("shed" + k, k <= step);
    if (fits()) return;
  }
}
function windowButtons() {
  const btn = (cls, glyph, label, fn) => el("button", { class: cls, type: "button", "aria-label": label, "data-tip": label, onclick: fn }, wglyph(glyph));
  const close = btn("c", "close", tr("win_close"), () => win().close());
  const min = btn("n", "min", tr("win_min"), () => win().minimize());
  const max = btn("x", "max", tr("win_max"), () => win().toggleMaximize());
  return wcOrder === "macos" ? [close, min, max] : [min, max, close];
}
function renderWindowButtons() {
  const on = document.body.classList;
  on.toggle("wc-right", wcSide === "right");
  on.toggle("wc-left", wcSide !== "right");
  on.toggle("wc-classic", wcOrder !== "macos");
  on.toggle("wc-mac", wcOrder === "macos");
  fill(document.getElementById("wc"), windowButtons());
  fitBar();
  placeStrips(true);
}
// Over a dialog, the window can still be moved, minimised and closed: the same buttons, at the same
// place, and the top of the window to drag it by.
const titleStrip = () => el("div", { class: "scrim-bar", "data-tauri-drag-region": "" }, el("div", { class: "wc" }, windowButtons()));
function placeStrips(renew) {
  const at = document.querySelector("#wc button").getBoundingClientRect();
  for (const w of document.querySelectorAll(".scrim-bar .wc")) {
    if (renew) fill(w, windowButtons());
    Object.assign(w.style, { left: at.left + "px", top: at.top + "px" });
  }
}
async function syncMaximized() {
  try {
    const m = await win().isMaximized();
    frame.classList.toggle("max", m);
    document.body.classList.toggle("max", m);
  } catch { /* outside Tauri */ }
}
let resizeTimer = null;
function resized() {
  fitBar();
  moveTabIndicator(false);
  placeStrips();
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => { if (S && page === "accounts") render(true); }, 150);
}
try { win().onResized(() => { syncMaximized(); resized(); }); } catch { /* outside Tauri */ }
window.addEventListener("resize", resized);
syncMaximized();
window.addEventListener("focus", () => document.body.classList.remove("unfocused"));
window.addEventListener("blur", () => document.body.classList.add("unfocused"));
document.querySelectorAll("[data-rz]").forEach((h) => h.addEventListener("mousedown", (e) => { e.preventDefault(); win().startResizeDragging(h.dataset.rz).catch(() => {}); }));
renderWindowButtons();

// ---------- components ----------
function toggle({ checked, onChange, label, disabled }) {
  return el("label", { class: "toggle" },
    el("input", { type: "checkbox", role: "switch", checked: !!checked, disabled: !!disabled, onchange: (ev) => onChange && onChange(ev.currentTarget.checked) }),
    el("span", { class: "tg" }), label ? el("span", { text: label }) : null);
}
let openPop = null; // { pop, anchor }: the menu or list that is open, and its button
let justClosed = null; // the button whose menu this very press closed: its click must not open it again
// Closing gives the focus back to the button, unless it is somewhere else already.
function closePop() {
  if (!openPop) return;
  const { pop, anchor } = openPop;
  openPop = null;
  const back = pop.contains(document.activeElement) && anchor.isConnected;
  pop.remove();
  if (back) anchor.focus({ preventScroll: true });
}
function popover(anchor, content, { align = "end", width, role = "menu" } = {}) {
  closePop();
  hideTip();
  if (justClosed === anchor) { justClosed = null; return; }
  const pop = el("div", { class: "popover", role, onkeydown: moveInPop }, content);
  if (width) pop.style.minWidth = width + "px";
  document.body.append(pop);
  const r = anchor.getBoundingClientRect();
  const pw = pop.offsetWidth, ph = pop.offsetHeight;
  let left = align === "end" ? r.right - pw : r.left;
  left = Math.max(8, Math.min(left, innerWidth - pw - 8));
  let top = r.bottom + 4;
  if (top + ph > innerHeight - 8) top = Math.max(8, r.top - ph - 4);
  Object.assign(pop.style, { left: left + "px", top: top + "px" });
  openPop = { pop, anchor };
  const first = pop.querySelector(".sel") || pop.querySelector("button");
  if (first) first.focus();
}
// The arrows, Tab, Home and End go from line to line.
function moveInPop(ev) {
  const lines = [...ev.currentTarget.querySelectorAll("button")];
  const at = lines.indexOf(document.activeElement);
  const to = { ArrowDown: at + 1, ArrowUp: at < 0 ? -1 : at - 1, Tab: ev.shiftKey ? at - 1 : at + 1, Home: 0, End: -1 }[ev.key];
  if (to === undefined || !lines.length) return;
  ev.preventDefault();
  lines[(to + lines.length) % lines.length].focus();
}
function menu(anchor, items) {
  popover(anchor, items.filter(Boolean).map((it) => (it === "sep" ? el("div", { class: "menu-sep" })
    : el("button", { class: "menu-item" + (it.danger ? " danger" : ""), type: "button", role: "menuitem", "data-tip": it.tip, disabled: !!it.disabled, onclick: () => { closePop(); it.onClick(); } }, it.icon ? icon(it.icon) : null, el("span", { text: it.label })))));
}
// The « ⋮ » of a card or a row; what its menu holds is worked out when it opens.
const menuButton = (glyph, items, cls = "") => el("button", { class: "icon-btn " + cls, type: "button", "aria-label": tr("menu"), "aria-haspopup": "menu",
  onclick: (ev) => { ev.stopPropagation(); menu(ev.currentTarget, items()); } }, icon(glyph));
function select({ value, options, onChange }) {
  const face = () => {
    const cur = options.find((o) => o.value === value) || options[0];
    return [el("span", { class: "sv" }, el("b", { text: cur.label }), cur.help ? el("small", { text: cur.help }) : null), icon("down")];
  };
  return el("button", { class: "select-btn", type: "button", "aria-haspopup": "listbox", onclick: (ev) => {
    const btn = ev.currentTarget;
    popover(btn, options.map((o) => el("button", { class: "opt" + (o.value === value ? " sel" : ""), type: "button", role: "option", "aria-selected": String(o.value === value),
      onclick: () => { value = o.value; draw(btn, face()); closePop(); onChange(value); } }, el("b", { text: o.label }), o.help ? el("small", { text: o.help }) : null)),
    { align: "start", width: btn.offsetWidth, role: "listbox" });
  } }, face());
}
// A segmented control whose selected pill slides, like the top tabs.
function segmented({ value, options, onChange }) {
  slidePills();
  return el("div", { class: "seg2", role: "radiogroup" }, el("span", { class: "seg-ind", "aria-hidden": "true" }),
    options.map((o) => el("button", { class: o.value === value ? "sel" : null, "data-k": o.value, type: "button", role: "radio", "aria-checked": String(o.value === value),
      onclick: () => { if (o.value !== value) onChange(o.value); } }, o.label)));
}
// The pills go under what is selected once it is on screen (a first time without sliding there).
let pillsDue = 0;
function slidePills() {
  cancelAnimationFrame(pillsDue);
  pillsDue = requestAnimationFrame(() => document.querySelectorAll(".seg2").forEach((box) => {
    const ind = box.querySelector(".seg-ind"), cur = box.querySelector(".sel");
    if (!cur || !cur.offsetWidth) return;
    const first = !ind.style.width;
    if (first) box.classList.add("still");
    ind.style.width = cur.offsetWidth + "px";
    ind.style.transform = `translateX(${cur.offsetLeft}px)`;
    if (first) requestAnimationFrame(() => requestAnimationFrame(() => box.classList.remove("still")));
  }));
}
let modals = [];
// A dialog. Its own buttons close it; so do its cross, Escape and a click beside it, unless `stays`
// (asked with "cross", "escape" or "beside") says that something would be lost or cut short: the
// dialog then stays, with a nod. The focus goes to a field, else to the button that is safe to press:
// never one that deletes (`danger`) or ends what is under way (`ends`). `follow`: draws it again from
// the state, at each change. `about`: the account it is about; it closes once that one is gone.
function modal({ title, body, actions = [], wide, onClose, stays, follow, about }) {
  closePop();
  const from = document.activeElement;
  const api = { closable: true };
  const close = () => {
    if (!modals.includes(api)) return;
    scrim.remove();
    modals = modals.filter((m) => m !== api);
    holdPage();
    if (from && from.isConnected) from.focus({ preventScroll: true });
    if (onClose) onClose();
  };
  const leave = (how) => {
    if (!api.closable) return;
    if (!stays || !stays(how)) { api.close(); return; }
    box.classList.remove("nod");
    void box.offsetWidth; // the animation starts again
    box.classList.add("nod");
  };
  const bodyBox = el("div", { class: "m-body" }, body);
  const foot = el("div", { class: "m-foot" });
  const setActions = (acts, left) => {
    draw(foot, left ? el("span", { class: "left", text: left }) : null,
      acts.map((a) => el("button", { class: "btn" + (a.primary ? " ink" : "") + (a.danger ? " danger" : ""), "data-ends": !!a.ends, type: "button", disabled: !!a.disabled, onclick: () => a.onClick(api) },
        a.busy ? el("span", { class: "spinner" }) : a.icon ? icon(a.icon) : null, a.label)));
    foot.hidden = !acts.length && !left;
    if (box) box.classList.toggle("no-foot", foot.hidden);
  };
  let box = null;
  setActions(actions);
  const xBtn = el("button", { class: "icon-btn", type: "button", "aria-label": tr("close"), onclick: () => leave("cross") }, icon("x"));
  box = el("div", { class: "modal" + (wide ? " wide" : "") + (foot.hidden ? " no-foot" : ""), role: "dialog", "aria-modal": "true", "aria-label": title, tabindex: -1 },
    el("div", { class: "m-head" }, el("h3", { text: title }), xBtn),
    bodyBox, foot);
  const scrim = el("div", { class: "scrim", onmousedown: (e) => { if (e.target === scrim) leave("beside"); } }, titleStrip(), box);
  document.getElementById("layer").append(scrim);
  Object.assign(api, { close, leave, scrim, follow, about, setBody: (...b) => draw(bodyBox, ...b), setActions, box, setTitle: (t) => { box.querySelector(".m-head h3").textContent = t; box.setAttribute("aria-label", t); },
    setClosable: (v) => { api.closable = v; xBtn.hidden = !v; } });
  modals.push(api);
  holdPage();
  placeStrips();
  const focus = () => {
    if (!box.isConnected || (box.contains(document.activeElement) && box !== document.activeElement)) return;
    const safe = [...foot.querySelectorAll(".btn:not(:disabled):not(.danger):not([data-ends])")];
    const f = box.querySelector("input:not([type=checkbox]):not([type=range]), textarea") || safe.find((b) => b.matches(".ink")) || safe[0]
      || bodyBox.querySelector("[aria-checked=true]") || box;
    f.focus();
  };
  // At once: what is typed from now on is for the dialog. Again once its body is there, for one given later.
  focus();
  setTimeout(focus, 30);
  return api;
}
// While a dialog is open the page behind it can be neither pressed nor reached with Tab.
function holdPage() {
  const top = modals[modals.length - 1];
  frame.inert = !!top;
  document.body.classList.toggle("asks", !!top); // the lines below go above the dialog's buttons
  for (const m of modals) m.scrim.inert = m !== top;
}
// A line at the bottom of the window. One about something under way (`run`) stays until it is told
// how that ended; an error (`bad`) stays until it is closed, its raw text in the tooltip.
function toast(text, kind, detail) {
  let timer = null, line = el("div");
  const close = () => { clearTimeout(timer); line.remove(); };
  const set = (t, k, raw) => {
    clearTimeout(timer);
    const next = el("div", { class: "toast" + (k ? " " + k : ""), role: k === "bad" ? "alert" : null, "data-tip": raw && raw !== t ? raw : null },
      k === "run" ? el("span", { class: "spinner" }) : icon(k === "bad" ? "alert" : "check"), el("span", { text: t }),
      k === "bad" ? el("button", { class: "icon-btn", type: "button", "aria-label": tr("close"), onclick: close }, icon("x")) : null);
    line.replaceWith(next);
    line = next;
    if (!k) timer = setTimeout(close, 3200);
  };
  const box = document.getElementById("toasts");
  // The same error again takes the place of the first.
  for (const t of box.querySelectorAll(".toast.bad")) if (t.querySelector("span").textContent === text) t.remove();
  box.append(line);
  set(text, kind, detail);
  return { set, close };
}
const complain = (e, account) => toast(sayError(e, account), "bad", String(e));
// Actions under way, by name (« switch:pro »): their buttons wait.
const running = new Set();
const runs = (name) => [...running].some((k) => k === name || k.startsWith(name + ":"));
// Do something the person asked for: a line says that it runs when it takes longer than a moment,
// then how it ended (`ok`: a text, or a function of the answer that gives one or nothing).
// `key`: its name while it runs; `doing`: the line meanwhile; `account`: whom an error is about.
// Gives the answer, or undefined after an error.
async function act(fn, ok, { key, doing, account } = {}) {
  if (key && running.has(key)) return undefined;
  if (key) { running.add(key); if (S) render(true); }
  let line = null;
  const late = setTimeout(() => { line = toast(doing || tr("working"), "run"); }, 400);
  const end = (text, kind, detail) => {
    clearTimeout(late);
    if (!line) { if (text) toast(text, kind, detail); } else if (text) line.set(text, kind, detail); else line.close();
  };
  try {
    const r = await fn();
    const said = typeof ok === "function" ? ok(r) : ok;
    if (said && said.bad) end(said.bad, "bad", said.detail); else end(said);
    return r;
  } catch (e) {
    end(sayError(e, account), "bad", String(e));
    return undefined;
  } finally {
    if (key) running.delete(key);
    await refresh();
  }
}
// An error in the person's words (ERRORS, i18n.js), about `account` when it names one. `bare`: after
// a text that says what failed, so an error with no words of its own is only quoted.
function sayError(e, account, bare, table = ERRORS) {
  const raw = String(e && e.message ? e.message : e);
  const found = table.find(([re]) => re.test(raw));
  if (!found) return bare ? raw : tr("e_other", { m: raw });
  const [, x, y] = raw.match(found[0]);
  if (account) return tr(found[1], { a: lab(account), x, y });
  const text = tr(found[1], { a: tr("this_account"), x, y });
  return text.startsWith(tr("this_account")) ? text[0].toUpperCase() + text.slice(1) : text;
}
const sayUpdate = (e) => sayError(e, null, false, UPDATE_ERRORS);
// The window in front of the others, for what waits on the person.
function raise() {
  const w = win();
  for (const f of ["unminimize", "show", "setFocus"]) w[f]().catch(() => {});
}

// Tooltips: any element with data-tip (and optional data-tip-sub). Measured at the origin.
const tipEl = document.getElementById("tip");
let tipTimer = null;
function hideTip() { clearTimeout(tipTimer); tipEl.hidden = true; }
document.addEventListener("mouseover", (e) => {
  const t = e.target.closest && e.target.closest("[data-tip]");
  if (!t) return;
  clearTimeout(tipTimer);
  tipTimer = setTimeout(() => {
    fill(tipEl, el("span", { text: t.dataset.tip }), t.dataset.tipSub ? el("span", { class: "tip-sub", text: t.dataset.tipSub }) : null);
    Object.assign(tipEl.style, { left: "0px", top: "0px" });
    tipEl.hidden = false;
    const r = t.getBoundingClientRect();
    const w = tipEl.offsetWidth, h = tipEl.offsetHeight;
    const left = Math.max(8, Math.min(r.left + r.width / 2 - w / 2, innerWidth - w - 8));
    let top = r.top - h - 8;
    if (top < 8) top = r.bottom + 8;
    Object.assign(tipEl.style, { left: left + "px", top: top + "px" });
  }, 280);
});
document.addEventListener("mouseout", (e) => { if (e.target.closest && e.target.closest("[data-tip]")) hideTip(); });
document.addEventListener("scroll", hideTip, true);
document.addEventListener("mousedown", (e) => {
  hideTip();
  justClosed = openPop && openPop.anchor.contains(e.target) ? openPop.anchor : null;
  if (openPop && !openPop.pop.contains(e.target)) closePop();
});
document.addEventListener("keydown", (e) => {
  justClosed = null;
  // A key held down counts once: its repeats would press what the first press just opened.
  const press = e.key === "Enter" ? e.target.nodeName !== "TEXTAREA" : e.key === " " && !/^(INPUT|TEXTAREA)$/.test(e.target.nodeName);
  if (e.repeat && press) { e.preventDefault(); e.stopPropagation(); return; }
  if (e.key !== "Escape") return;
  if (openPop) closePop();
  else if (modals.length) modals[modals.length - 1].leave("escape");
}, true);

// ---------- top bar: tabs with a sliding pill ----------
const PAGES = ["accounts", "sessions", "journal"];
const tabsEl = document.getElementById("tabs");
const tabInd = tabsEl.querySelector(".tab-ind");
const tabBtns = Object.fromEntries(PAGES.map((p) => {
  const b = el("button", { class: "tab", type: "button", role: "tab", onclick: () => go(p) });
  tabsEl.append(b);
  return [p, b];
}));
function moveTabIndicator(animate = true) {
  const b = tabBtns[page];
  if (!b || !b.offsetWidth) return;
  tabsEl.classList.toggle("still", !animate);
  tabInd.style.width = b.offsetWidth + "px";
  tabInd.style.transform = `translateX(${b.offsetLeft}px)`;
  if (!animate) requestAnimationFrame(() => requestAnimationFrame(() => tabsEl.classList.remove("still")));
}
let firstBar = true;
function renderBar() {
  const ready = (S.resume || []).filter((e) => e.state === "ready").length;
  const rotNow = rotationOf(S.settings || {});
  const counts = { accounts: [S.accounts.filter((x) => rotNow.includes(x.name) || x.place === "active").length, false], sessions: ready ? [ready, true] : [termSessions().length, false], journal: null };
  for (const p of PAGES) {
    const c = counts[p];
    draw(tabBtns[p], tr("tab_" + p), c ? el("span", { class: "n" + (c[1] ? " hot" : ""), text: c[0] }) : null);
    tabBtns[p].classList.toggle("sel", p === page);
    tabBtns[p].setAttribute("aria-selected", String(p === page));
  }
  // The Claude Code mod: the sessions it connected, or what it needs.
  const cm = S.claude_mod || {};
  const k = modState();
  const link = document.getElementById("link");
  const lampClass = { ok: "", checking: " idle", no_claude: " idle", old_claude: " warn", absent: " warn", off: " warn", outdated: " warn", broken: " warn" }[k];
  draw(link, el("span", { class: "lamp" + lampClass }), el("span", { class: "lt", text: tr("mod_link_" + k, { n: cm.sessions || 0 }) }));
  link.dataset.tip = tr("mod_tip_" + k, { n: cm.sessions || 0, v: (cm.status || {}).claude || "", m: cm.min_claude || "", e: (cm.status || {}).error || "" });
  link.classList.add("clickable");
  link.onclick = () => openSettings("claude_code");
  // The browser (Claude Bascule Connector), like the mod. Closed, it is not missing: only a browser
  // that never had the Connector is something to connect.
  const w = S.web || {};
  const webEl = document.getElementById("web");
  const b = browserState();
  draw(webEl, el("span", { class: "lamp" + { on: "", closed: " idle", none: " idle", silent: " warn", new: " warn" }[b] }), el("span", { class: "lt", text: tr(b === "new" ? "web_link_off" : "web_link") }));
  webEl.dataset.tip = b === "on" ? tr("web_link_tip", { w: w.account ? lab(w.account) : tr("web_signed_out_short"), c: w.cic_account ? lab(w.cic_account) : tr("unknown") })
    : tr({ closed: "web_closed_tip", silent: "web_silent_tip", none: "web_none_tip", new: "web_link_off_tip" }[b]);
  webEl.classList.add("clickable");
  webEl.onclick = () => (b === "on" || b === "closed" ? openSettings("browser") : openBrowserGuide());
  const up = S.update || {};
  const updEl = document.getElementById("upd");
  updEl.hidden = !up.available || !!up.source;
  if (!updEl.hidden) {
    draw(updEl, el("button", { class: "upd-pill", type: "button", "data-tip": tr("update_tip", { v: up.latest }), onclick: openUpdate }, icon("download"), el("span", { text: tr("update_pill") })));
  }
  const on = !!S.settings.auto_switch;
  draw(document.getElementById("auto"), el("label", { class: "toggle auto", "data-tip": on ? tr("auto_on") : tr("auto_off") },
    el("input", { type: "checkbox", role: "switch", checked: on, "aria-label": on ? tr("auto_on") : tr("auto_off"), onchange: (ev) => setting({ auto_switch: ev.currentTarget.checked }) }),
    el("span", { class: "tg" }, el("span", { class: "knob" }, icon("bolt")))));
  const sb = document.getElementById("settings-btn");
  sb.dataset.tip = tr("settings");
  sb.setAttribute("aria-label", tr("settings"));
  // Measured again only when what the bar shows changed.
  const shows = [lang, ...frame.querySelectorAll(".bar .tab, .bar .lt, #upd span, #upd")].map((x) => x.textContent ?? x).join("|") + updEl.hidden;
  if (shows !== barShown) { barShown = shows; fitBar(); }
  moveTabIndicator(!firstBar);
  firstBar = false;
}
let barShown = "";
document.getElementById("settings-btn").addEventListener("click", () => openSettings());
if (document.fonts) document.fonts.ready.then(() => { fitBar(); moveTabIndicator(false); });
function go(p) {
  const changed = p !== page;
  page = p;
  store.set("page", p);
  render(true, changed);
}

// ---------- accounts ----------
let showDisabled = store.get("showdisabled", "false") === "true";
// What was set here and the service does not say yet: shown at once, until the service says it too
// or refuses it (the service reads its settings again at its next turn).
const asked = {};
async function setting(values, ok, key) {
  for (const [k, v] of Object.entries(values)) asked[k] = { v, until: Date.now() + 180000 };
  adopt(S);
  render(true);
  return act(async () => {
    try { return await call("settings.set", { settings: values }); } catch (e) {
      for (const [k, v] of Object.entries(values)) if (asked[k] && asked[k].v === v) delete asked[k];
      throw e;
    }
  }, ok, { key });
}
function adopt(st, fresh) {
  for (const [k, a] of Object.entries(asked)) {
    if (fresh && (JSON.stringify(st.settings[k]) === JSON.stringify(a.v) || Date.now() > a.until)) delete asked[k];
    else st.settings[k] = a.v;
  }
  if (asked.display_names) for (const a of st.accounts) { const n = (asked.display_names.v[a.name] || "").trim(); a.label = n || a.email; a.has_alias = !!n; }
}
// A setting toggle showing a mark in its knob, explained by its tooltip (no label).
function followToggle(key, mark, tip) {
  return el("label", { class: "toggle auto mark-toggle", "data-k": key, "data-tip": tip },
    el("input", { type: "checkbox", role: "switch", checked: !!S.settings[key], "aria-label": tip, onchange: (ev) => setting({ [key]: ev.currentTarget.checked }) }),
    el("span", { class: "tg" }, el("span", { class: "knob" }, mark)));
}
const HUES = ["#7c5cff", "#0ea5c6", "#e0559b", "#5b7cfa", "#c2410c"];
const hueOf = (name) => HUES[Math.max(0, S.accounts.findIndex((a) => a.name === name)) % HUES.length];
// A bar's colour follows its fill (OKLCH hues): green, yellow, orange, red.
const HUE_STOPS = [[0, 150], [50, 122], [75, 92], [90, 58], [100, 27]];
function levelHue(p) {
  p = Math.max(0, Math.min(100, p));
  for (let i = 1; i < HUE_STOPS.length; i++) {
    const [p1, h1] = HUE_STOPS[i], [p0, h0] = HUE_STOPS[i - 1];
    if (p <= p1) return Math.round(h0 + (h1 - h0) * ((p - p0) / (p1 - p0)));
  }
  return HUE_STOPS[HUE_STOPS.length - 1][1];
}
function meter(name, w, th, offText) {
  if (!w) {
    return el("div", { class: "meter off", "data-k": name }, el("div", { class: "m-top" }, el("span", { class: "m-name", text: name }), el("span", { class: "na", text: offText })), el("div", { class: "track" }));
  }
  const h = levelHue(w.percent);
  return el("div", { class: "meter", "data-k": name },
    el("div", { class: "m-top" }, el("span", { class: "m-name", text: name }),
      el("span", { class: "m-val", style: w.percent >= 70 ? `color:oklch(var(--lvl-tl) var(--lvl-c) ${h})` : null }, String(Math.round(w.percent)), el("small", { text: " %" }))),
    el("div", { class: "track" }, el("div", { class: "fill", style: `width:${Math.min(100, Math.max(w.percent, 1.5))}%;--h:${h}` }),
      el("span", { class: "cut", style: `left:${Math.min(99.5, th)}%`, "data-tip": tr("threshold_tip", { p: th }) })),
    el("div", { class: "mt-foot" }, el("span", { text: w.resets_at && new Date(w.resets_at) > Date.now() ? tr("resets_on", { t: fmtWhen(w.resets_at) }) : "" })));
}
let cardZ = 2;
const reread = () => act(() => call("reread"), rereadSaid, { key: "reread", doing: tr("doing_reread") });
// How a re-read went, account by account when some could not be read.
function rereadSaid(r) {
  // An account with its error, or its name alone: its card then has the error.
  const bad = ((r && r.failed) || []).map((x) => (x.account ? x : { account: x, error: (acct(x) || {}).usage_error || "" })), held = (r && r.held) || [];
  if (bad.length) {
    const why = new Map();
    for (const x of bad) { const t = usageError(x.error, acct(x.account) || {}); why.set(t, [...(why.get(t) || []), lab(x.account)]); }
    return { bad: [...why].map(([t, who]) => tr("reread_failed", { a: who.join(", ") }) + " " + t).join(" "), detail: bad.map((x) => x.error).join("\n") };
  }
  if (held.length) return { bad: tr("reread_held", { a: held.map((x) => lab(x.account)).join(", "), t: fmtWhen(held[0].until_ms) }) };
  return tr("reread_ok");
}
const switchTo = (a, follow) => act(() => call("switch", { to: a.name, ...follow }), tr("switched", { a: a.label }), { key: "switch:" + a.name, doing: tr("doing_switch", { a: a.label }), account: a.name });
// The browser does it: how it ended comes with the state.
function switchWeb(a) {
  const since = Date.now() - 1000;
  act(async () => {
    await call("web.switch", { to: a.name });
    const end = await until((st) => {
      const w = st.web || {}, waits = w.web_hold && (w.web_pending || {}).to === a.name && w.web_hold;
      return w.account === a.name || waits || (st.events || []).find((e) => e.kind === "web.switch_failed" && e.at >= since);
    }, 45000);
    if (typeof end === "string") return end;
    if (end !== true) throw new Error((end && end.data && end.data.error) || "timeout");
    return null;
  }, (hold) => (hold ? owed("web", { to: a.name }, hold) : tr("ev_web_switched", { a: a.label })), { key: "web:" + a.name, doing: tr("web_switch_sent"), account: a.name });
}
const signInButton = (a, cls, text) => el("button", { class: cls, type: "button", disabled: runs("signin"), onclick: () => signIn(a, { by: "card" }) }, runs("signin:" + a.name) ? el("span", { class: "spinner" }) : icon("key"), tr(text));
function renderAccounts(root) {
  const st = S.settings;
  const live = S.accounts.filter((x) => rotationOf(st).includes(x.name) || x.place === "active").length;
  root.append(el("div", { class: "head" },
    el("div", {}, el("h1", { text: tr("tab_accounts") }),
      el("div", { class: "sub", text: trn(!st.auto_switch ? "accounts_sub_manual" : st.anticipate ? "accounts_sub_on" : st.switch_on_limit ? "accounts_sub_off" : "accounts_sub_manual", live, { p: st.threshold_percent }) })),
    el("div", { class: "head-actions" },
      webKnown() && S.accounts.length ? followToggle("web_follow", brandIcon("claude"), tr("follow_web_tip")) : null,
      webKnown() && S.accounts.length ? followToggle("cic_follow", icon("puzzle"), tr("follow_cic_tip")) : null,
      S.accounts.length > 1 ? followToggle("republish_artifacts", icon("file"), tr("follow_art_tip")) : null,
      el("button", { class: "icon-btn", type: "button", "aria-label": tr("add_account"), "data-tip": tr("add_account"), onclick: openAddAccount }, icon("plus")),
      S.accounts.length ? el("button", { class: "icon-btn" + (runs("reread") ? " spin" : ""), type: "button", "aria-label": tr("reread"), "data-tip": tr("reread"), disabled: runs("reread"), onclick: reread }, icon("refresh")) : null)));
  if (!S.accounts.length) {
    root.append(el("div", { class: "empty" },
      el("div", { class: "empty-ico" }, icon("user")),
      el("h2", { text: tr("empty_title") }), el("p", { text: tr("empty_body") }),
      S.claude_dir ? el("p", { class: "muted small", text: tr("empty_folder", { d: S.claude_dir }) }) : null,
      el("button", { class: "btn ink", type: "button", onclick: openAddAccount }, icon("plus"), tr("add_account"))));
    return;
  }
  const rot = rotationOf(st);
  // Accounts taken out of rotation (disabled in the settings) stay off the page unless asked.
  const disabled = orderedAccounts().filter((x) => !rot.includes(x.name) && x.place !== "active");
  const shown = orderedAccounts().filter((x) => showDisabled || !disabled.includes(x));
  // One account: a card of normal width rather than one stretched over the window.
  // Cards wrap onto more lines rather than getting too narrow, in balanced rows (4 → 2 × 2, 5 → 3 + 2).
  // With many accounts the page widens past its usual 1180 px, so a wide window shows them side by side.
  const n = Math.max(1, shown.length);
  const pad = matchMedia("(max-width: 680px)").matches ? 28 : 56; // #page-in's side padding
  const most = Math.max(1180 - 56, n * 340 + (n - 1) * 20);
  attr(root, "style", `max-width:${most + pad}px`);
  const width = Math.min(most, Math.max(260, (document.getElementById("page").clientWidth || 1000) - pad));
  const fit = Math.max(1, Math.floor((width + 20) / (290 + 20)));
  const rows = Math.ceil(n / Math.min(n, fit));
  const cols = Math.ceil(n / rows);
  const cards = el("div", { class: "cards" + (n === 1 ? " one" : ""), style: n > 1 ? `grid-template-columns: repeat(${cols}, minmax(0, 1fr))` : "" });
  const sessions = termSessions().length;
  for (const a of shown) {
    const active = a.place === "active";
    const wins = (a.usage && a.usage.windows) || [];
    const find = (n) => wins.find((w) => w.name === n);
    const is20x = /max_20x/.test(a.tier || "");
    // Where each Claude is (Claude Code, claude.ai, Claude in Chrome) shows as icons, top right.
    // A Claude Code sign-in lasts about 30 days: one that ended (a.ended, Claude Code's reason) is
    // signed out; one that ends within a few days (a.renew_by) is made again from the card.
    // On Windows, Claude Code may keep it where Claude Bascule does not reach it (a.credential_manager: who
    // turned that on): in use, and nothing to do with it here.
    const badges = a.credential_manager ? [el("span", { class: "badge warn", text: tr("credman_short") })]
      : a.place === "signed_out" ? [el("span", { class: "badge" + (a.ended ? " warn" : ""), text: tr(outOf(a)) })] : [];
    if (plan(a)) badges.push(el("span", { text: plan(a) }));
    if (a.exhausted && a.exhausted.until_ms > Date.now()) {
      // Out of some models only, it goes on with the others: which ones.
      const out = a.exhausted.windows || [], models = out.some((w) => ["five_hour", "seven_day"].includes(w)) ? [] : out;
      badges.push(el("span", { class: "badge warn", text: [...models.map(winName), tr("until", { t: fmtWhen(a.exhausted.until_ms) })].join(" · ") }));
    }
    if (!rot.includes(a.name)) badges.push(el("span", { text: tr("out_rot") }));
    const inRot = rot.includes(a.name);
    const more = menuButton("moreV", () => [
      !active && a.place === "resting" ? { icon: "swap", label: tr("switch_here"), disabled: runs("switch"), onClick: () => confirmSwitch(a) } : null,
      { icon: "refresh", label: tr("reread"), disabled: runs("reread"), onClick: reread },
      { icon: "pencil", label: tr("rename"), onClick: () => openRename(a) },
      { icon: "smile", label: tr("change_icon"), onClick: () => openIconPicker(a) },
      { icon: "download", label: tr("export_account"), onClick: () => exportAccounts([a.name]) },
      webCan(a) ? { icon: "globe", label: tr("web_switch"), onClick: () => switchWeb(a) } : null,
      cicCan(a) ? { icon: "puzzle", label: tr("cic_switch"), tip: S.web.cic_follows_site ? null : tr("cic_move_cost"), onClick: () => startCic(a) } : null,
      a.credential_manager ? null : { icon: "key", label: a.place === "signed_out" && !a.ended ? tr("sign_in") : tr("sign_in_again"), disabled: runs("signin"), onClick: () => signIn(a, { by: "card" }) },
      "sep",
      { icon: "rotate", label: inRot ? tr("from_rot") : tr("to_rot"), onClick: () => {
        let next = inRot ? rotationOf(S.settings).filter((n) => n !== a.name) : [...rotationOf(S.settings), a.name];
        if (next.length === S.accounts.length && next.every((n, i) => n === S.accounts[i].name)) next = [];
        setting({ rotation: next }, tr("saved"));
      } },
      !active ? { icon: "trash", label: tr("remove_account"), danger: true, onClick: () => confirmRemove(a) } : null,
    ], "more");
    const tipSub = a.has_alias || a.label === a.email ? plan(a) : a.email;
    const head = el("div", { class: "c-head" },
      avatar(a),
      el("div", { class: "c-id" }, el("div", { class: "c-name ellipsis", text: a.label, "data-tip": a.label, "data-tip-sub": tipSub || null, ondblclick: () => openRename(a) }), el("div", { class: "c-state" }, badges)),
      el("div", { class: "c-top" }, whereIcons(a), more));
    const unread = tr(a.credential_manager || a.place === "signed_out" ? "unknown" : "not_read");
    const body = el("div", { class: "c-body" },
      meter(tr("w_five_hour"), find("five_hour"), thresholdFor("five_hour"), is20x ? tr("na") : a.usage ? tr("not_running") : unread),
      meter(tr("w_seven_day"), find("seven_day"), thresholdFor("seven_day"), a.usage ? tr("not_running") : unread),
      wins.filter((w) => !["five_hour", "seven_day"].includes(w.name)).map((w) => meter(winName(w.name), w, thresholdFor(w.name))));
    const gift = resetNotice(a);
    const rs = a.usage && a.usage.resets;
    const left = (rs ? (rs.grants || []) : []).reduce((n, g) => n + g.resets_left, 0);
    const resetsBtn = rs ? el("button", { class: "resets" + (left ? " has" : ""), type: "button", onclick: () => openResets(a) }, icon("gift"), left ? trn("resets", left) : tr("resets_none")) : el("span", {});
    const action = active ? el("span", { class: "muted", text: trn("active", sessions) })
      : a.place === "resting" ? el("button", { class: "btn ink", type: "button", disabled: runs("switch"), onclick: () => confirmSwitch(a) }, runs("switch:" + a.name) ? el("span", { class: "spinner" }) : icon("swap"), tr("switch_here"))
      : a.place !== "signed_out" ? null // not known yet: the service has just started
      : signInButton(a, "btn ink", a.ended ? "sign_in_again" : "sign_in");
    const err = a.barred ? el("div", { class: "err", text: tr("err_barred") })
      : a.no_plan && a.place !== "signed_out" ? el("div", { class: "err", text: tr(NO_PLAN[a.no_plan] || "err_plan_refused") })
      : a.usage_error && a.place !== "signed_out" ? el("div", { class: "err", text: usageError(a.usage_error, a), "data-tip": a.usage_error })
      : a.usage && isOld(a) ? el("div", { class: "err old", text: tr("numbers_read", { t: fmtSeen(a.usage.fetched_at) }) }) : null;
    // Its next sign-in (a.renew): under way, being checked, tried again later, or a minute of the user's
    // time. One renewed long before its end says nothing but that it runs.
    const rn = a.renew, going = rn && (rn.running || rn.hold === "check");
    const line = !rn || (a.ended === "replaced" && !rn.running && !rn.hold) ? null : rn.running ? el("span", { class: "renew-state" }, el("span", { class: "spinner" }), tr(rn.sitting ? "renew_sitting" : "renew_running"))
      : el("span", { class: "renew-state", text: rn.hold === "check" ? tr("renew_hold_check") : rn.hold === "later" ? tr("renew_hold_later", { t: rn.next_ms ? fmtWhen(rn.next_ms) : "…" }) : tr("renew_minute"), "data-tip": rn.error || null });
    const notice = a.credential_manager ? el("div", { class: "notice" }, el("span", { text: tr("credman_note") + (a.credential_manager === "person" ? " " + tr("credman_chosen") : "") }))
      : a.ended ? el("div", { class: "notice" }, el("span", { text: tr(a.ended === "replaced" ? "signin_replaced" : "signin_over") }), line)
      : a.renew_by && a.place !== "signed_out" ? el("div", { class: "notice" }, el("span", { text: tr("renew_ends", { d: fmtDeadline(a.renew_by) }) }), line,
        going ? null : signInButton(a, "btn", "sign_in_again"))
      : going ? el("div", { class: "notice" }, line) : null;
    // The card hovered last is on top; the one left behind finishes shrinking underneath it.
    cards.append(el("article", { class: "card" + (active ? " active" : ""), "data-k": a.name, style: `--hue:${hueOf(a.name)}`, onmouseenter: (ev) => { ev.currentTarget.style.zIndex = String(++cardZ); } },
      head, body, gift, notice, err, el("div", { class: "c-foot" }, resetsBtn, action)));
  }
  root.append(cards);
  if (disabled.length) {
    root.append(el("div", { class: "hidden-note" }, el("span", { class: "muted", text: trn("hidden", disabled.length) }),
      el("button", { class: "btn flat", type: "button", onclick: () => { showDisabled = !showDisabled; store.set("showdisabled", showDisabled); render(true); } }, showDisabled ? tr("hide_hidden") : tr("show_hidden"))));
  }
}
// When numbers were read: the hour today, the weekday and hour within a week, else the date.
const fmtSeen = (ms) => {
  const d = new Date(ms);
  if (d.toDateString() === new Date().toDateString()) return fmtTime(d);
  if (Date.now() - d < 6 * 86400000) return d.toLocaleString(lang, { weekday: "short", hour: "2-digit", minute: "2-digit" });
  return d.toLocaleString(lang, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
};
// Numbers nobody read again for two of their account's periods: the computer slept, or the service
// did not get to it.
function isOld(a) {
  const st = S.settings;
  const period = a.place === "active" ? st.active_poll_seconds * 1000 : st.reread_resting_minutes * 60000;
  return Date.now() - a.usage.fetched_at > 2 * period + 60000;
}
// Why Claude Code cannot use an account's plan (`no_plan`): what its profile says of it.
const NO_PLAN = { refused: "err_plan_refused", late: "err_plan_late", over: "err_plan_over" };
// A quota read failure in plain words (USAGE_ERRORS, i18n.js), with when the numbers shown were read
// (only the usage API's numbers are shown); the raw error stays in the tooltip. A refusal of
// Anthropic's can pass (an incident): only one that lasts (`refused`) asks for a new sign-in.
function usageError(e, a) {
  const t = a.usage ? fmtSeen(a.usage.fetched_at) : tr("read_never");
  const passes = a.refused === false && /refused \(HTTP/.test(e);
  return tr(passes ? "err_server" : (USAGE_ERRORS.find(([re]) => re.test(e)) || [])[1] || "err_other", { t });
}
// An account without a Claude Code sign-in: its own ended, or it was signed out (another one's took its place).
const outOf = (a) => (a.ended && a.ended !== "replaced" ? "signin_ended" : "signed_out");
// The three places an account can be in use, as icons in the card's top right corner: lit where
// it is, grey elsewhere (a click moves that one there at once), absent where it cannot go.
function whereIcons(a) {
  const w = S.web || {};
  const items = [
    { mark: icon("terminal"), on: a.place === "active", can: a.place === "resting",
      onTip: tr("where_cli_on"), offTip: a.place === "signed_out" ? tr(a.ended ? outOf(a) : "where_cli_signed_out") : tr("where_cli_off"),
      go: () => switchTo(a, { web: false, cic: false }) },
    webOn() && (webHas(a.name) || w.account === a.name) ? { mark: brandIcon("claude"), on: w.account === a.name, can: webCan(a),
      onTip: tr("where_web_on"), offTip: tr("where_web_off"),
      go: () => switchWeb(a) } : null,
    webOn() && (webHas(a.name) || w.cic_account === a.name) ? { mark: icon("puzzle"), on: w.cic_account === a.name, can: cicCan(a),
      onTip: tr("where_cic_on"), offTip: tr("where_cic_off") + (w.cic_follows_site ? "" : ". " + tr("cic_move_cost")),
      go: () => startCic(a) } : null,
  ].filter(Boolean);
  return el("div", { class: "where" }, items.map((it) => el("button", {
    class: "where-btn" + (it.on ? " on" : ""), type: "button", disabled: !it.on && !it.can,
    "data-tip": it.on ? it.onTip : it.offTip, "aria-label": it.on ? it.onTip : it.offTip,
    onclick: (e) => { e.stopPropagation(); if (!it.on && it.can) it.go(); } }, it.mark)));
}
// Switching to an account by hand: Claude Code, claude.ai and Claude in Chrome, each on or off.
function confirmSwitch(a) {
  // Where each of them is may change while the question is open: another switch, the browser.
  const rows = () => {
    const w = S.web || {}, now = acct(a.name) || a;
    return [{ key: "cli", mark: icon("terminal"), label: tr("sw_cli"), here: now.place === "active", can: now.place === "resting" },
      ...(webOn() && webHas(a.name) ? [{ key: "web", mark: brandIcon("claude"), label: "claude.ai", here: w.account === a.name, can: webCan(a) },
        { key: "cic", mark: icon("puzzle"), label: "Claude in Chrome", here: w.cic_account === a.name, can: cicCan(a) }] : [])];
  };
  const no = new Set(); // turned off here
  const on = () => rows().filter((r) => r.can && !no.has(r.key)).map((r) => r.key);
  // What becomes of the sessions a limit stopped: only the mod's are known, and resumed.
  const stopped = () => (["ok", "outdated"].includes(modState()) ? " " + tr(S.settings.auto_send ? "switch_body_auto" : "switch_body_ask") : "");
  // What the switch does to the sessions, only while Claude Code is part of it.
  const body = () => el("div", { class: "form" }, on().includes("cli") ? el("p", { text: tr("switch_body") + stopped() }) : null,
    el("div", { class: "sw-list" }, rows().map((r) => el("div", { class: "sw-row" + (r.can || r.here ? "" : " off"), "data-k": r.key, "data-tip": r.key === "cic" && r.can && !S.web.cic_follows_site ? tr("cic_move_cost") : null },
      el("span", { class: "sw-mark" }, r.mark), el("span", { class: "sw-label", text: r.label }),
      r.here ? el("span", { class: "chip live", text: tr("sw_here") })
        : toggle({ checked: r.can && !no.has(r.key), disabled: !r.can, onChange: (v) => { if (v) no.delete(r.key); else no.add(r.key); paint(); } })))));
  const actions = () => [
    { label: tr("cancel"), onClick: () => m.close() },
    { label: tr("switch_go"), primary: true, icon: "swap", disabled: !on().length, onClick: () => {
      const go = on();
      m.close();
      if (go.includes("cli")) switchTo(a, { web: go.includes("web"), cic: go.includes("cic") });
      else {
        if (go.includes("web")) switchWeb(a);
        if (go.includes("cic")) startCic(a);
      }
    } },
  ];
  const paint = () => { m.setBody(body()); m.setActions(actions()); };
  const m = modal({ title: tr("switch_title", { a: a.label }), body: body(), actions: actions(), about: a.name, follow: paint });
}
// A display name for an account (shown instead of its address); empty = the address.
function openRename(a) {
  const names = (S.settings && S.settings.display_names) || {};
  const input = el("input", { type: "text", value: names[a.name] || "", placeholder: a.email, maxlength: 60, spellcheck: "false" });
  const save = (m) => {
    const next = { ...names };
    const v = input.value.trim();
    if (v) next[a.name] = v; else delete next[a.name];
    m.close();
    setting({ display_names: next });
  };
  const m = modal({ title: tr("rename_title"), about: a.name, stays: (how) => how !== "cross" && input.value.trim() !== (names[a.name] || ""),
    body: el("div", { class: "form" }, el("p", { class: "muted", text: tr("rename_help", { e: a.email }) }), input), actions: [
      { label: tr("cancel"), onClick: (mm) => mm.close() },
      { label: tr("save"), primary: true, onClick: save },
    ] });
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") save(m); });
  input.select();
}
// Pick an icon for an account (or its initial); saved at once.
function openIconPicker(a) {
  const cur = iconOf(a.name) || "";
  const pick = (key, m) => {
    const icons = { ...((S.settings && S.settings.avatar_icons) || {}) };
    if (key) icons[a.name] = key; else delete icons[a.name];
    m.close();
    setting({ avatar_icons: icons });
  };
  const grid = el("div", { class: "icon-grid", role: "radiogroup" });
  const m = modal({ title: tr("icon_title", { a: a.label }), about: a.name, body: grid, actions: [] });
  const initial = (a.label || "?").replace(/[^\p{L}\p{N}]/gu, "").slice(0, 1).toUpperCase() || "?";
  grid.append(el("button", { class: "icon-tile letter" + (!cur ? " sel" : ""), type: "button", role: "radio", "aria-checked": String(!cur), "data-tip": tr("icon_initial"), onclick: () => pick("", m) }, initial));
  for (const key of Object.keys(AVATAR_ICONS)) {
    grid.append(el("button", { class: "icon-tile" + (key === cur ? " sel" : ""), type: "button", role: "radio", "aria-checked": String(key === cur), "aria-label": key, onclick: () => pick(key, m) }, avatarIcon(key)));
  }
}
// claude.ai in the browser (the Connector extension)
const webHas = (name) => ((S.web && S.web.sessions) || []).includes(name);
// The browser is reachable through the extension.
const webOn = () => !!(S.web && S.web.connected);
const webCan = (a) => !!(webOn() && webHas(a.name) && S.web.account !== a.name);
const cicMoving = (f) => !!f && ["waiting", "working", "check"].includes(f.stage);
const cicCan = (a) => !!(webOn() && webHas(a.name) && S.web.cic_account !== a.name && !cicMoving(S.web.cic_flow));
// What claude.ai (« web ») or Claude in Chrome (« cic ») still owes, and what it waits for: it goes on by itself.
function owed(what, p, hold) {
  const vars = { a: lab(p.to), b: browserName(S.web || {}), t: p.next_ms ? fmtWhen(p.next_ms) : "…" };
  const missing = what === "cic" && hold === "chrome" ? reachable() : null;
  const text = missing && !missing.ok ? missing.text : what === "web" ? known("web_hold_", hold, vars) : known("cic_hold_", hold, vars);
  return text + (p.error && hold === "later" ? ` ${sayError(p.error, p.to)}` : "");
}
// Where the browser stands: "on" (reachable now), "silent" (open, and its extension does not answer),
// "closed" (the Connector was there before: the browser is closed, or its extension is off), "new" (one
// that never had it), "none" (no browser that could have it).
function browserState() {
  const w = S.web || {};
  if (w.connected) return "on";
  if (w.silent) return "silent";
  if (w.known ?? !!(w.version || (w.sessions || []).length)) return "closed";
  return BROWSERS && !BROWSERS.some((b) => b.works !== false) ? "none" : "new";
}
const webKnown = () => webOn() || ["closed", "silent"].includes(browserState());
// The browser Claude Bascule works with, by its name.
const theBrowser = () => ((S && S.web && S.web.browser_name) || (BROWSERS && BROWSERS.length ? BROWSERS[0].name : "Chrome")).replace(/^(Google|Microsoft) /, "");
const OS_TIP = { linux: "guide_tip_linux", macos: "guide_tip_macos", windows: "guide_tip_windows" };

// Install guide for the browser extension: opens the browser's extensions page, says what to do on
// this system, and turns into "connected" by itself.
let guideModal = null, guideStatus = null;
async function openBrowserGuide() {
  const w = S.web || {};
  let list = [];
  try { list = await invoke("browsers"); } catch (e) { list = []; }
  BROWSERS = list;
  // A browser whose sandbox starts nothing outside it (Ubuntu's Snap Chromium) cannot reach Claude Bascule.
  const shut = list.filter((b) => b.works === false);
  list = list.filter((b) => b.works !== false);
  // The browser chosen in the settings, else the first found (Chrome first); picking another one
  // here saves it, and shows the folder that browser loads (a Flatpak browser has its own copy).
  const want = (S.settings && S.settings.browser) || "";
  let pick = list.find((b) => b.id === want) || list.find((b) => want && b.id.split("-")[0] === want.split("-")[0]) || list[0] || null;
  const steps = el("div", { class: "steps web-steps" });
  const choose = (b) => { pick = b; paint(); setting({ browser: b.id }); };
  const paint = () => {
    const path = pick ? pick.extension_dir : w.extension_dir;
    draw(steps, el("div", { class: "step" }, el("span", { class: "sn", text: "1" }), el("div", {}, el("div", { class: "st", text: tr("guide_s1") }),
        list.length > 1 ? el("div", { class: "path-row" }, list.map((b) => el("button", { class: "btn" + (b === pick ? " ink" : " flat"), type: "button", "aria-pressed": b === pick ? "true" : "false", onclick: () => choose(b) }, b.name))) : null,
        // Chrome opens a blank tab for chrome://extensions given on its command line: the address
        // is copied, to paste into the tab the button opens.
        pick ? el("div", { class: "path-row" }, el("code", { class: "path", text: pick.page }),
          el("button", { class: "btn" + (list.length > 1 ? "" : " ink"), type: "button", onclick: () => { copyText(pick.page, "guide_addr_copied"); invoke("open_extensions_page", { id: pick.id }).catch(complain); } }, icon("globe"), tr("guide_open", { b: pick.name }))) : null)),
      el("div", { class: "step" }, el("span", { class: "sn", text: "2" }), el("div", { class: "st", text: tr("guide_s2") })),
      el("div", { class: "step" }, el("span", { class: "sn", text: "3" }), el("div", {}, el("div", { class: "st", text: tr("guide_s3") }),
        path ? el("div", { class: "path-row" }, el("code", { class: "path", text: path }),
          el("button", { class: "btn", type: "button", onclick: () => copyText(path) }, icon("check"), tr("guide_copy")),
          el("button", { class: "btn flat", type: "button", onclick: () => invoke("open_folder", { path }).catch(complain) }, icon("folder"), tr("web_open_folder"))) : el("div", { class: "muted", text: tr("web_no_folder") }),
        el("div", { class: "muted small", text: tr(OS_TIP[S.platform] || "guide_tip_linux") }))));
  };
  if (list.length) paint();
  guideStatus = el("div", { class: "guide-status" });
  const body = el("div", { class: "guide" },
    el("p", { class: "muted", text: tr("guide_intro") }),
    list.length ? null : el("p", { text: tr("guide_none") }),
    shut.map((b) => el("p", { class: "muted small", text: tr("guide_shut", { b: b.name }) })),
    list.length ? steps : null,
    guideStatus);
  guideModal = modal({ title: tr("guide_title"), body, wide: true, actions: [{ label: tr("close"), onClick: (m) => m.close() }], onClose: () => { guideModal = null; guideStatus = null; } });
  paintGuideStatus();
}
function paintGuideStatus() {
  if (!guideStatus) return;
  const w = S.web || {};
  draw(guideStatus, w.connected ? el("div", { class: "ok-line" }, icon("check"), tr("guide_ok", { b: browserName(w) }))
    : browserState() === "none" ? null : el("div", { class: "wait" }, el("span", { class: "spinner" }), tr("guide_wait")));
}
async function copyText(text, said) {
  try { await navigator.clipboard.writeText(text); } catch (e) {
    const from = document.activeElement, t = el("textarea", { style: "position:fixed;opacity:0", value: text });
    document.body.append(t);
    t.select();
    const ok = document.execCommand("copy");
    t.remove();
    if (from) from.focus({ preventScroll: true });
    if (!ok) { complain(e); return; }
  }
  toast(tr(said || "guide_copied"));
}

// Moving Claude in Chrome: Claude Bascule does it by itself. The window shows a move the user asked for; the
// guided steps (the user signs it out and in) only when they asked and nothing could do it unattended.
let cicModal = null, cicShown = 0;
// Whether Claude Bascule can press Claude in Chrome's buttons in the browser: ready, or the one gesture that is
// missing (« go »). Null where nothing is known of it.
function reachable() {
  const w = S.web || {};
  if (w.restarting) return { text: tr("ax_restarting"), busy: true };
  if (w.developer_off) {
    const b = (BROWSERS || []).find((x) => x.name === w.browser_name) || (BROWSERS || [])[0];
    return { text: tr("ax_developer"), ...(b && { key: "ax", icon: "globe", label: tr("guide_open"), go: () => { copyText(b.page, "guide_addr_copied"); invoke("open_extensions_page", { id: b.id }).catch(complain); } }) };
  }
  // Without its extension, or a browser to have it, there is something else to do first.
  if (!webKnown()) return null;
  switch (w.a11y) {
    case "ready": {
      // claude.ai wants to see a person: its page waits for them, or is theirs to open again.
      const p = w.cic_flow && w.cic_flow.stage === "check" ? w.cic_flow : w.cic_hold === "check" ? w.cic_pending : null;
      return p ? { theirs: true, text: owed("cic", { to: p.to }, "check"), key: "cic", icon: "puzzle", label: tr("cic_check_go"), go: () => startCic(acct(p.to) || { name: p.to, label: lab(p.to) }) }
        : { ok: true, text: tr("ax_ready") };
    }
    case "restart": return { text: tr("ax_restart"), note: tr("ax_restart_note"), key: "restart", icon: "refresh", label: tr("ax_restart_go"), go: restartBrowser };
    case "permission": return { text: tr("ax_permission"), key: "ax", icon: "check", label: tr("ax_allow"), go: () => act(() => call("a11y.prepare"), tr("ax_asked"), { key: "ax" }) };
    case "no_python": case "no_gi": case "no_bus": case "no_answer": return { text: tr("ax_" + w.a11y) };
    default: return null;
  }
}
const restartBrowser = () => act(() => call("browser.restart"), null, { key: "restart", doing: tr("ax_restarting") });
function startCic(a) {
  const says = (r) => {
    if (!r || r.mode !== "waits") return null;
    const reach = r.why === "chrome" ? reachable() : null;
    if (!reach || !reach.go) return owed("cic", { to: a.name }, r.why);
    // Asked for just now: the gesture that is missing is offered at once, and the move follows by itself.
    modal({ title: tr("cic_title", { a: a.label }), body: el("div", { class: "form" }, el("p", { text: reach.text }), reach.note ? el("p", { class: "muted", text: reach.note }) : null),
      actions: [{ label: tr("cancel"), onClick: (m) => m.close() }, { label: reach.label, primary: true, onClick: (m) => { m.close(); reach.go(); } }] });
    return null;
  };
  act(() => call("web.cic_begin", { to: a.name }), says, { key: "cic", doing: tr("cic_auto", { a: a.label }), account: a.name });
}
// Claude in Chrome's own buttons, in the person's language, and in English in case it is not the browser's.
const cicButton = (k) => (tr(k) === I18N.en[k] ? tr(k) : `${tr(k)} (${I18N.en[k]})`);
function cicView(f) {
  if (f.stage === "done") return el("div", { class: "ok-line" }, icon("check"), tr("cic_ok", { a: lab(f.to) }));
  if (f.stage === "failed") return el("div", { class: "form" }, el("p", { text: tr("cic_fail") }), el("p", { class: "muted", text: sayError(f.error || "?", f.to), "data-tip": f.error || null }));
  if (f.stage === "check") return el("div", { class: "wait" }, el("span", { class: "spinner" }), tr("cic_check", { a: lab(f.to), b: browserName(S.web || {}) }));
  if (f.mode === "auto") return el("div", { class: "upd" }, el("div", { class: "wait" }, el("span", { class: "spinner" }), tr("cic_auto", { a: lab(f.to) })),
    el("div", { class: "progress indeterminate" }, el("span")), el("p", { class: "muted small", text: tr("cic_auto_note") }));
  // The first step is Claude Bascule's: done once claude.ai says so itself.
  const there = S.web.account === f.to;
  return el("div", { class: "steps web-steps" },
    el("div", { class: "step", "data-k": "web" }, there ? el("span", { class: "sn done" }, icon("check")) : el("span", { class: "sn wait-sn" }, el("span", { class: "spinner" })),
      el("div", { class: "st", text: tr(there ? "cic_s1" : "cic_s1_wait", { a: lab(f.to) }) })),
    el("div", { class: "step", "data-k": "out" }, el("span", { class: "sn", text: "1" }), el("div", { class: "st", text: tr("cic_s2", { out: cicButton("cic_out") }) })),
    el("div", { class: "step", "data-k": "in" }, el("span", { class: "sn", text: "2" }), el("div", { class: "st", text: tr("cic_s3", { in: cicButton("cic_in"), ok: cicButton("cic_allow") }) })),
    el("div", { class: "wait" }, el("span", { class: "spinner" }), tr("cic_wait")));
}
function syncCic() {
  const f = S.web && S.web.cic_flow;
  // The service forgets a move 30 s after its end; one that failed stays here until it was read.
  if (!f) { if (cicModal && cicModal.stage !== "failed") cicModal.close(); return; }
  // Shown when a move the user asked for starts; one Claude Bascule makes on its own stays out of the way.
  if (!cicModal && cicMoving(f) && (f.by_user || f.mode !== "auto") && cicShown !== f.id) {
    cicShown = f.id;
    cicModal = modal({ title: tr("cic_title", { a: lab(f.to) }), body: cicView(f), actions: [], onClose: () => { cicModal = null; } });
    raise();
  }
  if (!cicModal) return;
  cicModal.stage = f.stage;
  cicModal.setBody(cicView(f));
  // The guided steps end by themselves, once claude.ai let Claude in Chrome in.
  cicModal.setActions(f.stage === "waiting" ? [{ label: tr("cancel"), onClick: () => act(() => call("web.cic_cancel")) }]
    : f.stage === "check" ? [{ label: tr("close"), onClick: (m) => m.close() }, { label: tr("cic_check_go"), primary: true, onClick: () => act(() => call("web.cic_begin", { to: f.to })) }]
    : f.stage === "working" ? [{ label: tr("close"), onClick: (m) => m.close() }]
    : f.stage === "failed" ? [{ label: tr("close"), onClick: (m) => m.close() }, { label: tr("cic_retry"), primary: true, onClick: (m) => { m.close(); startCic(acct(f.to) || { name: f.to, label: f.to }); } }]
    : [{ label: tr("close"), primary: true, onClick: (m) => m.close() }]);
  // A move Claude Bascule did on its own closes by itself once done.
  if (f.stage === "done" && f.mode === "auto" && !cicModal._closing) { cicModal._closing = true; const m = cicModal; setTimeout(() => m.close(), 2500); }
}
// By the service's own knowledge (Brave says it is Chrome), else by what the browser says it is.
function browserName(w) {
  if (w.browser_name) return theBrowser();
  const ua = w.browser || "";
  return /Edg\//.test(ua) ? "Edge" : /OPR\//.test(ua) ? "Opera" : /Vivaldi/.test(ua) ? "Vivaldi" : /Chrome\//.test(ua) ? "Chrome" : tr("web_browser");
}
function confirmRemove(a) {
  // Claude Code may come to use it while the question is open.
  const used = () => (acct(a.name) || a).place === "active";
  const body = () => el("p", { text: tr(used() ? "e_in_use" : "remove_body") });
  const actions = () => [
    { label: tr("cancel"), onClick: () => m.close() },
    { label: tr("remove_go"), primary: true, danger: true, icon: "trash", disabled: used(), onClick: () => { m.close(); act(() => call("accounts.remove", { name: a.name }), tr("removed"), { key: "remove:" + a.name, account: a.name }); } },
  ];
  const m = modal({ title: tr("remove_title", { a: a.label }), about: a.name, body: body(), actions: actions(), follow: () => { m.setBody(body()); m.setActions(actions()); } });
}
// ---------- backups ----------
// A JSON file with accounts, their name, icon, rotation and claude.ai session (never Claude
// Code's tokens: each computer keeps its own sign-in). Written by the service in Downloads.
async function exportAccounts(names) {
  const r = await act(() => call("accounts.export", names.length ? { names } : {}), null, { key: "export", doing: tr("doing_export") });
  if (!r) return;
  const one = r.accounts === 1, small = (text) => el("p", { class: "muted small", text });
  const none = (r.without_cli || []).map(lab);
  modal({ title: tr("export_title"), body: el("div", { class: "form" },
    el("p", { text: trn("export_done", r.accounts) }), el("div", { class: "path", text: r.path }),
    r.with_web < r.accounts ? small(tr(one ? "export_no_web_one" : "export_no_web_other")) : null,
    none.length ? small(tr("export_no_cli", { a: none.join(", ") })) : null,
    small(tr(one ? "export_warn_one" : "export_warn_other")),
    none.length < r.accounts ? small(tr("export_cli")) : null),
  actions: [
    { label: tr("close"), onClick: (m) => m.close() },
    { label: tr("show_folder"), primary: true, icon: "folder", onClick: (m) => { invoke("open_folder", { path: r.dir }).catch(complain); m.close(); } },
  ] });
}
function importBackup() {
  const input = el("input", { type: "file", accept: ".json,application/json", style: "display:none" });
  input.addEventListener("change", async () => {
    const f = input.files && input.files[0];
    input.remove();
    if (!f) return;
    const r = await act(async () => call("accounts.import", { data: await f.text() }), null, { key: "import", doing: tr("doing_import") });
    if (!r) return;
    await refresh();
    showImport(r);
  }, { once: true });
  document.body.append(input);
  input.click();
}
// What the import found: a sign-in is told as restored once Anthropic answered it. An account that has none
// now (none in the file, one that ended or was renewed since) can be signed in from here.
function showImport(r) {
  let m = null;
  const signedOut = (x) => (acct(x.name) || {}).place === "signed_out";
  const rows = r.accounts.map((x) => {
    const a = acct(x.name) || { name: x.name, label: x.name };
    const said = x.status === "refused" ? [tr("import_bad_entry")] : [known("imp_cli_", x.cli), known("imp_web_", x.web)];
    return el("div", { class: "acct-item imp-item" }, avatar(a, "sm"),
      el("div", { class: "imp-text" }, el("span", { class: "em ellipsis", text: a.label, "data-tip": a.email || "", "data-tip-sub": x.error || null }),
        said.map((text) => el("span", { class: "muted small", text }))),
      el("span", { class: "chip" + (x.status === "added" ? " live" : ""), text: known("import_", x.status) }),
      signedOut(x) ? el("button", { class: "btn ink", type: "button", onclick: () => { m.close(); signIn(a, { by: "import" }); } }, icon("key"), tr("sign_in")) : el("span"));
  });
  const body = rows.length
    ? el("div", { class: "form" }, r.active ? el("p", { text: tr("import_active", { a: lab(r.active) }) }) : null, el("div", { class: "acct-list" }, rows),
      r.accounts.some(signedOut) ? el("p", { class: "muted small", text: tr("import_login_note") }) : null)
    : el("p", { text: tr("import_none") });
  m = modal({ title: tr("import_title"), body, actions: [{ label: tr("close"), primary: true, onClick: (mm) => mm.close() }] });
}
function openAddAccount() {
  const input = el("input", { type: "email", placeholder: tr("add_ph"), autocomplete: "off", spellcheck: "false" });
  const wrong = el("p", { class: "bad-text", text: tr("e_email") });
  wrong.hidden = true;
  const bad = (on) => { wrong.hidden = !on; input.classList.toggle("bad", on); if (on) input.focus(); };
  const go = async (m) => {
    const email = input.value.trim();
    if (!/^[^\s@]+@[^\s@]+$/.test(email)) { bad(true); return; }
    const r = await act(() => call("accounts.add", { email }), null, { key: "add" });
    if (!r) return;
    m.close();
    signIn({ name: r.name, label: email }, { only: true, by: "add" });
  };
  input.addEventListener("input", () => bad(false));
  const m = modal({ title: tr("add_title"), stays: (how) => how !== "cross" && !!input.value.trim(), body: el("div", { class: "form" }, el("p", { class: "muted", text: tr("add_body") }), input, wrong,
    el("button", { class: "btn flat add-import", type: "button", onclick: () => { m.close(); importBackup(); } }, icon("upload"), tr("import_backup"))), actions: [
    { label: tr("cancel"), onClick: (mm) => mm.close() },
    { label: tr("add_go"), primary: true, onClick: go },
  ] });
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") go(m); });
}
// The Claude Code mod: where it stands. The service installs it by itself.
function modState() {
  const cm = (S && S.claude_mod) || {};
  const st = cm.status;
  if (!st) return "checking";
  if (!st.claude) return "no_claude";
  if (!st.supported) return "old_claude";
  if (!st.installed) return "absent";
  if (!st.enabled) return "off";
  if (st.error) return "broken";
  return st.current ? "ok" : "outdated";
}
async function modAction(method, done) {
  if (running.has("mod")) return;
  // What Claude Code answered stays as it said it; anything else is Claude Bascule's.
  const why = (e) => { const said = sayError(e); return said.includes(String(e)) ? tr("mod_failed", { e: String(e) }) : said; };
  running.add("mod");
  done();
  const line = toast(tr(method === "mod.remove" ? "mod_removing" : "mod_installing"), "run");
  try { await call(method); line.set(tr(method === "mod.remove" ? "mod_removed" : "mod_installed")); } catch (e) { line.set(why(e), "bad", String(e)); }
  running.delete("mod");
  await refresh();
  done();
}
function notesView(md) {
  const box = el("div", { class: "notes" });
  let list = null;
  for (const raw of String(md || "").split(/\r?\n/)) {
    const line = raw.replace(/\*\*(.+?)\*\*/g, "$1").replace(/\[([^\]]+)\]\([^)]+\)/g, "$1").replace(/`([^`]+)`/g, "$1").trim();
    if (!line) { list = null; continue; }
    if (/^Install or update/.test(line)) continue;
    if (/^#\s/.test(line)) { list = null; box.append(el("div", { class: "notes-ver", text: line.replace(/^#\s*/, "") })); continue; }
    if (/^#{2,6}\s/.test(line)) {
      list = null;
      const h = line.replace(/^#+\s*/, "");
      const k = { "New": "notes_new", "Fixes": "notes_fixes", "Faster": "notes_faster", "Breaking changes": "notes_breaking", "Other changes": "notes_other" }[h];
      box.append(el("h5", { text: k ? tr(k) : h }));
      continue;
    }
    if (/^[-*]\s/.test(line)) { if (!list) { list = el("ul"); box.append(list); } list.append(el("li", { text: line.slice(2) })); continue; }
    list = null;
    box.append(el("p", { text: line }));
  }
  return box;
}
// The update: what is new, then an installing state the window cannot leave (the installer
// closes and reopens the app), whether the user asked for it or the service installs it on its own.
// It ends with « updated to X », once, in a window of that version, or with why it did not install.
function updHero(title, sub) {
  return el("div", { class: "upd-hero" }, el("div", { class: "mark big", "aria-hidden": "true" }, el("span", { class: "glyph" })),
    el("div", { class: "upd-hero-t" }, el("div", { class: "upd-v", text: title }), el("div", { class: "muted", text: sub })));
}
let updating = null; // { m, to, at }: the dialog of the update being installed
function openUpdate() {
  // What the service knew may be an hour old: look again before offering.
  const m = modal({ title: tr("update_avail_title"), body: el("div", { class: "wait" }, el("span", { class: "spinner" }), tr("update_checking")), actions: [] });
  call("update.check").catch((e) => ({ error: String(e) })).then((fresh) => {
    if (!modals.includes(m)) return;
    m.close();
    // A check that failed takes nothing back of what was known.
    if (fresh && fresh.error && !fresh.latest) fresh = { ...S.update, error: fresh.error };
    if (fresh) S.update = fresh;
    if (S.update && S.update.available && S.update.latest) showUpdate();
    else if (fresh && fresh.error) modal({ title: tr("update_avail_title"), body: el("p", { text: sayUpdate(fresh.error), "data-tip": fresh.error }), actions: [{ label: tr("close"), onClick: (mm) => mm.close() }, { label: tr("retry"), primary: true, onClick: (mm) => { mm.close(); openUpdate(); } }] });
    else modal({ title: tr("update_none_title"), body: el("p", { text: tr("update_none", { v: (fresh || {}).current || "" }) }), actions: [{ label: tr("close"), primary: true, onClick: (mm) => mm.close() }] });
  });
}
function showUpdate(why) {
  const up = S.update || {};
  // The last try of that very version, when it did not end well.
  why = why || (up.failed && up.failed.to === up.latest && up.failed.failed);
  // Closed once there is nothing left to ask: the service installs it, or it is installed.
  const follow = () => { const { installing: now, installed } = S.update || {}; if (now || (installed && installed.to === up.latest)) m.close(); };
  const m = modal({ title: tr("update_avail_title"), follow, body: el("div", { class: "upd" },
    updHero(`Claude Bascule ${up.latest}`, why ? tr("update_failed") : tr("update_body", { c: up.current })),
    why ? el("p", { class: "muted small", text: sayUpdate(why), "data-tip": why }) : up.error ? el("p", { class: "muted small", text: sayUpdate(up.error), "data-tip": up.error }) : null,
    up.notes && !why ? el("div", { class: "upd-notes" }, el("div", { class: "upd-h", text: tr("update_notes") }), notesView(up.notes)) : null), actions: [
    { label: tr("update_later"), onClick: () => m.close() },
    { label: why ? tr("retry") : tr("update_go"), primary: true, icon: "download", onClick: async () => {
      m.close();
      installing(up.latest);
      // The service does it; without one that answers, the window's program does.
      try { await invoke("apply_update", { version: up.latest }); } catch (e) { if (updating) notInstalled(String(e)); }
      refresh();
    } },
  ] });
}
function installing(to, auto) {
  if (updating) return;
  const m = modal({ title: tr("update_installing_title"), actions: [], body: el("div", { class: "upd" },
    updHero(tr("update_installing", { v: to }), tr("update_restart_note")),
    el("div", { class: "progress indeterminate", role: "progressbar", "aria-label": tr("update_installing_title") }, el("span"))) });
  m.setClosable(false);
  updating = { m, to, auto, at: Date.now(), seen: false };
}
function notInstalled(why) {
  const { m, to, auto } = updating;
  m.close();
  updating = null;
  // One the service started on its own is tried again on its own: said, not asked.
  if (auto) toast(tr("update_failed_auto", { v: to }), "bad", why); else { raise(); showUpdate(why); }
}
const INSTALL_LIMIT = 21 * 60000; // the service gives an installer 20 minutes
function updateNotices(st) {
  const up = st.update || {};
  const done = up.installed;
  // Said by a window of that version: this one may be the old one, about to be closed.
  if (done && done.at_ms && String(done.at_ms) !== store.get("updated_seen", "") && (!version || version === done.to)) {
    store.set("updated_seen", String(done.at_ms));
    toast(tr("updated_to", { v: done.to }));
  }
  if (up.installing) { installing(up.installing, true); updating.seen = true; return; }
  if (!updating) return;
  if (done && done.to === updating.to) { updating.m.close(); updating = null; return; }
  const bad = up.failed && up.failed.to === updating.to && up.failed.at_ms >= updating.at - 1000 && (up.failed.failed || up.failed.why);
  if (bad || updating.seen || Date.now() - updating.at > INSTALL_LIMIT) notInstalled(bad || "the installer stopped");
}
// ---------- offered resets ----------
// Which windows a reset refills (Anthropic's names; the models' weeks have one for all), how full the
// fullest is, and whether the person can use it: one kept for a limit serves once one is reached, and none
// serves at a limit it does not refill.
const MODELS_WEEK = "seven_day_overage_included";
const modelsWindow = (w) => w.startsWith("model:") || ["seven_day_opus", "seven_day_sonnet"].includes(w);
const refills = (g, w) => !g.clears.length || g.clears.includes(w) || (modelsWindow(w) && g.clears.includes(MODELS_WEEK));
const windowsOf = (a) => (a.usage && a.usage.windows) || [];
const refilled = (a, g) => windowsOf(a).filter((w) => refills(g, w.name));
const fullest = (a, g) => Math.round(Math.max(0, ...refilled(a, g).map((w) => w.percent)));
const endOf = (g) => (g.ends_at ? new Date(g.ends_at).getTime() : Infinity);
const limitsMet = (a) => [...new Set([...windowsOf(a).filter((w) => w.percent >= 100).map((w) => w.name), ...((a.exhausted && a.exhausted.windows) || [])])];
const misses = (a, g) => limitsMet(a).length > 0 && !limitsMet(a).some((w) => refills(g, w));
const canUse = (a, g) => !!g.id && g.resets_left > 0 && !g.paused && endOf(g) > Date.now() && !["signed_out", "unknown"].includes(a.place) && !a.no_plan
  && !misses(a, g) && (g.usable_now || (g.use_requires_limit && limitsMet(a).length > 0));
const clearName = (c) => ({ five_hour: tr("clear_five_hour"), seven_day: tr("clear_seven_day"), [MODELS_WEEK]: tr("clear_model_week") })[c] || winName(c);
// Those with a name people know: an offer also lists limits of other programs, by their technical names.
const clearNames = (cs) => {
  const named = cs.filter((c) => c === MODELS_WEEK || c.startsWith("model:") || I18N.en["w_" + c]);
  return [...new Set((named.length ? named : cs).map(clearName))];
};
const usingReset = () => runs("reset") || S.accounts.some((x) => x.reset && x.reset.running);
const useButton = (a, g, cls) => el("button", { class: "btn" + cls, type: "button", disabled: usingReset(), onclick: () => confirmReset(a, g) }, icon("gift"), tr("reset_use"));
// On the card of an account at its limit, or about to be: the reset that gives it room for everything,
// the first to end; or how the one being used goes.
function resetNotice(a) {
  const c = a.reset;
  if (c && c.running) return el("div", { class: "notice" }, el("span", { class: "renew-state" }, el("span", { class: "spinner" }), tr(c.checking ? "reset_checking" : "reset_running", { a: a.label })));
  const full = windowsOf(a).filter((w) => w.percent >= thresholdFor(w.name)).map((w) => w.name);
  const all = ((a.usage && a.usage.resets && a.usage.resets.grants) || []).filter((g) => canUse(a, g) && full.every((w) => refills(g, w)));
  const g = full.length ? all.sort((x, y) => endOf(x) - endOf(y))[0] : null;
  if (!g && !c) return null;
  const offer = g ? [tr("reset_offer"), g.ends_at ? tr("r_until", { d: fmtDate(g.ends_at) }) : null].filter(Boolean).join(" · ") : null;
  return el("div", { class: "notice gift" }, c ? el("span", { text: tr("reset_unsure") }) : null, offer ? el("span", { text: offer }) : null, g ? useButton(a, g, "") : null);
}
function openResets(a) {
  const body = () => {
    const now = acct(a.name) || a;
    const list = el("div", { class: "grants" });
    for (const g of [...((now.usage && now.usage.resets && now.usage.resets.grants) || [])].sort((x, y) => y.resets_left - x.resets_left)) {
      const used = g.resets_left === 0;
      const when = used ? tr("r_used") : g.paused ? tr("r_paused") : misses(now, g) ? tr("r_misses") : g.usable_now ? tr("r_now") : g.use_requires_limit ? tr("r_at_limit") : tr("r_later");
      list.append(el("div", { class: "grant" + (g.usable_now && !used ? " now" : "") + (used ? " used" : ""), "data-k": g.id || g.label },
        el("span", { class: "gn", text: `${g.resets_left}/${g.resets_total}` }),
        el("div", {}, el("div", { class: "gl", text: g.clears && g.clears.length ? tr("r_clears", { c: clearNames(g.clears).join(", ") }) : g.label, "data-tip": g.label || null }),
          el("div", { class: "gd", text: [when, g.ends_at ? tr("r_until", { d: fmtDate(g.ends_at) }) : null].filter(Boolean).join(" · ") })),
        canUse(now, g) ? useButton(now, g, " ink") : null));
    }
    const mode = tr("use_" + (S.settings.use_resets || "ask"));
    return el("div", { class: "form" }, list, el("p", { class: "muted small" }, `${tr("s_use_resets")} : `, el("a", { href: "#", "data-tip": tr("settings"),
      onclick: (ev) => { ev.preventDefault(); m.close(); openSettings("accounts", ["use_resets"]); } }, mode)));
  };
  const m = modal({ title: tr("resets_title", { a: a.label }), about: a.name, body: body(), follow: () => m.setBody(body()), actions: [{ label: tr("close"), onClick: () => m.close() }] });
}
// One confirmation: what starts again, how many are left and until when, and what would be wasted.
function confirmReset(a, g) {
  for (const m of [...modals]) m.close();
  const its = refilled(a, g), left = 100 - fullest(a, g);
  const what = its.length ? its.map((w) => `${winName(w.name)} (${Math.round(w.percent)} %)`) : clearNames(g.clears);
  modal({ title: tr("reset_title", { a: a.label }), about: a.name,
    body: el("div", { class: "form" }, el("p", { text: tr("reset_body", { c: what.join(", ") || g.label }) }),
      left > 0 ? el("p", { class: "caution", text: tr("reset_waste", { p: left }) }) : null,
      el("p", { class: "muted", text: [trn("resets", g.resets_left), g.ends_at ? tr("r_until", { d: fmtDate(g.ends_at) }) : null].filter(Boolean).join(" · ") }),
      el("p", { class: "muted", text: tr("reset_once") })),
    actions: [{ label: tr("cancel"), onClick: (m) => m.close() }, { label: tr("reset_go"), primary: true, ends: true, icon: "gift", onClick: (m) => { m.close(); useReset(a, g); } }] });
}
// The service does it, and its state says how it ended. Without a clear answer from Anthropic it takes
// minutes: the card then says where it is.
function useReset(a, g) {
  const since = Date.now() - 1000;
  const over = (st) => (st.events || []).find((e) => ["reset.used", "reset.failed"].includes(e.kind) && e.at >= since && (e.data || {}).account === a.name);
  act(async () => {
    await call("reset.use", { account: a.name, grant: g.id });
    const end = await until(over, 60000);
    if (end && end.kind === "reset.failed") throw new Error("reset: " + end.data.why);
    return end;
  }, (end) => tr(end ? "reset_done" : ((acct(a.name) || {}).reset || {}).checking ? "reset_checking" : "reset_running", { a: a.label }), { key: "reset:" + a.name, doing: tr("reset_running"), account: a.name });
}

// ---------- sign-in ----------
// Sign in again: one window opens in the browser, for `a` first, then for the other accounts whose
// sign-in ends soon (`only`: an account just added). The user signs in to claude.ai there, Claude
// Bascule does the rest. Where the browser has no Connector, they sign `a` in by hand.
async function signIn(a, { only = false, by = "window" } = {}) {
  if (runs("signin") || (a && signingIn(a))) return;
  const said = (r) => {
    if (r.mode === "auto") return tr("sit_opens", inBrowser());
    return r.mode === "manual" && ["connector", "start"].includes(r.why) ? { bad: tr("sit_by_hand") } : null;
  };
  const r = await act(() => call("renew.start", { account: a ? a.name : null, only, by }), said, { key: "signin:" + (a ? a.name : ""), doing: tr("login_opening"), account: a ? a.name : null });
  if (r && r.mode === "manual") startLogin((a && a.name === r.account && a) || acct(r.account) || a);
}
// The dialog of a sign-in of this account is open, and the sign-in under way.
const signingIn = (a) => !!login && login.account === a.name && ["starting", "running"].includes(login.stage);
// The dialog of a sign-in by hand. Claude Code opens its page in the browser and finishes by itself
// once the person signed in there: the dialog says so and waits. The page's address and the field
// for a code are for when that page did not open.
let login = null; // { m, account, label, stage: starting, running, done or failed, code, more, why, said }
function startLogin(a) {
  if (signingIn(a)) return; // a second press would cut it
  if (login) login.m.close();
  const me = login = { account: a.name, label: a.label, stage: "starting", code: "", more: false };
  const under = () => me.stage === "starting" || me.stage === "running";
  me.m = modal({ title: tr("login_title", { a: a.label }), body: null, stays: (how) => how !== "cross" && under(),
    onClose: () => {
      if (under()) { me.stopped = true; call("login.cancel", { account: me.account }).catch(() => {}); }
      if (login === me) login = null;
    } });
  beginLogin(me);
}
async function beginLogin(me) {
  Object.assign(me, { stage: "starting", code: "", more: false, why: null, said: null, lost: 0 });
  paintLogin(me);
  try {
    await call("login.start", { account: me.account });
    if (me.stopped) call("login.cancel", { account: me.account }).catch(() => {}); // closed before it had started
    me.stage = "running";
    setTimeout(() => { if (me.stage === "running" && !me.more) { me.more = true; paintLogin(me); } }, 60000);
  } catch (e) { me.stage = "failed"; me.why = String(e); }
  paintLogin(me);
  refresh();
}
function renderLogin() {
  const me = login, lg = S.login || {};
  if (!me) return;
  if (me.stage === "running") {
    if (lg.account === me.account && lg.status) {
      Object.assign(me, { lost: 0, url: lg.url, opened: lg.opened !== false, said: lg.said || null });
      if (lg.status === "done") me.stage = "done";
      else if (lg.status !== "running") { me.stage = "failed"; me.why = lg.message || lg.status; }
    } else if (me.lost++) {
      // The service knows of no such sign-in any more: it was started again meanwhile.
      me.stage = "failed";
      me.why = "the sign-in was cut";
    } else setTimeout(refresh, 1500);
  }
  paintLogin(me);
}
function paintLogin(me) {
  if (login !== me) return;
  const wait = (key) => el("div", { class: "wait" }, el("span", { class: "spinner" }), tr(key));
  const said = me.said ? el("p", { class: "muted small", text: tr("login_said", { m: me.said }) }) : null;
  if (me.stage === "starting") { me.m.setBody(wait("login_opening")); me.m.setActions([{ label: tr("cancel"), ends: true, onClick: (m) => m.close() }]); return; }
  if (me.stage === "done") {
    me.m.setBody(el("p", { text: tr("login_done", { a: lab(me.account) || me.label }) }));
    me.m.setActions([{ label: tr("close"), primary: true, onClick: (m) => m.close() }]);
    return;
  }
  if (me.stage === "failed") {
    me.m.setBody(el("div", { class: "form" }, el("p", { text: tr("login_fail") }), el("p", { class: "muted", text: sayError(me.why, me.account), "data-tip": me.why }), said));
    me.m.setActions([{ label: tr("close"), onClick: (m) => m.close() }, { label: tr("retry"), primary: true, onClick: () => beginLogin(me) }]);
    return;
  }
  const more = me.more || !me.opened;
  const send = () => { if (me.code.trim()) act(() => call("login.code", { code: me.code.trim() }), null, { key: "code" }); };
  me.m.setBody(el("div", { class: "form" },
    el("p", { text: tr(me.opened ? "login_opened" : "login_open_it", { a: me.label }) }),
    me.opened ? wait("waiting") : null,
    me.opened ? el("button", { class: "btn flat more-btn", type: "button", "aria-expanded": String(more), onclick: () => { me.more = !me.more; paintLogin(me); } }, icon(more ? "up" : "down"), tr("login_not_opened")) : null,
    more ? el("div", { class: "more-box" },
      el("button", { class: "btn" + (me.opened ? "" : " ink"), type: "button", disabled: !me.url, onclick: () => invoke("open_url", { url: me.url }).catch(complain) }, icon("globe"), tr("open_page")),
      el("p", { class: "muted", text: tr("login_code") }),
      el("div", { class: "composer" }, el("input", { type: "text", value: me.code, autocomplete: "off", spellcheck: "false", "aria-label": tr("login_code"),
        oninput: (ev) => { me.code = ev.currentTarget.value; }, onkeydown: (ev) => { if (ev.key === "Enter") send(); } }),
        el("button", { class: "btn", type: "button", disabled: runs("code"), onclick: send }, tr("validate"))), said) : null,
    me.opened ? null : wait("waiting")));
  me.m.setActions([{ label: tr("cancel"), ends: true, onClick: (m) => m.close() }]);
}

// ---------- sessions ----------
// What is typed for one stop of a session goes once: the next stop starts from the usual message. It
// is kept for the next window: an update closes this one.
const drafts = (() => { try { return JSON.parse(store.get("drafts", "{}")); } catch { return {}; } })();
for (const k of Object.keys(drafts)) if (Date.now() - k.split("@").pop() > 14 * 86400000) delete drafts[k];
const stopOf = (e) => e.session + "@" + e.blocked_at_ms;
const draft = (e, text) => { if (text === undefined) delete drafts[stopOf(e)]; else drafts[stopOf(e)] = text; store.set("drafts", JSON.stringify(drafts)); };
const canSend = (e) => ["ready", "needs_you", "failed"].includes(e.state);
// Where it stands; for a try that is not for this minute, when it comes.
const resumeState = (e) => (e.state === "pending" && e.ready_at_ms - Date.now() > 60000 ? fmtWhen(e.ready_at_ms) : known("st_", e.state));
async function sendResume(entries, key) {
  // A field left blank is the usual message, as in the settings.
  const texts = Object.fromEntries(entries.filter((e) => (drafts[stopOf(e)] || "").trim()).map((e) => [e.session, drafts[stopOf(e)]]));
  const r = await act(() => call("resume.send", { sessions: entries.map((e) => e.session), texts }), goneSaid(entries), { key, doing: tr("st_sending") });
  if (r !== undefined) for (const e of entries) draft(e);
}
// The sessions that had left the list when the service was asked.
const goneSaid = (entries) => (r) => {
  const gone = ((r && r.unknown) || []).map((id) => (entries.find((e) => e.session === id) || {}).title || id);
  return gone.length ? { bad: tr("resume_gone", { s: gone.join(", ") }) } : null;
};
function renderSessions(root) {
  const entries = S.resume || [];
  const sendable = entries.filter(canSend);
  const n = termSessions().length, left = entries.filter((e) => e.state !== "resumed").length;
  root.append(el("div", { class: "head" },
    el("div", {}, el("h1", { text: tr("tab_sessions") }), el("div", { class: "sub", text: left ? trn("sessions_sub_r", n, { r: left }) : trn("sessions_sub", n) })),
    sendable.length >= 2 ? el("button", { class: "btn ink", type: "button", disabled: runs("send"), onclick: () => sendResume(sendable, "send") }, icon("send"), trn("send_all", sendable.length)) : null));
  root.append(el("h2", { class: "sec", text: tr("to_resume") }));
  if (!entries.length) root.append(el("div", { class: "calm" }, el("span", { class: "ic" }, icon("check")), tr("no_resume")));
  else {
    const list = el("div", { class: "stack" });
    for (const e of entries) {
      const cls = { resumed: "go", ready: "caution", failed: "stop", needs_you: "stop" }[e.state] || "";
      const more = menuButton("more", () => [{ icon: "x", label: tr("dismiss"), onClick: () => act(() => call("resume.dismiss", { sessions: [e.session] }), null, { key: "dismiss:" + e.session }) }]);
      const key = "send:" + e.session, going = runs(key) || running.has("send");
      list.append(el("div", { class: "tile", "data-k": e.session },
        el("div", { style: "min-width:0;display:grid;gap:4px" },
          el("div", { class: "t" }, el("span", { class: "ellipsis", text: e.title || e.session, "data-tip": e.title || e.session, "data-tip-sub": e.cwd || null }), el("span", { class: "state " + cls, text: resumeState(e) })),
          el("div", { class: "s ellipsis", text: [tr("blocked", { t: fmtSeen(e.blocked_at_ms) }), e.note].filter(Boolean).join(" · "), "data-tip": e.note || null })),
        more,
        canSend(e) ? el("div", { class: "composer" },
          el("input", { type: "text", value: drafts[stopOf(e)] ?? e.text ?? e.usual ?? S.default_message, "aria-label": tr("s_resume_message"),
            oninput: (ev) => draft(e, ev.currentTarget.value), onkeydown: (ev) => { if (ev.key === "Enter" && !going) sendResume([e], key); } }),
          el("button", { class: "btn ink", type: "button", disabled: going, onclick: () => sendResume([e], key) }, going ? el("span", { class: "spinner" }) : icon("send"), tr("send"))) : null));
    }
    root.append(list);
  }
  root.append(el("h2", { class: "sec", text: tr("all_sessions") }));
  const ss = termSessions();
  if (!ss.length) {
    const needs = { absent: "no_sessions_mod", off: "no_sessions_off", outdated: "mod_tip_outdated" }[modState()];
    root.append(el("div", { class: "calm" }, el("span", { text: tr(needs || "no_sessions") }),
      needs ? el("button", { class: "btn ink", type: "button", onclick: () => openSettings("claude_code") }, icon("puzzle"), tr("stab_claude_code")) : null));
    return;
  }
  const panel = el("div", { class: "panel" }, el("div", { class: "prow h" }, el("span", { text: tr("col_session") }), el("span", { class: "md", text: tr("col_model") }),
    el("span", { text: tr("col_state") }), el("span", { class: "lt", text: tr("col_turn") }), el("span", {})));
  for (const s of ss) {
    const lt = s.lastTurn || {};
    const more = menuButton("more", () => [{ icon: "plus", label: tr("add_resume"), onClick: () => act(() => call("resume.add", { sessions: [s.session] }), null, { key: "add:" + s.session }) }]);
    const turn = lt.reason ? known("lt_", lt.reason) + whichLimit(lt.limit_kind) + (lt.ended_at_ms ? ` · ${fmtSeen(lt.ended_at_ms)}` : "") : "—";
    panel.append(el("div", { class: "prow", "data-k": s.session },
      el("span", { class: "ellipsis", "data-tip": s.title || s.session, "data-tip-sub": s.cwd || null }, s.title || s.session,
        s.old_mod ? el("span", { class: "muted small", text: " · " + tr("old_mod"), "data-tip": tr("old_mod_tip") }) : null),
      el("span", { class: "md muted", text: s.model ? prettyModel(s.model) : "—", "data-tip": s.model || null }),
      el("span", {}, el("span", { class: "state " + (s.status === "busy" ? "go" : ""), text: known("status_", s.status || "unknown") })),
      el("span", { class: "lt ellipsis" + (lt.reason === "limit" ? " stop" : ""), text: turn, "data-tip": lt.reason ? turn : null }), more));
  }
  root.append(panel);
}

// ---------- journal ----------
let filter = "all";
const KIND = { switch: "sw", "switch.failed": "lim", "switch.waits": "warn", "session.limit": "lim", "limit.reported": "lim", "resume.resumed": "ok", "resume.in_turn": "ok", "resume.failed": "lim", "resume.cut": "warn", "resume.retry": "warn", "claude_mod.broken": "lim", "resume.needs_you": "lim", all_exhausted: "lim", "all_exhausted.over": "ok", "plan.refused": "lim", "plan.works": "ok", "reset.used": "ok", "reset.failed": "warn", "reset.unclear": "warn",
  "anticipate.no_room": "warn", "anticipate.model_idle": "warn", "usage.rate_limited": "warn", "usage.unreadable": "warn", "usage.readable": "ok", "claude.signed_out": "warn", "claude.unlisted": "warn", "claude.replaced": "warn", "cic.switched": "sw", "cic.signed_out": "warn", "cic.failed": "lim", "cic.check": "warn", "web.switched": "sw", "web.switch_failed": "lim", "web.no_session": "warn", "web.ask": "warn",
  "artifacts.republished": "sw", "artifacts.failed": "lim", "update.installed": "ok", "update.failed": "lim", "update.error": "lim", "update.waits": "warn", "update.repaired": "ok", "update.went_back": "lim", "update.check_failed": "warn", "claude.missing": "lim", "renew.done": "ok", "renew.failed": "lim", "renew.again": "warn", "renew.ask": "warn", "sitting.end": "ok", "login.failed": "lim",
  "notify.failed": "warn", "file.unreadable": "warn", "accounts.rebuilt": "warn", "service.revived": "warn", keychain: "warn", credential_manager: "warn", obstacle: "warn", "step.failing": "lim", error: "lim" };
const group = (k) => (k.startsWith("switch") ? "switch" : k.includes("limit") || k.startsWith("all_exhausted") || k.startsWith("anticipate.") || k.startsWith("reset.") ? "limit" : k.startsWith("resume") ? "resume" : "system");
// The pages an event names (artifacts published again), as links opened in the browser, and how many
// could not follow.
function evLinks(e) {
  const d = (e.kind === "artifacts.republished" && e.data) || {}, items = d.items || [], left = artLeft(d.left);
  if (!items.length) return null;
  return el("span", { class: "ev-links" }, items.map((i) => el("a", { href: "#", "data-tip": i.url,
    onclick: (ev) => { ev.preventDefault(); invoke("open_url", { url: i.url }).catch(complain); } }, i.title || i.url)),
  left ? el("span", { class: "muted", "data-tip": d.left.map((l) => (l.title || l.url) + (l.said ? ` (${l.said})` : "")).join(", "), text: left }) : null);
}
// Why pages stay on the account they were published under: the two most frequent reasons.
function artLeft(left) {
  if (!left || !left.length) return "";
  const n = {};
  for (const l of left) { const y = known("art_", l.why); n[y] = (n[y] || 0) + 1; }
  return trn("art_left", left.length, { why: Object.keys(n).sort((a, b) => n[b] - n[a]).slice(0, 2).join(", ") });
}
// Why a reset was used by itself, and what it refilled.
const resetWhy = (d) => [d.by && known("by_", d.by) !== d.by ? known("by_", d.by) : null, clearNames(d.clears || []).join(", ")].filter(Boolean).map((t) => " · " + t).join("");
// What an event says; null when it is not for the person (the journal's file has them all).
function evText(e) {
  const d = e.data || {};
  const s = d.title || sess(d.session);
  switch (e.kind) {
    case "switch": return tr("ev_switch", { from: lab(d.from) || "?", to: lab(d.to), why: why(d.reason, d.manual) }) + (d.approvals_error ? ` · ${tr("ev_error_approve_moves")}` : "");
    case "limit.reported": return tr("ev_limit_reported", { src: d.source || "?", a: lab(d.account) }) + whichLimit(d.claim);
    case "session.limit": return tr("ev_limit", { s: s + whichLimit((d.lastTurn || {}).limit_kind) });
    case "resume.sent": return tr("ev_resume_sent", { s });
    case "resume.resumed": return tr("ev_resume_resumed", { s });
    case "resume.in_turn": return tr("ev_resume_in_turn", { s });
    case "session.reread": return tr("ev_reread", { s, n: (d.tokens || 0).toLocaleString(lang) });
    case "resume.failed": return tr("ev_resume_failed", { s });
    case "resume.cut": return tr("ev_resume_cut", { s });
    case "resume.retry": return tr("ev_resume_retry", { s, t: fmtWhen(d.next_ms) });
    case "settings.auto_send": return tr("ev_auto_send");
    case "claude_mod.broken": return tr("mod_tip_broken", { e: d.error || "" });
    case "resume.needs_you": return tr("ev_resume_needs_you", { s }) + (d.dialog ? ` · ${d.dialog}` : "");
    case "plan.refused": return tr("ev_plan_refused", { a: lab(d.account) });
    case "plan.works": return tr("ev_plan_works", { a: lab(d.account) });
    case "all_exhausted": return d.why === "signed_out" || d.why === "no_plan" ? `${lab(d.account)} · ${tr(d.why === "no_plan" ? "why_no_plan" : "why_signed_out")}` : tr("ev_all_exhausted") + (d.partly ? ` · ${prettyWindows(d.why)}` : "");
    case "all_exhausted.over": return tr("ev_room_again", { a: lab(d.account) });
    case "reset.used": return tr("ev_reset_used", { a: lab(d.account) }) + resetWhy(d);
    case "reset.failed": return tr("ev_reset_failed", { a: lab(d.account) }) + resetWhy(d) + " · " + sayError("reset: " + d.why, d.account);
    case "reset.unclear": return tr("ev_reset_unclear", { a: lab(d.account) });
    case "usage.unreadable": return tr("ev_unreadable", { a: lab(d.account) });
    case "usage.readable": return tr("ev_readable", { a: lab(d.account) });
    case "claude.signed_out": return tr("ev_signed_out", { a: lab(d.account) });
    case "claude.unlisted": return tr("ev_unlisted", { a: lab(d.name) });
    case "claude.replaced": return tr("ev_replaced", { a: lab(d.account) });
    case "accounts.email_changed": return tr("ev_email_changed", { a: lab(d.account) });
    case "obstacle": return tr(d.over ? "ev_obstacle_over" : "ev_obstacle");
    case "claude.folder": return tr("ev_folder", { d: d.folder });
    case "anticipate.no_room": return tr("ev_no_room", { w: prettyWindows(d.over) });
    case "anticipate.model_idle": return tr("ev_model_idle", { w: prettyWindows(d.over) });
    case "login": return tr("ev_login", { a: lab(d.account || d.name) });
    case "login.adopted": return tr(d.ok === false ? "ev_adopt_failed" : "ev_adopted", { a: lab(d.account) });
    case "login.failed": return tr("ev_login_failed", { a: lab(d.account) });
    case "login.waits": return tr("ev_login_waits", { a: lab(d.account) });
    // Sign-ins: what was renewed by itself, and with the user (each account of a sitting: its end says it).
    case "web.signed_in": return tr("ev_web_signed_in", { a: lab(d.account) });
    case "renew.done": return d.sitting ? null : tr("ev_renew_done", { a: lab(d.account) });
    case "renew.failed": return d.sitting ? null : tr("ev_renew_failed", { a: lab(d.account) });
    case "renew.again": return tr("ev_renew_again", { a: lab(d.account) });
    case "renew.ask": return tr("ev_renew_ask", { a: (d.accounts || []).map(lab).join(", ") });
    case "sitting.start": return tr("ev_sitting_start", { a: (d.accounts || []).map(lab).join(", ") });
    case "sitting.end": return (d.done || []).length ? tr("ev_sitting_done", { a: d.done.map(lab).join(", ") })
      : (d.failed || []).length ? tr("ev_login_failed", { a: d.failed.map((f) => lab(f.account)).join(", ") })
      : (d.skipped || []).length ? tr("ev_sitting_skipped", { a: d.skipped.map(lab).join(", ") }) : tr("ev_sitting_stop");
    case "settings.reloaded": return tr("ev_settings");
    case "daemon.start": return tr("ev_start");
    case "switch.waits": return tr("ev_switch_waits", { a: lab(d.to) });
    case "switch.failed": return tr("ev_switch_failed", { a: lab(d.to) });
    case "web.account": return tr("ev_web_account", { a: lab(d.account) });
    case "web.switched": return tr("ev_web_switched", { a: lab(d.account) });
    case "web.switch_failed": return tr("ev_web_switch_failed", { a: lab(d.account) });
    case "cic.switched": return tr("ev_cic_switched", { a: lab(d.account) });
    case "cic.signed_out": return tr("ev_cic_signed_out", { a: lab(d.account) });
    case "cic.failed": return tr("ev_cic_failed", { a: lab(d.account) });
    case "cic.check": return tr("ev_cic_check", { a: lab(d.account) });
    case "web.no_session": return tr("ev_web_no_session", { a: lab(d.account) });
    case "artifacts.republished": return trn("ev_art_republished", (d.items || []).length, { a: lab(d.to) });
    case "artifacts.failed": return tr("ev_art_failed", { a: lab(d.to) }) + (d.error || !(d.left || []).length ? "" : ` · ${artLeft(d.left)}`);
    case "web.session_expired": return tr("ev_web_session_expired", { a: lab(d.account) });
    case "cic.sign_in": case "web.ask": return tr("ev_cic_sign_in", { a: lab(d.account) });
    case "cic.prepared": return tr(d.error ? "ev_cic_not_prepared" : "ev_cic_prepared");
    case "browser.restarted": return tr("ev_browser_restarted");
    case "browser.restart_failed": return tr("ev_browser_not_restarted");
    case "web.linked": return tr("ev_web_linked");
    case "credential_manager": return tr(d.in_use ? "ev_credman" : "ev_credman_off");
    case "usage.rate_limited": return tr("ev_rate_limited", { a: lab(d.account), m: Math.max(1, Math.round((d.retry_after_s || 600) / 60)) });
    case "update.installing": return tr("ev_update_installing", { v: d.to });
    case "update.installed": return tr("ev_update_installed", { v: d.to });
    case "update.failed": case "update.error": return tr("ev_update_failed", { v: d.to });
    case "update.repaired": return tr("ev_update_repaired", { v: d.to });
    case "update.went_back": return tr("ev_update_back", { v: d.to, p: d.back_to });
    case "update.check_failed": return tr("ev_check_failed");
    case "claude.missing": return tr("mod_tip_no_claude");
    case "update.waits": return tr("ev_update_waits", { v: d.to, w: known("waits_", d.for) });
    case "renew.done": return tr("ev_renew_done", { a: lab(d.account) });
    case "renew.failed": return tr("ev_renew_failed", { a: lab(d.account) });
    case "accounts.imported": return tr("ev_account_found", { a: d.email || "" });
    case "accounts.add": case "accounts.adopted": return tr("ev_account_added", { a: lab(d.name) });
    case "accounts.remove": return tr("ev_account_removed", { a: d.name });
    case "accounts.export": return trn("ev_exported", d.accounts || 0);
    case "accounts.import": return trn("ev_imported", (d.accounts || []).length);
    case "accounts.settled": return `${tr("ev_settled")} · ${(d.accounts || []).map((i) => `${lab(i.name)}, ${known("imp_cli_", i.cli)}`).join(" · ")}`;
    case "mod.install": return tr(d.ok === false ? "ev_mod_not_installed" : "ev_mod_installed");
    case "mod.remove": return tr(d.ok === false ? "ev_mod_not_removed" : "mod_removed");
    case "accounts.rebuilt": return tr("ev_accounts_rebuilt", { n: d.accounts });
    case "settings.rebuilt": return tr("ev_settings_rebuilt");
    case "file.unreadable": return tr("ev_file_unreadable", { f: d.file });
    case "keychain": return tr(d.locked ? "ev_keychain_locked" : "ev_keychain_open");
    case "service.revived": return tr(d.up ? "ev_service_revived" : "ev_service_not_revived");
    case "step.failing": return tr("ev_step_failing");
    case "notify.failed": return tr("ev_notify_failed");
    case "window.reloaded": return tr("ev_window_reloaded");
    case "error": return tr(I18N.en["ev_error_" + d.where] ? "ev_error_" + d.where : "ev_error");
    default: return null;
  }
}
// Why, for an event that is a failure: the service's own error (`why` is one for the updates only: it
// is a code elsewhere).
const evWhy = (e) => { const d = e.data || {}; return String(d.error || (e.kind.startsWith("update.") && d.why) || ""); };
// Its reason is in the tooltip only: the line says it, or the reason is the system's own words.
const LINE_SAYS_IT = ["update.went_back", "update.check_failed", "notify.failed", "file.unreadable", "service.revived"];
function evReason(e, why) {
  if (!why || LINE_SAYS_IT.includes(e.kind)) return "";
  const d = e.data || {};
  return " · " + (e.kind.startsWith("update.") ? sayUpdate(why) : sayError(why, d.account || d.to, true));
}
// The Log comes from the journal's file: the service holds the last events only, since its start.
let journal = null; // { events, more, seen, filter }: its part `filter`, read when the journal was `seen`
let reading = false;
async function readJournal(older) {
  if (reading) return;
  reading = true;
  const seen = journalNow(), part = filter, have = (journal && journal.filter === part && journal.events) || [];
  const last = have[have.length - 1];
  try {
    const r = await call("journal", { limit: older ? 200 : Math.max(200, have.length), before: older && last ? last.first ?? last.at : undefined, group: part === "all" ? undefined : part });
    journal = { events: older ? [...have, ...r.events] : r.events, more: r.more, seen: older ? journal.seen : seen, filter: part };
  } catch (e) {
    // A service without it shows what it holds; one that is away keeps what is on the page. Either way
    // it was asked for this part: not again before the journal changes, or before it is back (`take`).
    const without = /unknown method/.test(String(e));
    if (older && !without) complain(e);
    journal = { events: null, more: false, ...(without || !journal || journal.filter !== part ? null : journal), seen, filter: part, missed: !without };
  }
  reading = false;
  if (S && page === "journal") render(true);
}
// What changes with each line of the journal; a service without it: its last event.
const journalNow = () => S.journal ?? JSON.stringify((S.events || []).slice(-1)[0] || null);
function renderJournal(root) {
  if (!journal || journal.seen !== journalNow() || journal.filter !== filter) readJournal();
  root.append(el("div", { class: "head" }, el("h1", { text: tr("tab_journal") }),
    segmented({ value: filter, options: ["all", "switch", "limit", "resume", "system"].map((k) => ({ value: k, label: tr("f_" + k) })), onChange: (v) => { filter = v; render(true); } })));
  const all = (journal && journal.events) || S.events || [];
  const evs = all.filter((e) => evText(e) && (filter === "all" || group(e.kind) === filter)).sort((x, y) => y.at - x.at);
  const more = journal && journal.more;
  if (!evs.length && !more && !reading) root.append(el("div", { class: "calm", text: tr("no_events") }));
  // Another filter is another list: it comes in, rather than changing line by line.
  const panel = el("div", { class: "panel fade-in", "data-k": filter });
  let day = "";
  for (const e of evs) {
    const d = new Date(e.at), why = evWhy(e);
    const dl = d.toDateString() === new Date().toDateString() ? tr("today") : d.toLocaleDateString(lang, { weekday: "long", day: "numeric", month: "long" });
    if (dl !== day) { day = dl; panel.append(el("div", { class: "day", text: dl })); }
    const text = evText(e) + evReason(e, why);
    panel.append(el("div", { class: "ev", "data-k": e.at + e.kind }, el("time", { text: fmtTime(e.at) }), el("span", { class: "k " + (KIND[e.kind] || "") }),
      el("span", { text, "data-tip": why || (e.data || {}).cwd || sessOf((e.data || {}).session).cwd || null }, e.count > 1 ? el("span", { class: "times", text: "× " + e.count }) : null), evLinks(e)));
  }
  if (evs.length) root.append(panel);
  if (more) root.append(el("div", { class: "hidden-note" }, el("button", { class: "btn flat", type: "button", disabled: reading, onclick: () => readJournal(true) }, icon("down"), tr("older"))));
}

// ---------- settings ----------
// When Claude Bascule uses the resets Anthropic offers.
const USES = ["ask", "none_left", "at_limit"];
let settingsRepaint = null; // draws the settings again, while they are open
function openSettings(startTab = "switch", focusKeys = []) {
  // What the dialog shows: the service's settings, but for what was changed here and not saved yet.
  const d = JSON.parse(JSON.stringify(S.settings));
  const touched = new Set();
  const catchUp = () => { for (const [k, v] of Object.entries(S.settings)) if (!touched.has(k)) d[k] = JSON.parse(JSON.stringify(v)); d.thresholds = d.thresholds || {}; d.display_names = d.display_names || {}; };
  const changed = () => Object.fromEntries([...touched].filter((k) => JSON.stringify(d[k]) !== JSON.stringify(S.settings[k] ?? null)).map((k) => [k, d[k]]));
  const dirty = () => Object.keys(changed()).length > 0;
  catchUp();
  const order = rotationOf(d).concat(S.accounts.map((a) => a.name).filter((n) => !rotationOf(d).includes(n)));
  const included = new Set(rotationOf(d));
  let perWindow = Object.keys(d.thresholds).length > 0;
  let tab = startTab;
  let flashKeys = focusKeys; // highlighted at the first paint only
  let modChecked = false, browsersLooked = false;
  let m = null;
  const actions = () => [{ label: tr(dirty() ? "discard" : "cancel"), onClick: (mm) => mm.close() },
    { label: tr("save"), primary: true, disabled: !dirty() || runs("settings"), busy: runs("settings"), onClick: save }];
  const touch = (key) => { touched.add(key); if (m) m.setActions(actions(), dirty() ? tr("unsaved") : null); };
  const put = (key, v) => { d[key] = v; touch(key); paint(); };
  const row = (key, control, { stack, disabled } = {}) => {
    const help = I18N.en["h_" + key] ? tr("h_" + key) : "";
    return el("div", { class: "row" + (stack ? " stack" : "") + (disabled ? " disabled" : "") + (flashKeys.includes(key) ? " flash" : ""), "data-key": key, "data-k": key }, el("div", { class: "rl", text: tr("s_" + key) }), help ? el("div", { class: "rh", text: help }) : null, el("div", { class: "rc" }, control));
  };
  const tg = (key, opts = {}) => row(key, toggle({ checked: d[key], disabled: opts.disabled, onChange: (v) => put(key, v) }), opts);
  const STEP = { collect_seconds: 5, spontaneous_restart_seconds: 5, confirm_seconds: 5, reset_margin_seconds: 30, min_switch_gap_seconds: 1, active_poll_seconds: 30, rate_limit_backoff_minutes: 5, reread_resting_minutes: 1 };
  const typed = {}; // a number being typed, as it stands in its field
  const num = (key, unit, { scale = 1, min = 0 } = {}) => {
    const step = STEP[key] || 1, now = () => Math.round(d[key] / scale);
    const set = (v) => { delete typed[key]; put(key, Math.max(min, Math.round(v)) * scale); };
    return row(key, el("div", { class: "stepper" },
      el("button", { class: "step-btn", type: "button", "aria-label": "−", disabled: now() <= min, onclick: () => set(now() - step) }, icon("minus")),
      el("label", { class: "step-val" }, el("input", { type: "text", inputmode: "numeric", value: typed[key] ?? now(), "aria-label": tr("s_" + key),
        oninput: (ev) => {
          const text = ev.currentTarget.value = ev.currentTarget.value.replace(/[^0-9]/g, "");
          typed[key] = text;
          if (text !== "") { d[key] = Math.max(min, Number(text)) * scale; touch(key); }
        },
        onblur: () => { if (key in typed) { delete typed[key]; paint(); } },
        onkeydown: (ev) => { const by = { ArrowUp: step, ArrowDown: -step }[ev.key]; if (by) { ev.preventDefault(); set(now() + by); } } }), el("span", { text: unit })),
      el("button", { class: "step-btn", type: "button", "aria-label": "+", onclick: () => set(now() + step) }, icon("plus"))));
  };
  const slider = (get, set) => el("div", { class: "slider" },
    el("input", { type: "range", min: 50, max: 100, step: 1, value: get(), oninput: (ev) => set(Number(ev.currentTarget.value)) }), el("output", { text: `${get()} %` }));
  const panes = {
    switch: () => [tg("auto_switch"), tg("anticipate", { disabled: !d.auto_switch }), tg("switch_on_limit", { disabled: !d.auto_switch }), tg("anticipate_model_windows", { disabled: !d.auto_switch || !d.anticipate }), tg("republish_artifacts"), tg("continue_sessions")],
    thresholds: () => [row("threshold_percent", slider(() => d.threshold_percent, (v) => put("threshold_percent", v))),
      row("per_window", toggle({ checked: perWindow, onChange: (v) => {
        perWindow = v;
        put("thresholds", v ? Object.fromEntries(["five_hour", "seven_day", "model"].map((k) => [k, d.thresholds[k] ?? d.threshold_percent])) : {});
      } })),
      perWindow ? ["five_hour", "seven_day", "model"].map((k) => row("t_" + k, slider(() => d.thresholds[k] ?? d.threshold_percent, (v) => put("thresholds", { ...d.thresholds, [k]: v })))) : null],
    delays: () => [num("collect_seconds", tr("unit_s")), num("spontaneous_restart_seconds", tr("unit_s")), num("confirm_seconds", tr("unit_s"), { min: 1 }), num("reset_margin_seconds", tr("unit_s")),
      num("min_switch_gap_seconds", tr("unit_min"), { scale: 60 }), num("active_poll_seconds", tr("unit_s"), { min: 60 }), num("rate_limit_backoff_minutes", tr("unit_min"), { min: 1 }), num("reread_resting_minutes", tr("unit_min"), { min: 1 })],
    accounts: () => {
      const list = el("div", { class: "acct-list" });
      const rotate = () => {
        const inc = order.filter((n) => included.has(n));
        put("rotation", inc.length === S.accounts.length && inc.every((n, i) => n === S.accounts[i].name) ? [] : inc);
      };
      const swap = (i, j) => { [order[i], order[j]] = [order[j], order[i]]; rotate(); };
      order.forEach((n, i) => {
        const a = acct(n) || { name: n, label: n, email: n };
        list.append(el("div", { class: "acct-item", "data-k": n },
          toggle({ checked: included.has(n), onChange: (v) => { if (v) included.add(n); else included.delete(n); rotate(); } }),
          el("button", { class: "av-btn", type: "button", "data-tip": tr("change_icon"), "aria-label": tr("change_icon"), onclick: () => openIconPicker(a) }, avatar(a, "sm")),
          el("span", { class: "em ellipsis", text: a.email, "data-tip": a.email }),
          el("input", { type: "text", value: d.display_names[n] || "", placeholder: tr("alias_ph"), "aria-label": tr("alias_ph"), oninput: (ev) => {
            const names = { ...d.display_names };
            if (ev.currentTarget.value.trim()) names[n] = ev.currentTarget.value; else delete names[n];
            d.display_names = names;
            touch("display_names");
          } }),
          el("button", { class: "icon-btn", type: "button", "aria-label": tr("up"), "aria-disabled": i === 0 ? "true" : null, onclick: () => i > 0 && swap(i - 1, i) }, icon("up")),
          el("button", { class: "icon-btn", type: "button", "aria-label": tr("down"), "aria-disabled": i === order.length - 1 ? "true" : null, onclick: () => i < order.length - 1 && swap(i, i + 1) }, icon("down")),
          el("button", { class: "icon-btn danger", type: "button", "aria-label": tr("remove_account"), "data-tip": tr("remove_account"), disabled: a.place === "active", onclick: () => elsewhere(() => confirmRemove(a)) }, icon("trash"))));
      });
      list.append(el("button", { class: "btn flat add-row", type: "button", onclick: () => elsewhere(openAddAccount) }, icon("plus"), tr("add_account")));
      const backup = el("div", { class: "btn-row" },
        el("button", { class: "btn", type: "button", onclick: () => elsewhere(() => exportAccounts([])) }, icon("download"), tr("export_all")),
        el("button", { class: "btn", type: "button", onclick: () => elsewhere(importBackup) }, icon("upload"), tr("import_backup")));
      const uses = select({ value: d.use_resets || "ask", options: USES.map((v) => ({ value: v, label: tr("use_" + v), help: tr("use_" + v + "_h") })), onChange: (v) => put("use_resets", v) });
      return [row("next_account_rule", select({ value: d.next_account_rule, options: ["headroom", "order"].map((v) => ({ value: v, label: tr("rule_" + v), help: tr("rule_" + v + "_h") })), onChange: (v) => put("next_account_rule", v) })),
        row("use_resets", uses, { stack: true, disabled: !d.auto_switch && (d.use_resets || "ask") !== "ask" }),
        row("accounts_list", list, { stack: true }), row("backup", backup, { stack: true })];
    },
    browser: () => {
      const w = S.web || {};
      // One may have been installed since the window opened.
      if (!browsersLooked) { browsersLooked = true; findBrowsers(); }
      const none = browserState() === "none", shut = (BROWSERS || [])[0];
      const seen = webKnown();
      const guide = (label, cls) => el("button", { class: "btn " + cls, type: "button", onclick: () => elsewhere(openBrowserGuide) }, icon("globe"), label);
      const reach = reachable();
      const gesture = () => el("button", { class: "btn ink", type: "button", disabled: runs(reach.key), onclick: reach.go }, icon(reach.icon), reach.label);
      const status = none ? (shut ? tr("guide_shut", { b: shut.name }) : tr("guide_none")) : w.developer_off ? reach.text : w.connected
        ? [tr("web_connected", { b: browserName(w) }), w.account ? tr("web_on", { a: lab(w.account) }) : w.unknown_email ? tr("web_unknown", { e: w.unknown_email }) : tr("web_signed_out")].join(" · ")
        : seen ? tr(w.silent ? "web_silent" : "web_closed") + (w.seen_ms ? " · " + tr("web_seen", { t: fmtSeen(w.seen_ms) }) : "") : tr("web_not_connected");
      const out = [el("div", { class: "about" },
        el("div", { class: "web-ico" + (w.connected ? " on" : "") }, icon("globe")),
        el("div", {}, el("div", { class: "about-name", text: "Claude Bascule Connector" }), el("div", { class: "about-st" + (w.connected ? " hot" : ""), text: status })),
        el("div", { class: "about-act" }, w.developer_off && reach.go ? gesture() : w.connected || !seen ? null : guide(tr("web_reinstall"), w.silent ? "ink" : "")))];
      if (!none && !seen && !w.developer_off) out.push(el("div", {}, guide(tr("guide_title"), "ink")));
      // Another browser has it too: which one counts.
      if (w.elsewhere) out.push(el("p", { class: "muted small", text: tr("two_browsers") }));
      // Which browser Claude Bascule works with, when there is a choice.
      const all = (BROWSERS || []).filter((b) => b.works !== false);
      const mine = all.find((b) => b.id === d.browser) || all.find((b) => d.browser && b.id.split("-")[0] === d.browser.split("-")[0]) || all[0];
      if (all.length > 1) out.push(row("browser", select({ value: mine.id, options: all.map((b) => ({ value: b.id, label: b.name })), onChange: (v) => put("browser", v) })));
      const waits = (what) => {
        const p = w[what + "_pending"], hold = w[what + "_hold"];
        // With Developer mode off the browser is open: it is not the browser that is waited for.
        if (!p || !hold || (w.developer_off && hold === "browser")) return;
        out.push(el("p", { class: "muted small row-note", "data-k": what + "-waits", text: owed(what, p, hold), "data-tip": p.error || null }));
        // For them to choose, since it can cost what is saved in it.
        if (["unused", "tried"].includes(hold)) out.push(el("div", { class: "btn-row row-note" },
          el("button", { class: "btn", type: "button", disabled: runs("cic"), onclick: () => elsewhere(() => startCic(acct(p.to) || { name: p.to, label: lab(p.to) })) }, icon("puzzle"), tr("cic_move_now")),
          w.cic_follows_site ? null : el("span", { class: "muted small", text: tr("cic_move_cost") })));
      };
      out.push(tg("auto_renew"), tg("web_follow"));
      waits("web");
      out.push(tg("cic_follow"));
      if (w.cic_follows_site) out.push(el("p", { class: "muted small row-note", text: tr("cic_with_site") }));
      // What a move waits for, unless that is the very gesture this line asks for.
      if (!(reach && reach.go) || !["chrome", "permission", "check"].includes(w.cic_hold)) waits("cic");
      if (reach && (d.cic_follow || reach.theirs) && !w.developer_off) out.push(el("div", { class: "about way", "data-k": "reach" },
        el("div", { class: "web-ico" + (reach.ok ? " on" : "") }, icon("puzzle")),
        el("div", {}, el("div", { class: "about-name", text: "Claude in Chrome" }), el("div", { class: "about-st" + (reach.ok ? " hot" : ""), text: reach.text, "data-tip": (!reach.ok && w.a11y_error) || null }),
          reach.note ? el("div", { class: "muted small", text: reach.note }) : null),
        el("div", { class: "about-act" }, reach.busy ? el("span", { class: "spinner" }) : reach.go ? gesture() : null)));
      if (none) return out;
      const list = el("div", { class: "acct-list" });
      for (const a of orderedAccounts()) {
        // One they were asked to sign in to needs that, whatever session is saved for it.
        const here = w.account === a.name, has = webHas(a.name), asked = (w.asked || []).includes(a.name);
        list.append(el("div", { class: "acct-item web-item", "data-k": a.name },
          avatar(a, "sm"),
          el("span", { class: "em ellipsis", text: a.label, "data-tip": a.email }),
          el("span", { class: "chip" + (here ? " live" : has ? "" : " off"), text: here ? tr("web_here") : has ? tr("web_saved") : tr("web_none") }),
          webCan(a) && !asked ? el("button", { class: "btn", type: "button", disabled: runs("web"), onclick: () => switchWeb(a) }, runs("web:" + a.name) ? el("span", { class: "spinner" }) : icon("swap"), tr("web_switch"))
            : el("button", { class: "btn" + (has && !asked ? "" : " ink"), type: "button", disabled: !webOn() || (here && !asked) || runs("weblogin"), onclick: () => act(() => call("web.login", { account: a.name }), tr("web_login_sent"), { key: "weblogin", account: a.name }) }, icon("key"), tr("web_login"))));
      }
      out.push(row("web_accounts", list, { stack: true }));
      out.push(el("p", { class: "muted small", text: tr("web_cic_note") }));
      return out;
    },
    resume: () => [tg("auto_send"), row("resume_message", el("div", { style: "display:grid;gap:6px;width:100%" },
      el("textarea", { rows: 2, value: d.resume_message || "", placeholder: S.default_message, "aria-label": tr("s_resume_message"), oninput: (ev) => put("resume_message", ev.currentTarget.value) }),
      el("div", { class: "muted", text: tr("effective", { m: (d.resume_message || "").trim() || S.default_message }) })), { stack: true })],
    // The Claude Code mod: installed through Claude Code's own CLI, updated with the app.
    claude_code: () => {
      if (!modChecked) { modChecked = true; call("mod.status", { refresh: true }).then(() => refresh()).catch(() => {}); }
      const cm = S.claude_mod || {};
      const ms = cm.status || {};
      const k = modState();
      const status = {
        checking: tr("mod_tip_checking"), no_claude: tr("mod_tip_no_claude"), old_claude: tr("mod_tip_old_claude", { v: ms.claude, m: cm.min_claude }),
        absent: tr("mod_st_absent"), off: tr("mod_st_off", { v: ms.installed }), outdated: tr("mod_st_outdated", { v: ms.installed, c: cm.version }),
        broken: tr("mod_tip_broken", { e: ms.error }), ok: tr("mod_st_ok", { v: ms.installed, n: cm.sessions || 0 }) }[k];
      const busy = !!cm.working || runs("mod");
      const btn = (method, label, iconName, ink) => el("button", { class: "btn" + (ink ? " ink" : ""), type: "button", disabled: busy,
        onclick: () => modAction(method, paint) }, icon(iconName), label);
      const acts = [];
      if (k === "absent") acts.push(btn("mod.install", tr("mod_install"), "download", true));
      if (k === "off" || k === "outdated") acts.push(btn("mod.install", tr(k === "off" ? "mod_enable" : "mod_update"), "download", true));
      if (["ok", "off", "outdated", "broken"].includes(k)) acts.push(btn("mod.remove", tr("mod_remove"), "trash"));
      return [
        el("div", { class: "about" },
          el("div", { class: "web-ico" + (k === "ok" ? " on" : "") }, icon("puzzle")),
          el("div", {}, el("div", { class: "about-name", text: tr("mod_name") }),
            el("div", { class: "about-st" + (k === "ok" ? " hot" : ""), text: busy ? tr("working") : status }),
            ms.claude ? el("div", { class: "muted small", text: tr("mod_claude_v", { v: ms.claude }) }) : null),
          el("div", { class: "about-act" }, acts)),
        el("p", { class: "muted small", text: tr("mod_help") }),
        tg("offer_claude_mod"),
      ];
    },
    // Applied at once: theme, colour and window buttons stay with this viewer; the language goes to the service (notifications follow).
    appearance: () => {
      const sw = el("div", { class: "swatches", role: "radiogroup" });
      sw.append(...Object.entries(ACCENTS).map(([k, [l, dk]]) => el("button", {
        class: "swatch" + (k === accent ? " sel" : "") + (k === "graphite" && isDark() ? " light-ink" : ""), "data-k": k,
        type: "button", role: "radio", "aria-checked": String(k === accent), "aria-label": tr("accent_" + k), "data-tip": tr("accent_" + k),
        style: `--sw:${isDark() ? dk : l}`, onclick: () => { accent = k; store.set("accent", k); applyAccent(); paint(); } }, icon("check"))));
      const sys = S.system_language && LANG_NAMES[S.system_language] ? LANG_NAMES[S.system_language] : "English";
      return [
        row("theme", segmented({ value: theme, options: THEMES.map((t) => ({ value: t, label: tr("theme_" + t) })), onChange: (v) => { theme = v; store.set("theme", v); applyTheme(); paint(); } })),
        row("accent", sw, { stack: true }),
        row("buttons_order", segmented({ value: wcOrder, options: ["classic", "macos"].map((v) => ({ value: v, label: tr("buttons_" + v) })), onChange: (v) => { wcOrder = v; store.set("wcorder", v); renderWindowButtons(); paint(); } })),
        row("buttons_side", segmented({ value: wcSide, options: ["left", "right"].map((v) => ({ value: v, label: tr("side_" + v) })), onChange: (v) => { wcSide = v; store.set("wcside", v); renderWindowButtons(); paint(); } })),
        row("language", select({ value: S.settings.language || "", options: [{ value: "", label: tr("lang_system", { l: sys }) }, ...Object.entries(LANG_NAMES).map(([v, label]) => ({ value: v, label }))],
          onChange: (v) => setting({ language: v }) })),
      ];
    },
    advanced: () => [tg("notify"), tg("read_resets"), tg("hide_emails")],
    about: () => {
      const up = S.update || {};
      const status = up.source ? tr("update_source") : up.available ? tr("update_avail", { v: up.latest }) : up.error ? sayUpdate(up.error) : up.checked_at ? tr("up_to_date") : "";
      const when = up.checked_at && !up.source ? tr("checked_at", { t: fmtSeen(up.checked_at) }) : "";
      // The last update that did not install, and what the next one waits for.
      const bad = up.failed && up.failed.failed && !up.installing ? up.failed : null;
      const more = bad && bad.back ? [tr("update_back", { v: bad.to, p: bad.from })]
        : bad ? [tr("update_failed_v", { v: bad.to }), sayUpdate(bad.failed), bad.again_ms > Date.now() && d.auto_update ? tr("update_again", { t: fmtWhen(bad.again_ms) }) : null]
        : up.waits && d.auto_update ? [tr("ev_update_waits", { v: up.waits.to, w: known("waits_", up.waits.for) }) + "."] : [];
      const checking = runs("check");
      const checkBtn = el("button", { class: "btn", type: "button", disabled: checking, onclick: () => act(async () => { S.update = await call("update.check") || S.update; }, null, { key: "check", doing: tr("update_checking") }) },
        checking ? el("span", { class: "spinner" }) : icon("refresh"), tr("check_now"));
      return [
        el("div", { class: "about" },
          el("div", { class: "mark big", "aria-hidden": "true" }, el("span", { class: "glyph" })),
          el("div", {}, el("div", { class: "about-name", text: "Claude Bascule" }), el("div", { class: "muted", text: tr("about_version", { v: up.current || "?" }) }),
            el("div", { class: "about-st" + (up.source ? "" : up.available ? " hot" : up.error ? " bad" : ""), text: [status, when].filter(Boolean).join(" · "), "data-tip": up.error || null }),
            more.length ? el("div", { class: "muted small", text: more.filter(Boolean).join(" "), "data-tip": bad ? bad.failed : null }) : null),
          el("div", { class: "about-act" }, up.source ? null : up.available ? el("button", { class: "btn ink", type: "button", onclick: () => elsewhere(openUpdate) }, icon("download"), tr("update_go")) : checkBtn)),
        tg("check_updates"),
        tg("auto_update", { disabled: !d.check_updates }),
        el("p", { class: "muted small" }, el("a", { href: "#", onclick: (e) => { e.preventDefault(); invoke("open_url", { url: "https://github.com/moukrea/ClaudeBascule" }).catch(complain); } }, tr("source")), " · ", tr("disclaimer")),
      ];
    },
  };
  const shell = el("div", { class: "settings-shell" });
  function paint() {
    catchUp();
    draw(shell,
      el("div", { class: "stabs", role: "tablist" }, Object.keys(panes).map((k) => el("button", { class: "stab" + (k === tab ? " sel" : ""), type: "button", role: "tab", "aria-selected": String(k === tab), "data-k": k, onclick: () => { tab = k; paint(); } }, tr("stab_" + k)))),
      el("div", { class: "pane", "data-k": tab }, el("h4", { text: tr("stab_" + tab) }), panes[tab]()));
    if (m) { m.setTitle(tr("settings")); m.setActions(actions(), dirty() ? tr("unsaved") : null); }
  }
  // Another dialog in the place of this one, once nothing here waits to be saved.
  const elsewhere = (open) => { if (dirty()) m.leave("elsewhere"); else { m.close(); open(); } };
  async function save() {
    if (await setting(changed(), tr("saved"), "settings") !== undefined) m.close();
  }
  paint();
  m = modal({ title: tr("settings"), wide: true, body: shell, actions: actions(), stays: dirty, onClose: () => { settingsRepaint = null; } });
  flashKeys = [];
  if (focusKeys.length) setTimeout(() => { const r = shell.querySelector(`[data-key="${focusKeys[0]}"]`); if (r) r.scrollIntoView({ block: "center", behavior: "smooth" }); }, 80);
  settingsRepaint = paint;
}

// ---------- render loop ----------
// The service answers, but has been at the same thing for more than a minute: what it shows is from before.
const busy = (st) => st.busy_ms > 60000;
// What the window has to say about all of it: the service first, then Claude Code, then the accounts.
function showBanner() {
  const say = (kind, text, button) => {
    const b = document.getElementById("banner");
    b.hidden = !text;
    b.className = "banner" + (kind ? " " + kind : "");
    draw(b, kind === "calm" ? el("span", { class: "spinner" }) : icon("alert"), el("span", { class: "grow", text: text || "" }), button || null);
  };
  const down = !!away && away.phase !== "back";
  frame.classList.toggle("away", down);
  for (const id of ["page-in", "ask", "auto", "upd"]) { const e = document.getElementById(id); if (e) e.inert = down; }
  if (away && away.phase === "down") say("bad", [tr(away.mute ? "b_mute" : "b_down"), away.why ? sayError(away.why) : null, S && S.at ? tr("b_last", { t: fmtSeen(S.at) }) : null].filter(Boolean).join(" "), away.mute ? null : el("button", { class: "btn", type: "button", onclick: startService }, icon("refresh"), tr("b_start")));
  else if (away) say("calm", tr(updating ? "b_updating" : away.phase === "back" ? "b_restarting" : "b_starting"));
  else if (!S) say("", "");
  else if (busy(S)) say("", tr("b_busy", { t: fmtTime(S.at) }));
  else if (S.observe_only) say("", tr("b_observe"));
  else if (modState() === "no_claude") say("", tr("b_no_claude"));
  else if (S.claude_auth) say("", tr("b_other_auth"));
  else if (S.obstacle) say("bad", S.obstacle.text);
  else if (S.switching) say("calm", S.switching.text);
  else say(...nowhere());
}
// What to say when no account can take some sessions (`S.nowhere`), and in which colour.
function nowhere() {
  const n = S.nowhere, back = (n && n.back) || [];
  if (!n) return ["", ""];
  // With nobody to switch to, the banner that asks for the sign-ins says it all.
  if (!n.windows && (acct(S.active) || {}).no_plan) return ["bad", tr("b_no_plan", { a: lab(S.active) })];
  if (!n.windows) return S.sign_in && !S.accounts.some((a) => a.place === "resting") ? ["", ""] : ["bad", tr("b_signed_out")];
  if (n.choose) return [n.partly ? "" : "bad", tr("b_choose", { a: lab(S.active) })];
  if (!back.length) return ["", ""];
  return n.partly ? ["", tr("b_model_out", { w: prettyWindows(n.windows), a: lab(back[0]), t: fmtWhen(back[1]) })]
    : ["bad", tr("b_all_out", { a: lab(back[0]), t: fmtWhen(back[1]) })];
}
// The accounts to sign in again, all with one click; or the window where that goes on.
function askBanner() {
  const b = document.getElementById("ask"), q = S.sign_in, s = S.sitting;
  b.hidden = !(q || s);
  if (b.hidden) return;
  const soon = q && q.before_ms && q.before_ms - Date.now() < 86400000;
  const day = q && q.before_ms && new Date(q.before_ms).toLocaleString(lang, { day: "numeric", month: "long", ...(soon ? { hour: "2-digit", minute: "2-digit" } : {}) });
  b.className = "banner" + (!s && q.accounts.some((n) => (acct(n) || {}).ended) ? " bad" : "");
  draw(b, s ? el("span", { class: "spinner" }) : icon("key"),
    el("span", { class: "grow", text: s ? tr("b_sitting", { n: s.n, of: s.of, ...inBrowser() }) : askText(q, day) }),
    s && s.account && s.of > 1 ? el("button", { class: "btn", type: "button", "data-k": "skip", disabled: runs("skip"), onclick: () => act(() => call("renew.skip"), null, { key: "skip" }) }, tr("sit_skip")) : null,
    el("button", { class: "btn", type: "button", "data-k": "go", disabled: runs("signin"), onclick: () => signIn(null) }, runs("signin:") ? el("span", { class: "spinner" }) : null, tr(s ? "sit_show" : "sign_in")));
}
// The browser where the sitting takes place, when it is known.
function inBrowser() {
  const w = S.web || {};
  return w.browser ? { b: browserName(w.browser) } : {};
}
// « 5 accounts to sign in again »: before when, and how many have already ended.
function askText(q, day) {
  if (day && q.ended && q.n > 1) return tr(q.ended === 1 ? "b_sign_in_mixed_one" : "b_sign_in_mixed_other", { n: q.n, e: q.ended, d: day });
  return day ? trn("b_sign_in_by", q.n, { d: day }) : trn("b_sign_in", q.n);
}
// What is under a button held down stays as it is until the button is released: the click then means
// what the person saw.
let pressedAt = 0, drawOwed = false;
document.addEventListener("pointerdown", () => { pressedAt = Date.now(); }, true);
for (const t of ["pointerup", "pointercancel"]) document.addEventListener(t, () => { pressedAt = 0; if (drawOwed) setTimeout(render, 0); }, true);
let lastReady = 0, lastLang = null;
// Draw the window from what the service said last. `force`: also under a button held down.
function render(force, pageChanged) {
  if (force !== true && Date.now() - pressedAt < 1500) {
    if (!drawOwed) setTimeout(() => { if (drawOwed) render(true); }, 1500);
    drawOwed = true;
    return;
  }
  drawOwed = false;
  if (!S) { showBanner(); return; }
  const chosen = S.settings.language;
  lang = I18N[chosen] ? chosen : I18N[S.language] ? S.language : "en";
  document.documentElement.lang = lang;
  const langChanged = lang !== lastLang;
  if (langChanged) { lastLang = lang; renderWindowButtons(); }
  renderBar();
  if (langChanged) { moveTabIndicator(false); document.getElementById("legal").textContent = tr("disclaimer"); }
  showBanner();
  askBanner();
  const main = document.getElementById("page");
  const root = el("div", { id: "page-in", class: pageChanged === true ? "enter" : null, "data-k": page, inert: !!away && away.phase !== "back" });
  ({ accounts: renderAccounts, sessions: renderSessions, journal: renderJournal })[page](root);
  draw(main, root);
  if (pageChanged === true) main.scrollTop = 0;
  if (openPop && !openPop.anchor.isConnected) closePop();
  renderLogin();
  paintGuideStatus();
  syncCic();
  if (settingsRepaint) settingsRepaint();
  for (const m of [...modals]) { if (m.about && !acct(m.about)) m.close(); else if (m.follow) m.follow(); }
  const ready = (S.resume || []).filter((e) => e.state === "ready").length, more = ready > lastReady;
  lastReady = ready;
  if (more) {
    if (page !== "sessions") go("sessions");
    raise();
    win().requestUserAttention(2).catch(() => {});
  }
}

// ---------- the service ----------
// It answers `state` once something changed since `rev`, or with nothing after a while: the window
// hears of each change at once, and asks three times a minute at rest. An older service answers at
// once each time: it is asked every 1.5 s.
const WAIT_MS = 20000, POLL_MS = 1500, SILENT_MS = 10000;
let lastJson = "", everOk = false;
let poke = () => {}, waiting = [];
// Ask now; done once the window shows the answer.
const refresh = () => new Promise((done) => { waiting.push(done); poke(); });
async function follow() {
  let rev = null;
  for (;;) {
    const due = waiting.splice(0), wait = !due.length && rev !== null;
    const poked = new Promise((r) => { poke = () => r(null); });
    // One that takes the question and says nothing is no better than one that is away.
    let mute;
    const silence = new Promise((ok) => { mute = setTimeout(() => ok({ e: "the service did not answer" }), (wait ? WAIT_MS : 0) + SILENT_MS); });
    const answer = call("state", wait ? { rev, wait_ms: WAIT_MS } : {}).then((st) => ({ st }), (e) => ({ e }));
    const r = await Promise.race([answer, silence, ...(wait ? [poked] : [])]);
    clearTimeout(mute);
    if (!r) continue;
    if (!(wait && r.st === null)) take(r.st, !!due.length, r.e);
    rev = r.st && r.st.rev !== undefined ? r.st.rev : r.st === null && wait ? rev : null;
    for (const done of due) done();
    if (rev === null && !waiting.length) await Promise.race([new Promise((ok) => setTimeout(ok, POLL_MS)), poked]);
  }
}
function take(st, always, e) {
  if (!st || !st.accounts || !st.settings) { lost(/did not answer/.test(String(e))); return; }
  const back = !!away;
  away = null;
  if (back && journal && journal.missed) journal = { ...journal, seen: null };
  if (!everOk) {
    everOk = true;
    frame.classList.remove("booting");
    // A window opened after a while: look for a new version now rather than at the next hourly check.
    lookForUpdate(st, 600000);
  }
  S = st;
  adopt(st, true);
  for (const w of [...watching]) w(st);
  const j = JSON.stringify({ ...st, at: 0, rev: 0, step: 0, busy_ms: busy(st) });
  if (always || back || j !== lastJson) {
    lastJson = j;
    try { render(); } catch (e) { console.error(e); }
  }
  // After render, which sets the language the offer is written in.
  updateNotices(st);
  if (outdated(st)) { store.set("restarted_for", st.version); invoke("restart").catch(() => {}); return; }
}
// Wait until the service's state says how something ended (`seen` gives it, or nothing yet), `ms` at most.
const watching = new Set();
function until(seen, ms) {
  return new Promise((resolve) => {
    const look = (st) => { const r = seen(st); if (r) end(r); };
    const timer = setTimeout(() => end(undefined), ms);
    const end = (r) => { clearTimeout(timer); watching.delete(look); resolve(r); };
    watching.add(look);
  });
}
// The service does not answer. It starts again by itself, or the window's program starts it (`call`),
// within some twenty seconds; past that, the person is told, and has a button.
let away = null; // { since, phase: "back", "starting" (asked here) or "down", why, mute: it runs, and says nothing }
function lost(mute) {
  const now = Date.now();
  if (!away) away = { since: now, phase: "back", why: null };
  away.mute = !!mute;
  if (away.phase === "back" && now - away.since > (updating ? 120000 : 25000)) away.phase = "down";
  if (!everOk) booting();
  showBanner();
}
// The button: a service the person had stopped, too.
async function startService() {
  const mine = away;
  if (!mine || mine.phase === "starting") return;
  Object.assign(mine, { phase: "starting", why: null });
  showBanner();
  try { await invoke("start_service"); } catch (e) { mine.why = String(e); }
  setTimeout(() => { if (away === mine) { mine.phase = "down"; if (!everOk) booting(); showBanner(); } }, mine.why ? 0 : 15000);
}
// Until the service has answered once, the page says that it is connecting (both may be starting).
function booting() {
  frame.classList.add("booting");
  draw(document.getElementById("page"), away && away.phase === "down" ? null : el("div", { class: "boot" }, el("span", { class: "spinner" }), tr("b_connecting")));
}
function lookForUpdate(st, age) {
  const up = st.update || {};
  if (st.settings.check_updates !== false && (!up.checked_at || Date.now() - up.checked_at > age)) call("update.check").then(refresh, () => {});
}
// This window's own version, to tell it from the service's.
let version = null;
try { T.app.getVersion().then((v) => { version = v; }, () => {}); } catch { /* outside Tauri */ }
// Whether this window is older than its service (an update that could not close it) and starts again
// on the program that is there now: once for each version, and only while nobody uses it.
function outdated(st) {
  const newer = version && st.version && version !== "0.0.0" && st.version.localeCompare(version, "en", { numeric: true }) > 0;
  return newer && !updating && !modals.length && !openPop && !running.size && Date.now() - usedAt > 60000 && store.get("restarted_for", "") !== st.version;
}
// The person uses the window (a dialog is open, a key, a click): an automatic update, which closes it,
// waits for a pause.
let usedAt = 0;
function used() {
  if (Date.now() - usedAt < 30000) return;
  usedAt = Date.now();
  call("window.used").catch(() => {}); // a service without it has nothing to wait for
}
for (const t of ["pointerdown", "keydown", "wheel"]) document.addEventListener(t, used, { capture: true, passive: true });
const inDialog = () => { if (modals.length && !updating) used(); };
setInterval(inDialog, 30000);
// Browsers installed here (Flatpak ones too on Linux), for the browser choice and the guide; null until known.
let BROWSERS = null;
const findBrowsers = () => invoke("browsers").then((l) => { BROWSERS = l || []; if (S) render(); }).catch(() => {});
findBrowsers();
lang = (() => { const l = (navigator.language || "en").slice(0, 2); return I18N[l] ? l : "en"; })();
booting();
// A window left open for long: look again when it comes back to the front.
window.addEventListener("focus", () => { if (S && S.settings) lookForUpdate(S, 3600000); });
follow();
// What only time changes: a limit that is over, « today » that is yesterday.
setInterval(() => { if (S && !away) render(); }, 60000);
