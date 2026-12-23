// Claude Bascule Connector: tells Claude Bascule which account claude.ai is signed in with in this
// browser (and its session, kept by Claude Bascule in its private vault), and applies the session
// Claude Bascule asks for. It talks only to the Claude Bascule program on this computer, through
// the browser's native messaging. Cookies are never logged. It also relays its popup's requests
// (popup.html), and reloads itself when Claude Bascule's update rewrote its folder.
"use strict";

const HOST = "io.github.moukrea.claudebascule";
const SESSION = ["sessionKey", "sessionKeyV3", "sessionKeyLC", "sessionKeyV3LC", "routingHint", "lastActiveOrg"];

let port = null;
let hostError = null; // why the browser could not start Claude Bascule (not installed here...)
let nextId = 1;
const pending = new Map();
let applying = false; // our own cookie changes are not captures
let captureTimer = null;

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

function hello() {
  rpc("web.hello", { version: MANIFEST.version, browser: navigator.userAgent, self_update: true })
    .then((r) => selfUpdate(r && r.folder_version))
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
  await chrome.storage.local.set({ reloads: [...reloads.slice(-9), { from: MANIFEST.version, to: folder, at: now }] });
  chrome.runtime.reload();
}

function rpc(method, params) {
  return new Promise((resolve, reject) => {
    if (!port) return reject(new Error("not connected"));
    const id = nextId++;
    pending.set(id, { resolve, reject });
    port.postMessage({ id, method, params });
  });
}

function onMessage(m) {
  if (m && m.push && m.push.type === "service") { serviceIs(m.push.up); return; }
  if (m && m.push) { handle(m.push); return; }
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

async function sessionCookies() {
  const all = await chrome.cookies.getAll({ domain: "claude.ai" });
  return all.filter((c) => SESSION.includes(c.name) && c.domain.replace(/^\./, "") === "claude.ai");
}

// Who claude.ai says is signed in with the browser's own session: { email, session } where session
// is "valid", "invalid" (claude.ai no longer accepts it: the browser is in fact signed out) or
// "unknown" (no clear answer, such as a challenge page).
async function claudeAccount() {
  for (const path of ["/api/account", "/api/bootstrap"]) {
    try {
      const r = await fetch("https://claude.ai" + path, { credentials: "include", headers: { accept: "application/json" } });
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
      // network trouble: the other address, then "unknown"
    }
  }
  return { email: null, session: "unknown" };
}

async function capture() {
  if (!port || applying) return null;
  const cookies = await sessionCookies();
  const signedIn = cookies.some((c) => c.name === "sessionKey" || c.name === "sessionKeyV3");
  const { email, session } = signedIn ? await claudeAccount() : { email: null, session: "none" };
  try {
    return await rpc("web.capture", { email, cookies, session });
  } catch (e) {
    return null;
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
      await capture(); // the outgoing account's latest session is kept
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
  } else if (cmd.type === "reload") {
    // The service restarted (an update, often) while the browser kept its link: say hello again,
    // whose answer tells whether this code is still the folder's (older Connectors reloaded at
    // once).
    hello();
    capture();
  } else if (cmd.type === "cic_begin") {
    try {
      await cicBegin(cmd);
    } catch (e) {
      rpc("web.result", { ok: false, to: cmd.to, error: "Claude in Chrome move: " + e }).catch(() => {});
    }
  } else if (cmd.type === "cic_stop") {
    cic = null;
  } else if (cmd.type === "cic_cleanup") {
    // Claude in Chrome's options and leftover sign-in pages opened for the move.
    for (const t of await chrome.tabs.query({})) {
      const u = t.url || "";
      if (u.startsWith(`chrome-extension://${CIC_ID}/options.html`) || u.startsWith("https://claude.ai/oauth/authorize")) chrome.tabs.remove(t.id).catch(() => {});
    }
  } else if (cmd.type === "renew_cleanup") {
    // What a Claude Code sign-in renewal left: its consent page and Claude Code's success page.
    for (const t of await chrome.tabs.query({})) {
      const u = t.url || "";
      if ((u.startsWith("https://claude.ai/oauth/authorize") && u.includes(CC_CLIENT)) || u.startsWith("https://claude.com/cai/oauth/authorize")
        || u.startsWith("https://platform.claude.com/oauth/code/")) chrome.tabs.remove(t.id).catch(() => {});
    }
  } else if (cmd.type === "login") {
    try {
      await capture();
      applying = true;
      await clearSession();
    } finally {
      applying = false;
    }
    await chrome.tabs.create({ url: "https://claude.ai/login", active: true });
  }
}

// ---- Moving Claude in Chrome (another extension: it cannot be driven, only watched) ----
// claude.ai carries the target account while the user signs Claude in Chrome out and in again;
// its sign-in page (claude.ai/oauth/authorize for its client) closing or leaving means done.
const CIC_ID = "fcoeoabgfenejglbffodgkkbkcdhcgfn";
const CIC_CLIENT = "dae2cad8-15c5-43d2-9046-fcaecc135fa4";
const CC_CLIENT = "9d1c250a-e61b-44d9-88ed-5944d1962f5e"; // Claude Code's (claude auth login)
let cic = null; // { id, authTab }

async function cicBegin(cmd) {
  // Sign-in pages left over from an earlier attempt would hide the options page.
  for (const t of await chrome.tabs.query({ url: "https://claude.ai/oauth/authorize*" })) chrome.tabs.remove(t.id).catch(() => {});
  try {
    await capture();
    applying = true;
    await clearSession();
    await setCookies(cmd.cookies || []);
  } finally {
    applying = false;
  }
  await reloadClaudeTabs();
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
  if (!cic) return;
  const url = info.url || tab.url || "";
  if (url.startsWith("https://claude.ai/oauth/authorize") && url.includes(CIC_CLIENT)) {
    cic.authTab = tabId;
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
  if (sender.id !== chrome.runtime.id || !msg || typeof msg.popup !== "string") return false;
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
