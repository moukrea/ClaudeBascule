// Claude Bascule Connector: tells Claude Bascule which account claude.ai is signed in with in this
// browser (and its session, kept by Claude Bascule in its private vault), and applies the session
// Claude Bascule asks for. It talks only to the Claude Bascule program on this computer, through
// the browser's native messaging. Cookies are never logged. It also relays its popup's requests
// (popup.html), and reloads itself when Claude Bascule's update rewrote its folder. For a Claude Code
// sign-in it also opens Claude Code's sign-in page, where the user signs in to claude.ai when Anthropic
// asks for it, and approves it, only when the page names the account (renewConsent).
"use strict";

const HOST = "io.github.moukrea.claudebascule";
const SESSION = ["sessionKey", "sessionKeyV3", "sessionKeyLC", "sessionKeyV3LC", "routingHint", "lastActiveOrg"];

let port = null;
let hostError = null; // why the browser could not start Claude Bascule (not installed here...)
let nextId = 1;
const pending = new Map();
let applying = false; // our own cookie changes are not captures
let captureTimer = null;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// Which browser this is (a profile of it), for Claude Bascule: a random id of its own. The service works
// with one at a time, and a claude.ai session only serves in the browser that signed in.
const CLIENT = chrome.storage.local.get("client").then(async ({ client }) => {
  if (!client) await chrome.storage.local.set({ client: (client = crypto.randomUUID()) });
  return client;
}).catch(() => "");

function connect() {
  if (port) return;
  try {
    port = chrome.runtime.connectNative(HOST);
  } catch (e) {
    port = null;
    return;
  }
  port.onMessage.addListener(onMessage);
  port.onDisconnect.addListener(() => {
    const e = chrome.runtime.lastError;
    hostError = e && e.message ? e.message : "disconnected";
    port = null;
    for (const [, p] of pending) p.reject(new Error(hostError));
    pending.clear();
  });
  hostError = null;
  serviceIs(true);
  hello();
  capture();
}

// ---- Updates: the folder this extension is loaded from is rewritten by each Claude Bascule
// update, but the browser keeps running the code it loaded. The service tells the folder's version
// in its answer to the hello; when it differs from ours, the extension reloads, once per version.
const MANIFEST = chrome.runtime.getManifest();
let updateWaits = null; // the folder's version, when renewals hold the reload

async function hello() {
  // `can`: what this Connector knows beyond the first ones' commands.
  rpc("web.hello", { client: await CLIENT, version: MANIFEST.version, browser: navigator.userAgent, self_update: true, can: ["sign_in", "look"] })
    .then((r) => {
      selfUpdate(r && r.folder_version);
      if (r && r.sitting === false) closeWaiting();
    })
    .catch(() => {});
}

async function selfUpdate(folder) {
  if (!folder || folder === MANIFEST.version) return;
  // A copy from a store updates through its store; only a folder loaded unpacked is ours to reload.
  if (MANIFEST.update_url) return;
  const self = chrome.management && chrome.management.getSelf ? await chrome.management.getSelf().catch(() => null) : null;
  if (self && self.installType !== "development") return;
  // Never in a loop: once for this change of version (a browser that loads another folder
  // stays as it is), and at most three times in ten minutes.
  const now = Date.now();
  const { reloads = [] } = await chrome.storage.local.get("reloads");
  const recent = reloads.filter((r) => now - r.at < 600000);
  if (reloads.some((r) => r.from === MANIFEST.version && r.to === folder) || recent.length >= 3) return;
  // After the commands under way, and not while renewals hold claude.ai on another account (what it was
  // on is kept in this extension's memory only): once they are done.
  chain = chain.then(async () => {
    if ((await chrome.storage.session.get("renewBefore")).renewBefore) { updateWaits = folder; return; }
    await chrome.storage.local.set({ reloads: [...reloads.slice(-9), { from: MANIFEST.version, to: folder, at: now }] });
    chrome.runtime.reload();
  }).catch(() => {});
}

function rpc(method, params) {
  return new Promise((resolve, reject) => {
    if (!port) return reject(new Error("not connected"));
    const id = nextId++;
    pending.set(id, { resolve, reject });
    port.postMessage({ id, method, params });
  });
}

// The service's commands run one after the other: two at once would mix two accounts' cookies. One
// that hangs lets the next go after its time (one where the user signs in has much more).
let chain = Promise.resolve();
function run(cmd) {
  const most = cmd.type !== "renew_consent" ? 60000 : cmd.sitting ? 2100000 : 120000;
  chain = chain.then(() => Promise.race([handle(cmd), sleep(most)])).catch(() => {});
}

function onMessage(m) {
  if (m && m.push && m.push.type === "service") { serviceIs(m.push.up); return; }
  if (m && m.push) {
    // Not behind the page the user is signing in on: its window comes to the front, it is over, or the
    // service restarted meanwhile and asks who is there.
    if (m.push.type === "renew_show") { showSitting(); return; }
    if (m.push.type === "renew_skip") { skipped = true; return; }
    if (m.push.type === "reload") { hello(); capture(); return; }
    // The page being followed is no longer waited for: they are done, or Claude Code gave it up.
    if (m.push.type === "renew_end") sittingOver = true;
    if (following && /^renew_(put|end)$/.test(m.push.type)) following.over = true;
    run(m.push);
    return;
  }
  const p = m && pending.get(m.id);
  if (!p) return;
  pending.delete(m.id);
  if (m.error) p.reject(new Error(m.error)); else p.resolve(m.result);
}

// The host runs and Claude Bascule's service does not, for two minutes: the icon says so, since nothing
// else on the computer does then. The popup says what it means.
function serviceIs(up) {
  if (!chrome.action) return;
  chrome.action.setBadgeBackgroundColor({ color: "#c0392b" });
  chrome.action.setBadgeText({ text: up ? "" : "!" });
}

const urlOf = (c) => `https://${c.domain.replace(/^\./, "")}${c.path || "/"}`;
// The session itself among claude.ai's cookies.
const keyOf = (list) => (list.find((c) => c.name === "sessionKey" || c.name === "sessionKeyV3") || {}).value || null;

async function sessionCookies() {
  const all = await chrome.cookies.getAll({ domain: "claude.ai" });
  return all.filter((c) => SESSION.includes(c.name) && c.domain.replace(/^\./, "") === "claude.ai");
}

// Who claude.ai says is signed in with the browser's own session: { email, session } where session
// is "valid", "invalid" (claude.ai no longer accepts it: the browser is in fact signed out),
// "unknown" (no clear answer, such as a challenge page) or "offline" (no answer at all).
async function claudeAccount() {
  let answered = false;
  for (const path of ["/api/account", "/api/bootstrap"]) {
    try {
      const r = await fetch("https://claude.ai" + path, { credentials: "include", headers: { accept: "application/json" }, signal: AbortSignal.timeout(15000) });
      answered = true;
      if (!(r.headers.get("content-type") || "").includes("json")) continue;
      const j = await r.json();
      if (r.ok) {
        const a = path === "/api/bootstrap" ? j.account : j;
        const email = a && (a.email_address || (a.account && a.account.email_address));
        if (email) return { email, session: "valid" };
        if (path === "/api/bootstrap") return { email: null, session: "invalid" };
        continue;
      }
      const code = j && j.error && j.error.details && j.error.details.error_code;
      if (r.status === 401 || code === "account_session_invalid") return { email: null, session: "invalid" };
    } catch (e) {
      // network trouble: the other address, then "offline"
    }
  }
  return { email: null, session: answered ? "unknown" : "offline" };
}

// When one of claude.ai's sign-in pages was last open here: a session that is new since then is the
// user's own doing, one claude.ai changed by itself is not.
const SIGN_IN_PAGE = /^https:\/\/claude\.ai\/(login|magic-link|signup|sso|auth)/;
chrome.tabs.onUpdated.addListener(async (tabId, info) => {
  if (!SIGN_IN_PAGE.test(info.url || "")) return;
  const { renewTabs = [], sitTab } = await chrome.storage.session.get(["renewTabs", "sitTab"]);
  // Not the page of a renewal made by itself: nobody signs in there. `loginOurs`: the sitting's window.
  if (!renewTabs.includes(tabId)) chrome.storage.session.set({ loginAt: Date.now(), loginOurs: tabId === sitTab });
});
let lastKey = null; // claude.ai's session as last seen
let signedInAt = 0; // when the user last signed in to claude.ai, with whichever account

async function capture() {
  if (!port || applying) return null;
  const cookies = await sessionCookies();
  const signedIn = cookies.some((c) => c.name === "sessionKey" || c.name === "sessionKeyV3");
  const { email, session } = signedIn ? await claudeAccount() : { email: null, session: "none" };
  const { loginAt = 0, loginOurs = false } = await chrome.storage.session.get(["loginAt", "loginOurs"]);
  const signed_in = Date.now() - loginAt < 3600000;
  const key = keyOf(cookies);
  if (session === "valid" && signed_in && lastKey !== key) signedInAt = Date.now();
  lastKey = key;
  try {
    return { ...(await rpc("web.capture", { client: await CLIENT, email, cookies, session, signed_in, ours: loginOurs })), session };
  } catch (e) {
    return null;
  }
}

// Before the account in place is left: its session is kept, or nothing is changed. One that could not be
// saved (a full disk) would be lost.
async function keep() {
  if (await capture()) return;
  if ((await sessionCookies()).some((c) => c.name === "sessionKey" || c.name === "sessionKeyV3")) {
    throw new Error("claude.ai's session could not be saved: nothing was changed");
  }
}

async function clearSession() {
  for (const c of await sessionCookies()) {
    await chrome.cookies.remove({ url: urlOf(c), name: c.name, storeId: c.storeId });
  }
}

async function setCookies(list) {
  for (const c of list) {
    // A cookie Chrome refuses must not stop the others (nor be silent).
    const d = { url: urlOf(c), name: c.name, value: c.value, path: c.path || "/", secure: !!c.secure, httpOnly: !!c.httpOnly };
    if (!c.hostOnly) d.domain = c.domain;
    if (c.sameSite && c.sameSite !== "unspecified") d.sameSite = c.sameSite;
    if (!c.session && c.expirationDate) d.expirationDate = c.expirationDate;
    if (d.sameSite === "no_restriction") d.secure = true;
    const r = await chrome.cookies.set(d).catch((e) => null);
    if (!r) rpc("web.result", { ok: false, to: null, error: `cookie ${c.name} refused: ${chrome.runtime.lastError ? chrome.runtime.lastError.message : "?"}` }).catch(() => {});
  }
}

async function reloadClaudeTabs() {
  const tabs = await chrome.tabs.query({ url: "https://claude.ai/*" });
  for (const t of tabs) chrome.tabs.reload(t.id).catch(() => {});
}

async function handle(cmd) {
  if (cmd.type === "switch") {
    let ok = false, error = null;
    try {
      await keep(); // the outgoing account's latest session
      const before = await sessionCookies();
      applying = true;
      await clearSession();
      await setCookies(cmd.cookies || []);
      applying = false;
      await reloadClaudeTabs();
      await new Promise((r) => setTimeout(r, 1500));
      const r = await capture();
      // claude.ai itself must name the account: a guess from the cookies is not enough.
      ok = !!r && r.account === cmd.to && r.checked !== false;
      if (!ok) {
        error = "claude.ai did not accept the saved session: sign this account in again in the browser";
        if (r && r.expired) {
          // That session is dead: the browser goes back to the account it had rather than
          // staying signed out.
          applying = true;
          await clearSession();
          await setCookies(before);
          applying = false;
          await reloadClaudeTabs();
          setTimeout(capture, 1500);
        }
      }
    } catch (e) {
      error = String(e);
    } finally {
      applying = false;
    }
    rpc("web.result", { ok, to: cmd.to, error }).catch(() => {});
  } else if (cmd.type === "cic_begin") {
    try {
      await cicBegin(cmd);
    } catch (e) {
      rpc("web.result", { ok: false, to: cmd.to, error: "Claude in Chrome move: " + e }).catch(() => {});
    }
  } else if (cmd.type === "cic_look") {
    // The options page Claude Bascule opened: in this profile, or beside another claude.ai?
    answer(cmd, { ok: (await chrome.tabs.query({})).some((t) => isOptions(t.pendingUrl || t.url)) });
  } else if (cmd.type === "cic_stop") {
    cic = null;
  } else if (cmd.type === "cic_cleanup") {
    // Claude in Chrome's options and leftover sign-in pages opened for the move.
    if (cicPage) chrome.tabs.remove(cicPage).catch(() => {});
    cicPage = null;
    for (const t of await chrome.tabs.query({})) {
      const u = t.url || "";
      if (isOptions(u) || u.startsWith("https://claude.ai/oauth/authorize")) chrome.tabs.remove(t.id).catch(() => {});
    }
  } else if (cmd.type === "renew_put") {
    answer(cmd, await renewPut(cmd));
  } else if (cmd.type === "renew_consent") {
    answer(cmd, await renewConsent(cmd));
  } else if (cmd.type === "renew_end") {
    await renewEnd(cmd);
  } else if (cmd.type === "login") {
    try {
      await keep();
      applying = true;
      await clearSession();
    } catch (e) {
      rpc("web.result", { ok: false, to: null, error: String(e) }).catch(() => {});
      return;
    } finally {
      applying = false;
    }
    await chrome.tabs.create({ url: "https://claude.ai/login", active: true });
  }
}

// ---- Claude Code's sign-ins (the service's renew.rs). claude.ai is put on the account to sign in, Claude
// Code's page is opened and approved for it, and once they are all done claude.ai goes back to what
// it was. By itself, the page opens behind the user's own and closes. In a sitting, it opens in a
// window of its own, where the user signs in to claude.ai when Anthropic asks for it, one account
// after the other. The user's own claude.ai tabs are never reloaded: they are on their account again
// a moment later.

// The answer to a command that has an id: how it went, never an address or a cookie.
function answer(cmd, r) {
  return rpc("web.result", { id: cmd.id, step: cmd.type, ...r }).catch(() => {});
}

async function setSession(cookies) {
  applying = true;
  try {
    await clearSession();
    await setCookies(cookies);
  } finally {
    applying = false;
  }
}

// The sitting's window: the one Claude Bascule opened the browser with, or one opened here. It shows
// renew.html between two of claude.ai's pages.
const WAIT_PAGE = chrome.runtime.getURL("renew.html");
let sittingOver = false;
let forgets = 0; // the copy of an unlisted account's session, soon removed (renewEnd)
let skipped = false; // the user goes on without the account whose turn it is
let following = null; // { over }: the sign-in page followed now (approve)

// The browser was opened on that page for a sitting that is over by now: it goes, and the browser with it.
async function closeWaiting() {
  if ((await chrome.storage.session.get("sitTab")).sitTab) return;
  for (const t of await chrome.tabs.query({ url: WAIT_PAGE })) chrome.tabs.remove(t.id).catch(() => {});
}

async function sittingTab(open) {
  const { sitTab } = await chrome.storage.session.get("sitTab");
  let tab = sitTab ? await chrome.tabs.get(sitTab).catch(() => null) : null;
  if (!tab && open) {
    tab = (await chrome.tabs.query({ url: WAIT_PAGE }))[0] || null;
    if (!tab) tab = (await chrome.windows.create({ url: WAIT_PAGE, type: "popup", width: 1000, height: 860, focused: true })).tabs[0];
    await chrome.storage.session.set({ sitTab: tab.id });
  }
  return tab;
}

async function showSitting() {
  const tab = await sittingTab(false);
  const w = tab && (await chrome.windows.get(tab.windowId).catch(() => null));
  if (w) await chrome.windows.update(w.id, w.state === "minimized" ? { focused: true, state: "normal" } : { focused: true }).catch(() => {});
}

async function renewPut(cmd) {
  skipped = false;
  if (cmd.show) {
    if (cmd.show.open) sittingOver = false;
    await chrome.storage.session.set({ sitting: cmd.show });
    const tab = await sittingTab(cmd.show.open);
    if (!tab) return { ok: false, closed: true };
    if (tab.url !== WAIT_PAGE && tab.pendingUrl !== WAIT_PAGE) await chrome.tabs.update(tab.id, { url: WAIT_PAGE });
    if (cmd.show.open) showSitting();
  }
  const now = await capture(); // the session in place is saved for its account
  // Or it could not be (a full disk, the service starting again): it stays where it is.
  if (!now && keyOf(await sessionCookies())) return { ok: false, error: "the session in place could not be saved" };
  if (now && now.session === "offline" && !cmd.show) return { ok: false, offline: true, error: "claude.ai did not answer" };
  // What claude.ai was on before the first of them, in the browser's memory. An account outside Claude
  // Bascule's list has no other copy: in this browser's own storage too, since it may close before it
  // goes back.
  const { renewBefore } = await chrome.storage.session.get("renewBefore");
  if (!renewBefore) {
    clearTimeout(forgets);
    const before = await sessionCookies();
    await chrome.storage.session.set({ renewBefore: before });
    if (before.length && !(now && now.account)) await chrome.storage.local.set({ unlistedBefore: before });
    else await chrome.storage.local.remove("unlistedBefore");
  }
  if (now && now.account === cmd.to && now.checked) return { ok: true };
  await setSession(cmd.cookies || []);
  const r = await capture();
  if (r && r.account === cmd.to) return { ok: true, checked: r.checked !== false };
  // claude.ai no longer accepts that session, or the browser refused its cookies (they ended).
  const refused = !!r && (r.session === "invalid" || r.session === "none");
  if (cmd.show) {
    // The user signs in: with the address filled in when the session still says who they are.
    if (refused) await setSession([]);
    return { ok: true };
  }
  if (refused) return { ok: false, refused: true, error: "claude.ai did not accept the saved session" };
  return { ok: false, offline: !!r && r.session === "offline", error: "claude.ai did not answer" };
}

// Claude Code's sign-in page: claude.com's address (it leads to claude.ai's), or claude.ai's.
function isCodeConsent(url, anyHost) {
  let u;
  try { u = new URL(url); } catch { return false; }
  if (u.searchParams.get("client_id") !== CC_CLIENT) return false;
  return (u.origin === "https://claude.ai" && u.pathname === "/oauth/authorize") || (!!anyHost && u.origin === "https://claude.com" && u.pathname === "/cai/oauth/authorize");
}

// Runs in claude.ai's page: whether it names `email` (a whole address), and its button among
// `labels`, which is pressed only when `press` and the page names the account at that moment.
function consentLook(email, labels, press) {
  // Our own bar names the account too: not in the page's text, and gone from here on.
  document.getElementById("claude-bascule-bar")?.remove();
  const text = document.body ? document.body.innerText : "";
  const named = (text.toLowerCase().match(/[a-z0-9._%+'-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+/g) || []).map((n) => n.replace(/^['.-]+|['.-]+$/g, ""));
  const word = (b) => (b.innerText || b.value || "").trim();
  const buttons = [...document.querySelectorAll("button, [role=button], input[type=submit]")].filter((b) => word(b));
  const button = buttons.find((b) => labels.includes(word(b)) && !b.disabled);
  const mine = named.includes(email.toLowerCase());
  const pressed = !!(press && button && mine);
  if (pressed) button.click();
  return { mine, others: named.some((n) => n !== email.toLowerCase()), button: !!button, pressed, buttons: buttons.map(word).slice(0, 8) };
}

// Runs in claude.ai's sign-in page, in the sitting's window only: a bar over it says which account is
// asked for, that the other claude.ai pages wait, and lets the user go on without this account. Beside the
// page's body, in a tree of its own: the page's text never has it.
function signInBar(t) {
  if (document.getElementById("claude-bascule-bar")) return;
  const make = (tag, css, text) => {
    const e = document.createElement(tag);
    e.style.cssText = css;
    if (text) e.textContent = text;
    return e;
  };
  const host = make("div", "all:initial;position:fixed;top:0;left:0;right:0;z-index:2147483647");
  host.id = "claude-bascule-bar";
  const row = make("div", "display:flex;align-items:center;gap:14px;padding:9px 16px;background:#262624;color:#faf9f5;font:500 13px/1.4 system-ui,sans-serif;box-shadow:0 1px 6px #0003");
  const says = make("div", "flex:1;min-width:0");
  says.append(make("div", "font-weight:600", t.who), make("div", "color:#c2c0b6;font-size:12px", t.wait));
  row.append(says);
  if (t.skip) {
    const skip = make("button", "flex:none;padding:6px 13px;border:1px solid #5e5d59;border-radius:999px;background:none;color:inherit;font:inherit;cursor:pointer", t.skip);
    skip.addEventListener("click", (e) => {
      if (!e.isTrusted) return;
      skip.disabled = true;
      chrome.runtime.sendMessage({ sitting: "skip" });
    });
    row.append(skip);
  }
  host.attachShadow({ mode: "closed" }).append(row);
  document.documentElement.append(host);
}

// Open Claude Code's sign-in page and press Authorize when it names the account: in the sitting's
// window, or in a tab behind the user's. Without `press` the page is only opened, in view, for the
// system's accessibility to press it.
async function renewConsent(cmd) {
  if (!isCodeConsent(cmd.url, true)) return { ok: false, error: "not Claude Code's sign-in page" };
  if (cmd.sitting) {
    const tab = await sittingTab(false);
    if (!tab || sittingOver) return { ok: false, closed: true };
    await chrome.tabs.update(tab.id, { url: cmd.url, active: true });
    return approve(tab.id, cmd);
  }
  let tab;
  try {
    tab = await chrome.tabs.create({ url: cmd.url, active: !cmd.press });
    if (!cmd.press) await chrome.windows.update(tab.windowId, { focused: true });
  } catch (e) {
    // No window with tabs is open.
    tab = (await chrome.windows.create({ url: cmd.url, type: "popup", focused: !cmd.press, width: 1000, height: 860 })).tabs[0];
  }
  const { renewTabs = [] } = await chrome.storage.session.get("renewTabs");
  await chrome.storage.session.set({ renewTabs: [...renewTabs, tab.id] });
  if (!cmd.press) return { ok: true };
  const r = await approve(tab.id, cmd);
  // Claude Code's own address gets its answer, then shows its success page.
  if (r.ok) await sleep(3000);
  chrome.tabs.remove(tab.id).catch(() => {});
  return r;
}

// Follow Claude Code's page in the tab `id` to its end. By itself a minute at most, and claude.ai's
// sign-in page ends it: `again` (the session works, Anthropic wants a more recent sign-in: its address
// has `reauth`). In a sitting the user signs in there; it ends when they close the window, or a quarter
// of an hour after their last step.
async function approve(id, cmd) {
  const start = Date.now();
  const me = (following = { over: false });
  const { sitting } = cmd.sitting ? await chrome.storage.session.get("sitting") : {};
  let seen = null, page = "", at = "", moved = start, sent = start, back = 0, pressed = 0, since = 0, wrong = 0, nobody = 0, barred = 0;
  const shown = () => (seen ? `${page} [${seen.buttons.join(", ")}]` : page || "nothing");
  while (cmd.sitting ? Date.now() - moved < 900000 : Date.now() - start < 60000) {
    await sleep(cmd.sitting ? 300 : 500);
    if (cmd.sitting && skipped) return { ok: false, skipped: true };
    if (cmd.sitting && sittingOver) return { ok: false, closed: true };
    if (me.over) return { ok: false, error: "another sign-in began" };
    const tab = await chrome.tabs.get(id).catch(() => null);
    if (!tab) return cmd.sitting ? { ok: false, closed: true } : { ok: pressed > 0, error: "the sign-in page was closed" };
    let u = null;
    try { u = new URL(tab.url || ""); } catch { /* not loaded yet */ }
    if (!u) continue;
    page = u.protocol === "https:" ? u.host + u.pathname : u.protocol + "//" + u.hostname;
    if (tab.url !== at) { at = tab.url; moved = Date.now(); wrong = nobody = 0; }
    // Past the consent: Claude Code's own address, or its success page.
    if ((u.protocol === "http:" && /^(localhost|127\.0\.0\.1)$/.test(u.hostname)) || (u.origin === "https://platform.claude.com" && u.pathname.startsWith("/oauth/code/"))) return { ok: true, page };
    if (!isCodeConsent(tab.url)) {
      const signIn = SIGN_IN_PAGE.test(tab.url), now = Date.now();
      if (cmd.sitting) {
        // The page may draw itself anew: looked at again every two seconds.
        if (signIn && sitting && sitting.bar && tab.status === "complete" && now - barred > 2000) {
          barred = now;
          chrome.scripting.executeScript({ target: { tabId: id }, func: signInBar, args: [sitting.bar] }).catch(() => {});
        }
        // Signed in, and it did not come back to Claude Code's page by itself (a link opened from the
        // mail, a page that stays): sent there again.
        const done = !signIn || (signedInAt > sent && now - signedInAt > 4000);
        if (u.origin === "https://claude.ai" && done && now - moved > 4000 && back < 3) {
          back++;
          sent = moved = now;
          await chrome.tabs.update(id, { url: cmd.url });
        }
      } else if (signIn && (u.searchParams.has("reauth") || u.search.includes("oauth") || now - start > 8000)) {
        return { ok: false, again: true, page, error: "claude.ai asks to sign in" };
      }
      continue;
    }
    const look = (press) => chrome.scripting.executeScript({ target: { tabId: id }, func: consentLook, args: [cmd.email, cmd.labels || [], press] }).then((x) => x[0].result);
    try {
      seen = await look(false);
      if (!seen || !seen.button) continue;
      if (!seen.mine) {
        // The page names the account a moment after its button shows.
        if (seen.others) {
          wrong = wrong || Date.now();
          if (Date.now() - wrong > (cmd.sitting ? 3000 : 10000)) return { ok: false, other: true, page: shown(), error: "claude.ai's page names another account" };
        } else if (!cmd.sitting) {
          nobody = nobody || Date.now();
          if (Date.now() - nobody > 20000) return { ok: false, page: shown(), error: "claude.ai's page did not name its account" };
        }
        continue;
      }
      // In a sitting the user may press it themselves.
      if (pressed >= 3 && Date.now() - since > 8000 && !cmd.sitting) return { ok: false, page: shown(), error: "claude.ai's consent was not accepted" };
      if (pressed < 3 && (!pressed || Date.now() - since > 6000)) {
        await sleep(700); // the page settles before it takes a press
        const p = await look(true);
        if (p && p.pressed) { pressed++; since = Date.now(); }
      }
    } catch (e) {
      // The page is on its way elsewhere.
    }
  }
  if (cmd.sitting) return { ok: false, late: true };
  return { ok: false, page: shown(), error: pressed ? "claude.ai's consent was not accepted" : "Claude Code's sign-in page did not open" };
}

// They are done: claude.ai goes back to `to` (its saved session, which is the latest), else to what it
// was before the first one; the pages opened for them close, the sitting's window after it said who
// is signed in (`show`). A browser that was opened for it ends with that window.
async function renewEnd(cmd) {
  const { renewBefore, renewTabs = [] } = await chrome.storage.session.get(["renewBefore", "renewTabs"]);
  for (const t of renewTabs) chrome.tabs.remove(t).catch(() => {});
  const tab = await sittingTab(false);
  const said = !!(tab && cmd.show && cmd.show.done.length);
  if (said) {
    await chrome.storage.session.set({ sitting: { ...cmd.show, over: true } });
    if (tab.url !== WAIT_PAGE) await chrome.tabs.update(tab.id, { url: WAIT_PAGE }).catch(() => {});
  }
  const now = await capture(); // the last account's session, as claude.ai left it
  const { unlistedBefore } = await chrome.storage.local.get("unlistedBefore");
  const back = cmd.cookies && cmd.cookies.length ? cmd.cookies : renewBefore || unlistedBefore;
  const moved = !!back && !(cmd.to && now && now.account === cmd.to) && keyOf(await sessionCookies()) !== keyOf(back);
  if (moved) await setSession(back);
  // The user's pages are on another account: claude.ai followed a switch (`reload`), or the browser was
  // closed in the middle and came back with them.
  if (back && (cmd.reload || (moved && !renewBefore))) await reloadClaudeTabs();
  // Not before the cookies are on the disk: a browser that closes meanwhile is asked again.
  forgets = setTimeout(() => chrome.storage.local.remove("unlistedBefore"), 35000);
  await chrome.storage.session.remove(["renewBefore", "renewTabs", "sitTab"]);
  await capture();
  await answer(cmd, { ok: true });
  if (updateWaits) selfUpdate(updateWaits);
  if (said) await sleep(2500);
  if (tab) await chrome.tabs.remove(tab.id).catch(() => {});
  await chrome.storage.session.remove("sitting");
  // The browser may have been opened twice on it.
  if (cmd.show) await closeWaiting();
}

// ---- Moving Claude in Chrome (another extension: it cannot be driven, only watched) ----
// claude.ai carries the target account while the user signs Claude in Chrome out and in again;
// its sign-in page (claude.ai/oauth/authorize for its client) closing or leaving means done.
const CIC_ID = "fcoeoabgfenejglbffodgkkbkcdhcgfn";
const CIC_CLIENT = "dae2cad8-15c5-43d2-9046-fcaecc135fa4";
const CC_CLIENT = "9d1c250a-e61b-44d9-88ed-5944d1962f5e"; // Claude Code's (claude auth login)
let cic = null; // { id, authTab }
let cicTab = null; // the consent page Claude in Chrome opened during the last move
let cicPage = null; // a small page of claude.ai's, where none was open

const isOptions = (url) => (url || "").startsWith(`chrome-extension://${CIC_ID}/options.html`);

async function cicBegin(cmd) {
  // Sign-in pages left over from an earlier attempt would hide the options page.
  for (const t of await chrome.tabs.query({ url: "https://claude.ai/oauth/authorize*" })) chrome.tabs.remove(t.id).catch(() => {});
  try {
    await keep();
    applying = true;
    await clearSession();
    await setCookies(cmd.cookies || []);
  } finally {
    applying = false;
  }
  await reloadClaudeTabs();
  // Its script on claude.ai's pages is what tells Claude in Chrome of the change: one of them has to be open.
  if (!(await chrome.tabs.query({ url: "https://claude.ai/*" })).some((t) => !t.discarded)) {
    const page = await chrome.tabs.create({ url: "https://claude.ai/robots.txt", active: false }).catch(() => null);
    cicPage = page && page.id;
  }
  cic = { id: cmd.id, authTab: null };
  setTimeout(capture, 1500);
  // Claude Bascule itself opens Claude in Chrome's options (an extension may not).
}

function cicFinish(ok, error) {
  if (!cic) return;
  const id = cic.id;
  cic = null;
  rpc("web.cic_done", { id, ok, error: error || null }).catch(() => {});
}

chrome.tabs.onUpdated.addListener((tabId, info, tab) => {
  const url = info.url || tab.url || "";
  // claude.ai leaves it on a page that says « installed », which nobody asked for.
  if (tabId === cicTab && url.startsWith("https://claude.ai/chrome/")) {
    cicTab = null;
    setTimeout(() => chrome.tabs.remove(tabId).catch(() => {}), 1000);
  }
  if (!cic) return;
  if (url.startsWith("https://claude.ai/oauth/authorize") && url.includes(CIC_CLIENT)) {
    cic.authTab = cicTab = tabId;
  } else if (cic.authTab === tabId && info.url) {
    setTimeout(() => cicFinish(true), 1500);
  }
});
chrome.tabs.onRemoved.addListener((tabId) => {
  if (cic && cic.authTab === tabId) setTimeout(() => cicFinish(true), 1500);
});

// A sign-in, sign-out or account change on claude.ai is reported (once things settle).
chrome.cookies.onChanged.addListener((info) => {
  const c = info.cookie;
  if (applying || c.domain.replace(/^\./, "") !== "claude.ai" || !SESSION.includes(c.name)) return;
  clearTimeout(captureTimer);
  captureTimer = setTimeout(capture, 2000);
});

// ---- The popup (popup.html): its requests go to the service through the native host. Only the
// methods the service allows a browser (control::POPUP_METHODS) get through there.
chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  if (sender.id !== chrome.runtime.id || !msg) return false;
  // The bar over claude.ai's sign-in page (signInBar).
  if (msg.sitting === "skip" && sender.tab) { skipped = true; return false; }
  if (typeof msg.popup !== "string") return false;
  connect();
  if (!port) {
    reply({ error: "host", detail: hostError });
    return false;
  }
  rpc("popup." + msg.popup, msg.params || {})
    .then((result) => reply({ result }))
    .catch((e) => reply({ error: port ? "service" : "host", detail: String(e && e.message ? e.message : e) }));
  return true;
});

chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
chrome.alarms.create("reconnect", { periodInMinutes: 1 });
chrome.alarms.onAlarm.addListener((a) => { if (a.name === "reconnect") connect(); });
connect();
