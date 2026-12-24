// Claude Bascule's popup, opened from the browser's toolbar: the accounts and their quotas,
// switching, the sessions to resume and the automatic switch, whether the app's window is open or
// not (the service runs on its own). Every value comes from the service (`popup.state`, a view
// made for the browser: no token), every action is one of the few the service allows a browser
// (control::POPUP_METHODS), relayed by background.js through the native messaging host.
// Strings: shared/i18n.js; drawing: shared/dom.js, both the app's own (tools/sync-extension.sh).
"use strict";

// ---------- strings ----------
const pickLang = (l) => { const k = String(l || "").slice(0, 2).toLowerCase(); return I18N[k] ? k : "en"; };
let S = null, lang = pickLang(navigator.language);
function tr(key, vars = {}) {
  const s = (I18N[lang] && I18N[lang][key]) ?? I18N.en[key] ?? key;
  return spaced(s.replace(/\{(\w+)\}/g, (_, k) => vars[k] ?? (k === "b" ? theBrowser() : "")), lang);
}
const trn = (base, n, vars = {}) => tr(base + (new Intl.PluralRules(lang === "pt" ? "pt-PT" : lang).select(n) === "one" ? "_one" : "_other"), { n, ...vars });
const theBrowser = () => ((S && S.browser_name) || "Chrome").replace(/^(Google|Microsoft) /, "");
// An error in the person's words (ERRORS, shared/i18n.js), as the app has them.
function sayError(raw, account) {
  const found = ERRORS.find(([re]) => re.test(raw));
  if (!found) return tr("e_other", { m: raw });
  const [, x, y] = raw.match(found[0]);
  return tr(found[1], { a: account || tr("this_account"), x, y });
}

// ---------- the service, through background.js ----------
function call(method, params = {}) {
  return new Promise((resolve, reject) => {
    chrome.runtime.sendMessage({ popup: method, params }, (r) => {
      if (chrome.runtime.lastError || !r) return reject({ kind: "host", detail: chrome.runtime.lastError && chrome.runtime.lastError.message });
      if (r.error) return reject({ kind: r.error, detail: r.detail || "" });
      resolve(r.result);
    });
  });
}
const notRunning = (e) => e && e.kind === "service" && /not running/i.test(e.detail || "");

// ---------- icons (the app's Lucide shapes, app/ui/app.js) ----------
const ICON = {
  swap: "M4 8h13l-3.5-3.5M20 16H7l3.5 3.5", refresh: "M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7", key: "M15 7a4 4 0 1 1-3.9 5H3v3h3v3h3v-3h2.1A4 4 0 0 1 15 7z",
  check: "M20 6 9 17l-5-5", alert: "M12 9v4M12 17h.01M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z",
  x: "M18 6 6 18M6 6l12 12", send: "M22 2 11 13M22 2l-7 20-4-9-9-4z", bolt: "M13 2 4 14h7l-1 8 9-12h-7z", download: "M12 3v12M7 10l5 5 5-5M5 21h14",
  user: "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M9 11a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM19 8v6M22 11h-6",
  open: "M15 3h6v6M10 14 21 3M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6",
};
// Claude's mark (Simple Icons 15.0.0, CC0), for the account claude.ai uses in this browser.
const CLAUDE = "m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z";
const SVG = "http://www.w3.org/2000/svg";
function icon(name, d = ICON[name], cls) {
  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("aria-hidden", "true");
  if (cls) svg.setAttribute("class", cls);
  const p = document.createElementNS(SVG, "path");
  p.setAttribute("d", d || "");
  svg.append(p);
  return svg;
}
// An account's icon (shared/avatars.js, the app's), or its initial.
function avatar(a) {
  const shapes = a.icon && typeof AVATAR_ICONS !== "undefined" && Object.hasOwn(AVATAR_ICONS, a.icon) && AVATAR_ICONS[a.icon];
  const style = `--hue:${hueOf(a)}`;
  if (shapes) {
    const svg = document.createElementNS(SVG, "svg");
    svg.setAttribute("viewBox", "0 0 24 24");
    svg.setAttribute("aria-hidden", "true");
    svg.innerHTML = shapes; // constant Lucide shapes from avatars.js, never data
    return el("div", { class: "avatar", style }, svg);
  }
  const initial = String(a.label || a.name || "?").replace(/[^\p{L}\p{N}]/gu, "").slice(0, 1).toUpperCase() || "?";
  return el("div", { class: "avatar", style, text: initial });
}

// ---------- helpers ----------
const fmtTime = (ms) => new Date(ms).toLocaleTimeString(lang, { hour: "2-digit", minute: "2-digit" });
// A time: the hour today, the weekday and hour within a week, else the date and hour (as the app).
function fmtWhen(when) {
  const d = new Date(when);
  if (d.toDateString() === new Date().toDateString()) return fmtTime(d);
  if (Math.abs(d - Date.now()) < 6 * 86400000) return d.toLocaleString(lang, { weekday: "short", hour: "2-digit", minute: "2-digit" });
  return d.toLocaleString(lang, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
}
const HUES = ["#7c5cff", "#0ea5c6", "#e0559b", "#5b7cfa", "#c2410c"];
const hueOf = (a) => HUES[(a.index || 0) % HUES.length];
// A bar's colour follows its fill (OKLCH hues): green, yellow, orange, red (as the app).
const HUE_STOPS = [[0, 150], [50, 122], [75, 92], [90, 58], [100, 27]];
function levelHue(p) {
  p = Math.max(0, Math.min(100, p));
  for (let i = 1; i < HUE_STOPS.length; i++) {
    const [p1, h1] = HUE_STOPS[i], [p0, h0] = HUE_STOPS[i - 1];
    if (p <= p1) return Math.round(h0 + (h1 - h0) * ((p - p0) / (p1 - p0)));
  }
  return HUE_STOPS[HUE_STOPS.length - 1][1];
}
function plan(a) {
  const m = String(a.tier || "").match(/max_(\d+)x/);
  return m ? `Max ${m[1]}x` : a.subscription ? a.subscription[0].toUpperCase() + a.subscription.slice(1) : "";
}
function thresholdFor(name) {
  const k = name.startsWith("model:") || name === "seven_day_opus" || name === "seven_day_sonnet" ? "model" : name;
  return (S.thresholds || {})[k] ?? S.threshold_percent ?? 95;
}
const winName = (w) => (w.startsWith("model:") ? w.slice(6) : w === "seven_day_overage_included" ? tr("clear_model_week") : I18N.en["w_" + w] ? tr("w_" + w) : w.replace(/^limit:/, "").replace(/_/g, " "));
function usageError(a) {
  const t = a.read_at ? fmtWhen(a.read_at) : tr("read_never");
  const key = a.error === "rate_limited" ? "err429" : "err_" + a.error;
  return tr(I18N.en[key] ? key : "err_other", { t });
}

// ---------- tooltip, toasts ----------
const tipEl = document.getElementById("tip");
document.addEventListener("mouseover", (e) => {
  const t = e.target.closest && e.target.closest("[data-tip]");
  if (!t) { tipEl.hidden = true; return; }
  tipEl.textContent = t.dataset.tip;
  tipEl.hidden = false;
  const r = t.getBoundingClientRect(), w = tipEl.offsetWidth, h = tipEl.offsetHeight;
  const left = Math.max(8, Math.min(innerWidth - w - 8, r.left + r.width / 2 - w / 2));
  const below = r.bottom + 8 + h < innerHeight;
  tipEl.style.left = left + "px";
  tipEl.style.top = (below ? r.bottom + 8 : r.top - h - 8) + "px";
});
document.addEventListener("mouseleave", () => { tipEl.hidden = true; });
// A line at the bottom; an error stays until its cross is pressed.
function toast(text, bad, detail) {
  const t = el("div", { class: "toast" + (bad ? " bad" : ""), role: bad ? "alert" : null, "data-tip": detail && detail !== text ? detail : null }, icon(bad ? "alert" : "check"), el("span", { text }),
    bad ? el("button", { class: "icon-btn", type: "button", "aria-label": tr("close"), onclick: () => t.remove() }, icon("x")) : null);
  const box = document.getElementById("toasts");
  for (const o of box.querySelectorAll(".bad")) if (o.querySelector("span").textContent === text) o.remove();
  box.append(t);
  if (!bad) setTimeout(() => t.remove(), 2600);
}
// Do something the person asked for: its buttons wait meanwhile (`key` in `busy`), and a line says how
// it ended (`ok`: a text, or a function of the answer that gives one).
async function act(fn, ok, { key, account } = {}) {
  if (key && busy.has(key)) return;
  if (key) { busy.add(key); paint(); }
  try {
    const r = await fn();
    const said = typeof ok === "function" ? ok(r) : ok;
    if (said && said.bad) toast(said.bad, true); else if (said) toast(said);
  } catch (e) {
    if (e && e.kind === "host") down = "host";
    else if (notRunning(e)) down = "service";
    else { const raw = String((e && e.detail) || e); toast(sayError(raw, account), true, raw); }
  }
  if (key) busy.delete(key);
  if (!down) await refresh(true);
  paint();
}

// ---------- state ----------
let down = null; // "host" (no Claude Bascule here), "service" (not running), or null
let shown = "";
let confirming = null; // the account asked "Switch to …?"
let busy = new Set(); // actions in flight: "switch:<name>", "resume:<id>"…
let firstTry = true;
let asked = null; // { v, until }: the automatic switch as set here, until the service says it too

async function refresh(force) {
  try {
    S = await call("state");
    if (asked && (S.auto_switch === asked.v || Date.now() > asked.until)) asked = null;
    if (asked) S.auto_switch = asked.v;
    down = null;
    if (S.language) lang = pickLang(S.language);
  } catch (e) {
    down = e && e.kind === "host" ? "host" : notRunning(e) ? "service" : down;
    if (!down) { const raw = String((e && e.detail) || e); toast(sayError(raw), true, raw); }
  }
  firstTry = false;
  const key = JSON.stringify([S && { ...S, at: 0 }, down, lang, confirming, [...busy]]);
  if (force || key !== shown) { shown = key; paint(); }
}

// ---------- painting ----------
const page = document.getElementById("page");
function paint() {
  document.documentElement.lang = lang;
  paintBar();
  paintBanner();
  // The app opens through the service: not when it cannot be reached.
  const open = document.getElementById("open");
  open.hidden = !!down;
  draw(open, icon("open"), tr("popup_open"));
  document.getElementById("ver").textContent = S && S.version && !down ? "v" + S.version : "";
  if (!S && !down) {
    draw(page, firstTry ? null : el("div", { class: "loading" }, el("span", { class: "spinner" }), tr("b_connecting")));
    return;
  }
  if (down && !S) { draw(page); return; }
  page.classList.toggle("away", !!down);
  const kids = [];
  const resume = S.resume || [];
  if (resume.length) kids.push(resumeList(resume));
  if (!(S.accounts || []).length) {
    kids.push(el("div", { class: "empty" }, el("div", { class: "empty-ico" }, icon("user")),
      el("h2", { text: tr("empty_title") }), el("p", { text: tr("empty_body") })));
  } else {
    if (resume.length) kids.push(el("div", { class: "sec" }, el("span", { text: tr("tab_accounts") })));
    for (const a of S.accounts) kids.push(card(a));
  }
  draw(page, kids);
  // Without the service it can be read, not used.
  for (const e of page.children) e.inert = !!down;
}

function paintBar() {
  const live = S && !down;
  const autoEl = document.getElementById("auto");
  if (live) {
    const on = !!S.auto_switch;
    draw(autoEl, el("label", { class: "toggle", "data-tip": on ? tr("auto_on") : tr("auto_off") },
      el("input", { type: "checkbox", role: "switch", checked: on, "aria-label": on ? tr("auto_on") : tr("auto_off"),
        onchange: (ev) => { const v = ev.currentTarget.checked; S.auto_switch = v; asked = { v, until: Date.now() + 60000 }; act(() => call("settings", { settings: { auto_switch: v } }).catch((e) => { asked = null; throw e; }), null, { key: "auto" }); } }),
      el("span", { class: "tg" }, el("span", { class: "knob" }, icon("bolt")))));
  } else draw(autoEl);
  const updEl = document.getElementById("upd");
  draw(updEl, live && S.update ? el("button", { class: "upd-pill", type: "button", "data-tip": tr("update_tip", { v: S.update }),
    onclick: openApp }, icon("download"), el("span", { text: tr("update_pill") })) : null);
  const rr = document.getElementById("reread");
  rr.hidden = !(live && (S.accounts || []).length);
  rr.dataset.tip = tr("reread");
  rr.setAttribute("aria-label", tr("reread"));
  rr.classList.toggle("spin", busy.has("reread"));
  rr.disabled = busy.has("reread");
  if (!rr.firstChild) rr.append(icon("refresh"));
}

function paintBanner() {
  const b = document.getElementById("banner");
  // On Windows only the installer makes the link.
  const lost = /Windows/.test(navigator.userAgent) ? "popup_no_host_win" : "popup_no_host";
  const text = down === "host" ? tr(lost) : down === "service" ? tr("popup_down")
    : S && S.busy_since ? tr("b_busy", { t: fmtTime(S.busy_since) }) : S && S.observe_only ? tr("b_observe") : (S && (S.obstacle || S.switching)) || "";
  b.hidden = !text;
  b.className = "banner" + (down ? " bad" : "");
  if (text) draw(b, icon("alert"), el("span", { text }));
  // The accounts to sign in again, all with one click: claude.ai's sign-in opens in this browser.
  const ask = document.getElementById("ask"), q = !down && S && !S.sitting && S.sign_in;
  ask.hidden = !q;
  if (!q) return;
  const day = q.before_ms && new Date(q.before_ms).toLocaleDateString(lang, { day: "numeric", month: "long" });
  const mixed = day && q.ended && q.n > 1;
  draw(ask, icon("key"), el("span", { text: mixed ? tr(q.ended === 1 ? "b_sign_in_mixed_one" : "b_sign_in_mixed_other", { n: q.n, e: q.ended, d: day })
    : day ? trn("b_sign_in_by", q.n, { d: day }) : trn("b_sign_in", q.n) }),
    el("button", { class: "btn ink", type: "button", disabled: busy.has("sign_in"), onclick: signIn }, tr("sign_in")));
}
// One window opens for all of them (the app's own when this browser cannot do it).
function signIn() {
  act(async () => { await call("sign_in"); window.close(); }, null, { key: "sign_in" });
}

function meter(name, w, offText) {
  if (!w) {
    return el("div", { class: "meter off", "data-k": name, "data-tip": offText },
      el("div", { class: "m-top" }, el("span", { class: "m-name ellipsis", text: name }), el("span", { class: "m-val", text: "—" })),
      el("div", { class: "track" }));
  }
  const h = levelHue(w.percent);
  const th = thresholdFor(w.name);
  const tip = [w.resets_at && new Date(w.resets_at) > Date.now() ? tr("resets_on", { t: fmtWhen(w.resets_at) }) : null, S.anticipate ? tr("threshold_tip", { p: th }) : null].filter(Boolean).join(" · ");
  return el("div", { class: "meter", "data-k": name, "data-tip": tip || null },
    el("div", { class: "m-top" }, el("span", { class: "m-name ellipsis", text: name }),
      el("span", { class: "m-val", style: w.percent >= 70 ? `color:oklch(var(--lvl-tl) var(--lvl-c) ${h})` : null }, String(Math.round(w.percent)), el("small", { text: " %" }))),
    el("div", { class: "track" }, el("div", { class: "fill", style: `width:${Math.min(100, Math.max(w.percent, 1.5))}%;--h:${h}` }),
      S.anticipate ? el("span", { class: "cut", style: `left:${Math.min(99.5, th)}%` }) : null));
}

function card(a) {
  const active = a.place === "active";
  const wins = a.windows || [];
  const find = (n) => wins.find((w) => w.name === n);
  const is20x = /max_20x/.test(a.tier || "");
  const read = !!a.read_at;
  const sub = [];
  if (plan(a)) sub.push(el("span", { text: plan(a) }));
  if (active && S.sessions) sub.push(el("span", { text: trn("active", S.sessions) }));
  // A Claude Code sign-in ended (a.ended), or ends by a.renew_by; it is being made again (a.renewing), or
  // the user has to (a.asks), from the banner.
  if (a.credential_manager) sub.push(el("span", { class: "warn", text: tr("credman_short"), "data-tip": tr("credman_note") }));
  else if (a.place === "signed_out") sub.push(el("span", { class: "warn", text: tr(a.ended && a.ended !== "replaced" ? "signin_ended" : "signed_out") }));
  if (a.renewing) sub.push(el("span", { text: tr("renew_running") }));
  else if (a.renew_by && a.place !== "signed_out") sub.push(el("span", { class: "warn", text: tr("renew_short", { d: fmtWhen(a.renew_by) }) }));
  // Out of some models only, it goes on with the others: which ones.
  const out = a.exhausted_windows || [], models = out.some((w) => ["five_hour", "seven_day"].includes(w)) ? [] : out;
  if (a.exhausted_until && a.exhausted_until > Date.now()) sub.push(el("span", { class: "warn", text: [...models.map(winName), tr("until", { t: fmtWhen(a.exhausted_until) })].join(" · ") }));
  if (a.in_rotation === false) sub.push(el("span", { text: tr("out_rot") }));
  const sw = "switch:" + a.name;
  let action;
  if (active) action = el("span", { class: "badge", text: tr("in_service") });
  else if (a.place === "resting") {
    action = el("button", { class: "btn go", type: "button", disabled: switching(), onclick: () => { confirming = confirming === a.name ? null : a.name; paint(); const q = page.querySelector(".confirm"); if (q) q.scrollIntoView({ block: "nearest" }); } },
      busy.has(sw) ? el("span", { class: "spinner" }) : icon("swap"), tr("switch_here"));
  } else if (a.place === "signed_out") { // else its place is not known yet: the service has just started
    action = a.asks ? el("button", { class: "btn", type: "button", onclick: signIn }, icon("key"), tr("sign_in_again"))
      : el("button", { class: "btn", type: "button", "data-tip": tr("popup_in_app"), onclick: openApp }, icon("key"), tr(a.ended ? "sign_in_again" : "sign_in"));
  }
  const web = S.web_account === a.name ? el("span", { class: "where", "data-tip": tr("where_web_on") }, icon("claude", CLAUDE, "brand")) : null;
  const head = el("div", { class: "c-head" }, avatar(a),
    el("div", { class: "c-id" },
      el("div", { class: "c-name" }, el("span", { class: "ellipsis", text: a.label || a.name, "data-tip": a.label || a.name }), web),
      sub.length ? el("div", { class: "c-sub" }, sub) : null),
    action);
  const unread = tr(a.credential_manager ? "unknown" : "not_read");
  const meters = el("div", { class: "meters" },
    meter(tr("w_five_hour"), find("five_hour"), is20x ? tr("na") : read ? tr("not_running") : unread),
    meter(tr("w_seven_day"), find("seven_day"), read ? tr("not_running") : unread),
    wins.filter((w) => !["five_hour", "seven_day"].includes(w.name)).map((w) => meter(winName(w.name), w)));
  const err = a.error ? el("div", { class: "err", text: usageError(a) }) : null;
  const ask = confirming === a.name && a.place === "resting" ? el("div", { class: "confirm" },
    el("span", { text: tr("switch_title", { a: a.label || a.name }) }),
    el("button", { class: "btn flat", type: "button", onclick: () => { confirming = null; paint(); } }, tr("cancel")),
    el("button", { class: "btn ink", type: "button", onclick: () => switchTo(a) }, tr("switch_go"))) : null;
  return el("article", { class: "card" + (active ? " active" : "") + (a.place === "signed_out" ? " off" : ""), "data-k": a.name, style: `--hue:${hueOf(a)}` }, head, meters, err, ask);
}

const switching = () => [...busy].some((k) => k.startsWith("switch:"));
function switchTo(a) {
  confirming = null;
  act(() => call("switch", { to: a.name }), tr("switched", { a: a.label || a.name }), { key: "switch:" + a.name, account: a.label || a.name });
}
// The sessions that had left the list when the service was asked.
const goneSaid = (entries) => (r) => {
  const gone = ((r && r.unknown) || []).map((id) => (entries.find((e) => e.session === id) || {}).title || id);
  return gone.length ? { bad: tr("resume_gone", { s: gone.join(", ") }) } : null;
};

// A try that is not for this minute.
const later = (e) => e.state === "pending" && e.ready_at_ms - Date.now() > 60000;
function resumeList(entries) {
  const sendable = entries.filter((e) => ["ready", "needs_you", "failed"].includes(e.state));
  const left = entries.filter((e) => e.state !== "resumed").length;
  const head = el("div", { class: "sec" }, el("span", {}, tr("to_resume"), left ? el("span", { class: "n", text: String(left) }) : null),
    sendable.length >= 2 ? el("button", { class: "btn ink", type: "button", disabled: busy.has("send"), onclick: () => act(() => call("resume", { sessions: sendable.map((e) => e.session) }), goneSaid(sendable), { key: "send" }) },
      icon("send"), trn("send_all", sendable.length)) : null);
  const rows = entries.map((e) => {
    const can = ["ready", "needs_you", "failed"].includes(e.state);
    const cls = { resumed: "go", ready: "caution", failed: "stop", needs_you: "stop" }[e.state] || "";
    const key = "send:" + e.session, going = busy.has(key) || busy.has("send");
    return el("div", { class: "tile", "data-k": e.session },
      el("div", { style: "min-width:0;display:grid;gap:1px" },
        el("div", { class: "t" }, el("span", { class: "ellipsis", text: e.title || e.session, "data-tip": e.title || e.session }), el("span", { class: "state " + cls, text: later(e) ? fmtWhen(e.ready_at_ms) : tr("st_" + e.state) })),
        e.blocked_at_ms ? el("div", { class: "s ellipsis", text: tr("blocked", { t: fmtWhen(e.blocked_at_ms) }) }) : null),
      can ? el("button", { class: "icon-btn", type: "button", "data-tip": tr("popup_resume"), "aria-label": tr("popup_resume"),
        disabled: going, onclick: () => act(() => call("resume", { sessions: [e.session] }), goneSaid([e]), { key }) }, going ? el("span", { class: "spinner" }) : icon("send")) : el("span"),
      el("button", { class: "icon-btn", type: "button", "data-tip": tr("dismiss"), "aria-label": tr("dismiss"),
        onclick: () => act(() => call("dismiss", { sessions: [e.session] }), null, { key: "dismiss:" + e.session }) }, icon("x")));
  });
  return el("div", { style: "display:grid;gap:6px" }, head, rows);
}

// The popup goes once the window shows or comes forward.
function openApp() {
  act(async () => { const r = await call("open"); if (!r || r.opened !== false) window.close(); else throw { detail: "the window did not open" }; }, null, { key: "open" });
}

document.getElementById("open").addEventListener("click", openApp);
document.getElementById("reread").addEventListener("click", () => act(() => call("reread"), rereadSaid, { key: "reread" }));
// How a re-read went, for the accounts that could not be read.
function rereadSaid(r) {
  const name = (x) => (((S && S.accounts) || []).find((a) => a.name === x.account) || {}).label || x.account;
  const bad = (r && r.failed) || [], held = (r && r.held) || [];
  if (bad.length) return { bad: tr("reread_failed", { a: bad.map(name).join(", ") }) };
  if (held.length) return { bad: tr("reread_held", { a: held.map(name).join(", "), t: fmtWhen(held[0].until_ms) }) };
  return tr("reread_ok");
}

paint();
refresh(true);
// A popup lives a few seconds: the numbers follow the service while it is open.
setInterval(() => refresh(false), 2000);
// Before the first answer, nothing; after 400 ms, "connecting".
setTimeout(() => { if (!S && !down) { firstTry = false; paint(); } }, 400);
