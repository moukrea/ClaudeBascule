// Claude Bascule Connector: tells Claude Bascule which account claude.ai is signed in with in this
// browser (and its session, kept by Claude Bascule in its private vault), and applies the session
// Claude Bascule asks for. It talks only to the Claude Bascule program on this computer, through
// the browser's native messaging. Cookies are never logged. It also relays its popup's requests
// (popup.html), and reloads itself when Claude Bascule's update rewrote its folder. For a Claude Code
// sign-in it also opens Claude Code's sign-in page, where the user signs in to claude.ai when Anthropic
// asks for it, and approves it, only when the page names the account (renewConsent); the same for the
// consent page Claude in Chrome opens when Claude Bascule moves it to another account (moveConsent).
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
  // claude.ai is asked who is signed in once the service has answered: without it there is nobody to tell.
  hello().then((there) => { if (there) capture(true); });
}

// ---- Updates: the folder this extension is loaded from is rewritten by each Claude Bascule
// update, but the browser keeps running the code it loaded. The service tells the folder's version
// in its answer to the hello; when it differs from ours, the extension reloads, once per version.
const MANIFEST = chrome.runtime.getManifest();
let updateWaits = null; // the folder's version, when renewals hold the reload

async function hello() {
  // `can`: what this Connector knows beyond the first ones' commands.
  return rpc("web.hello", { client: await CLIENT, version: MANIFEST.version, browser: navigator.userAgent, self_update: true, can: ["sign_in", "move"] })
    .then((r) => {
      selfUpdate(r && r.folder_version);
      if (r && r.sitting === false) closeWaiting();
      return true;
    })
    .catch(() => false);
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
// How long the person is given to answer claude.ai's check that somebody is there: from when it shows, then from each
// sign of them; and at most.
const CHECK_MS = 300000, CHECK_MOST_MS = 1800000;
function run(cmd) {
  const most = cmd.type === "move_consent" ? cmd.within + 5000 : cmd.type !== "renew_consent" ? 60000 : cmd.sitting ? 2100000 : 120000;
  // A consent that waits for the person has more, while it is followed.
  const late = async () => {
    const start = Date.now();
    await sleep(most);
    while (cmd.type === "move_consent" && following && following.checked && Date.now() - start < CHECK_MOST_MS + most) await sleep(1000);
  };
  chain = chain.then(() => Promise.race([handle(cmd), late()])).catch(() => {});
}

function onMessage(m) {
  if (m && m.push && m.push.type === "service") { serviceIs(m.push.up); return; }
  if (m && m.push) {
    // Not behind the page the user is signing in on: its window comes to the front, it is over, or the
    // service restarted meanwhile and asks who is there.
    if (m.push.type === "renew_show") { showSitting(); return; }
    if (m.push.type === "move_show") { showMove(); return; }
    if (m.push.type === "renew_skip") { skipped = true; return; }
    if (m.push.type === "reload") { hello(); capture(true); return; }
    // Its account's menu closes with it. At once: a consent may be waited for meanwhile.
    if (m.push.type === "move_reload") { moveReload(m.push); return; }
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

let known = null; // { all, at, answer }: the last session claude.ai named, and what the service said of it
let askAgain = 0; // when it did not say (no network, a challenge page): asked again after this long, and longer
const cookieText = (list) => JSON.stringify(list.map((c) => [c.name, c.domain, c.value]).sort());

// Tell the service which session claude.ai has here, and whose claude.ai says it is. Within ten minutes claude.ai
// is not asked again about the very same cookies, unless `anew`: some of its answers set them again.
async function capture(anew = false) {
  if (!port || applying) return null;
  let cookies, email, session;
  for (let i = 0; i < 3; i++) {
    cookies = await sessionCookies();
    if (!anew && known && known.all === cookieText(cookies) && Date.now() - known.at < 600000) return known.answer;
    ({ email, session } = keyOf(cookies) ? await claudeAccount() : { email: null, session: "none" });
    // Its answer is about the session there is now: one that changed meanwhile is asked about again.
    if (keyOf(await sessionCookies()) === keyOf(cookies)) break;
  }
  if (applying) return null;
  known = null;
  const { loginAt = 0, loginOurs = false } = await chrome.storage.session.get(["loginAt", "loginOurs"]);
  const signed_in = Date.now() - loginAt < 3600000;
  const key = keyOf(cookies);
  if (session === "valid" && signed_in && lastKey !== key) signedInAt = Date.now();
  lastKey = key;
  try {
    const answer = { ...(await rpc("web.capture", { client: await CLIENT, email, cookies, session, signed_in, ours: loginOurs })), session };
    if (session === "valid") known = { all: cookieText(cookies), at: Date.now(), answer };
    askAgain = session === "unknown" || session === "offline" ? Math.min(askAgain * 2 || 30000, 900000) : 0;
    if (askAgain) {
      clearTimeout(captureTimer);
      captureTimer = setTimeout(capture, askAgain);
    }
    return answer;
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
    // One Chrome refuses (it ended) does not stop the others: claude.ai is asked who is signed in afterwards.
    const d = { url: urlOf(c), name: c.name, value: c.value, path: c.path || "/", secure: !!c.secure, httpOnly: !!c.httpOnly };
    if (!c.hostOnly) d.domain = c.domain;
    if (c.sameSite && c.sameSite !== "unspecified") d.sameSite = c.sameSite;
    if (!c.session && c.expirationDate) d.expirationDate = c.expirationDate;
    if (d.sameSite === "no_restriction") d.secure = true;
    await chrome.cookies.set(d).catch(() => null);
  }
}

// The person's own pages of claude.ai: not its sign-in and consent pages, nor those opened for a move or a
// sign-in, which are not theirs to lose.
const OWN_PAGE = /^https:\/\/claude\.ai\/(?!(login|magic-link|signup|sso|auth|oauth)\b)/;
async function claudeTabs() {
  const { renewTabs = [], sitTab } = await chrome.storage.session.get(["renewTabs", "sitTab"]);
  return (await chrome.tabs.query({ url: "https://claude.ai/*" })).filter((t) => t.id !== sitTab && !renewTabs.includes(t.id));
}

// Runs in one of claude.ai's pages: whether something is typed there.
function hasDraft() {
  return [...document.querySelectorAll("textarea, input[type=text], [contenteditable=true]")].some((e) => (e.value ?? e.innerText ?? "").trim());
}

// claude.ai is on another account for good: its pages are loaded with it. One where something is typed stays
// as it is, one that does not say too, and one the browser put to sleep loads when it is shown.
async function reloadClaudeTabs() {
  for (const t of await claudeTabs()) {
    if (t.discarded || !OWN_PAGE.test(t.url || "")) continue;
    // One the browser froze, or that shows a dialog, does not say: the others are not to wait for it.
    const look = chrome.scripting.executeScript({ target: { tabId: t.id }, func: hasDraft }).then((x) => x[0].result, () => false);
    const typed = await Promise.race([look, sleep(1500).then(() => true)]);
    if (!typed) chrome.tabs.reload(t.id).catch(() => {});
  }
}

// ---- Whether the person is on claude.ai now: one of its pages is in front of the window they use, or was a
// moment ago. Nothing changes under their hands then, but what they ask for.
let inFront = false;
async function watchFront() {
  const w = await chrome.windows.getLastFocused().catch(() => null);
  const [tab] = w && w.focused ? await chrome.tabs.query({ active: true, windowId: w.id }) : [];
  const now = !!tab && (await claudeTabs()).some((t) => t.id === tab.id);
  if (now || inFront) await chrome.storage.session.set({ claudeAt: Date.now() });
  inFront = now;
}
chrome.tabs.onActivated.addListener(watchFront);
chrome.windows.onFocusChanged.addListener(watchFront);
async function inUse() {
  await watchFront();
  const { claudeAt = 0 } = await chrome.storage.session.get("claudeAt");
  return inFront || Date.now() - claudeAt < 120000;
}

// Before anything opens for a move: whether they are on claude.ai, and whether it answers.
async function moveLook(cmd) {
  const in_use = await inUse();
  const asks = !(cmd.calm && in_use) && !!keyOf(await sessionCookies());
  return { ok: true, in_use, offline: asks && (await claudeAccount()).session === "offline" };
}

async function handle(cmd) {
  if (cmd.type === "switch") answer(cmd, await switchTo(cmd));
  else if (cmd.type === "move_look") answer(cmd, await moveLook(cmd));
  else if (cmd.type === "move_page") answer(cmd, await movePage(cmd));
  else if (cmd.type === "move_consent") answer(cmd, await moveConsent(cmd));
  else if (cmd.type === "renew_put") answer(cmd, await renewPut(cmd));
  else if (cmd.type === "renew_consent") answer(cmd, await renewConsent(cmd));
  else if (cmd.type === "renew_end") await renewEnd(cmd);
}

// claude.ai goes to an account for good, once claude.ai itself says that it takes its session; else it stays
// where it is.
async function switchTo(cmd) {
  if (cmd.calm && (await inUse())) return { ok: false, in_use: true };
  const kept = await keepSession();
  if (kept.stop) return kept.stop;
  if (kept.now && kept.now.account === cmd.to && kept.now.checked) return { ok: true };
  const before = await sessionCookies();
  await setSession(cmd.cookies || []);
  const r = await capture(true);
  if (r && r.account === cmd.to && r.checked) {
    await reloadClaudeTabs();
    return { ok: true };
  }
  await setSession(before);
  await capture(true);
  if (r && (r.session === "invalid" || r.session === "none")) return { ok: false, refused: true };
  if (r && r.session === "offline") return { ok: false, offline: true };
  return { ok: false, error: r && r.account ? "claude.ai names another account" : "claude.ai did not answer" };
}

// Whether the session in place, which `capture` has just told the service, has no copy anywhere: it could not be
// saved, or claude.ai did not say whose it is, and the service saves no guess over another session.
const UNSAVED = { ok: false, error: "claude.ai's session could not be saved: nothing was changed" };
const unsaved = async (now) => (!now || (now.account === null && now.checked === false)) && !!keyOf(await sessionCookies());

// The session in place is saved for its account before claude.ai leaves it: `now`, what is known of it, or
// `stop`, why nothing may change (no network, or it could not be saved). An account outside the list is saved
// nowhere: it is kept here until it is back (renewPut).
async function keepSession() {
  const now = await capture(true);
  if (now && now.session === "offline") return { stop: { ok: false, offline: true, error: "claude.ai did not answer" } };
  return (await unsaved(now)) ? { stop: UNSAVED } : { now };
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
const CIC_ID = "fcoeoabgfenejglbffodgkkbkcdhcgfn"; // Claude in Chrome
const CIC_CLIENT = "dae2cad8-15c5-43d2-9046-fcaecc135fa4";
const CC_CLIENT = "9d1c250a-e61b-44d9-88ed-5944d1962f5e"; // Claude Code's (claude auth login)
let sittingOver = false;
let forgets = 0; // the copy of an unlisted account's session, soon removed (renewEnd)
let skipped = false; // the user goes on without the account whose turn it is
// The sign-in page followed now (approve): { over, tab, checked (it waits for them), shown (when they last asked to see it) }.
let following = null;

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
  if (tab) await toFront(tab);
}

async function toFront(tab) {
  const w = await chrome.windows.get(tab.windowId).catch(() => null);
  if (w) await chrome.windows.update(w.id, w.state === "minimized" ? { focused: true, state: "normal" } : { focused: true }).catch(() => {});
}

// The consent page that waits for them (`approve`).
async function showMove() {
  if (following) following.shown = Date.now();
  const tab = following && following.tab && (await chrome.tabs.update(following.tab, { active: true }).catch(() => null));
  if (tab) await toFront(tab);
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
  if (cmd.calm && (await inUse())) return { ok: false, in_use: true };
  const { now, stop } = await keepSession();
  if (stop && !(cmd.show && stop.offline)) return stop;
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
  if (cmd.page) {
    // What a sign-in that did not go through left is in front of Claude in Chrome's own page: that one shows again.
    const { renewTabs = [] } = await chrome.storage.session.get("renewTabs");
    const left = (t) => renewTabs.includes(t.id) && [t.url, t.pendingUrl].some((u) => u && cicSignIn(u));
    for (const t of (await chrome.tabs.query({})).filter(left)) await chrome.tabs.remove(t.id).catch(() => {});
    for (const t of await optionsPages()) await chrome.tabs.update(t.id, { active: true }).catch(() => {});
    tabsBefore = await claudeNow();
    // Claude in Chrome's script on claude.ai's pages tells it of the change: one of them has to be there.
    await claudePage();
  }
  if (now && now.account === cmd.to && now.checked) return { ok: true };
  await setSession(cmd.cookies || []);
  const r = await capture(true);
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

// A page of claude.ai's, awake: the person's, or a small one of ours (nothing runs in robots.txt) beside
// Claude in Chrome's options.
async function claudePage() {
  if ((await claudeTabs()).some((t) => !t.discarded && t.status === "complete")) return;
  const { renewTabs = [] } = await chrome.storage.session.get("renewTabs");
  const beside = await chrome.tabs.get(renewTabs[renewTabs.length - 1] || -1).catch(() => null);
  const tab = await chrome.tabs.create({ url: "https://claude.ai/robots.txt", active: false, ...(beside && { windowId: beside.windowId }) }).catch(() => null);
  if (!tab) return;
  await ours(tab.id);
  for (let i = 0; i < 20 && (await chrome.tabs.get(tab.id).catch(() => ({ status: "complete" }))).status !== "complete"; i++) await sleep(250);
}

// A page opened for a renewal or a move: it closes with it (renewEnd), after a restart of the service too.
async function ours(id) {
  const { renewTabs = [] } = await chrome.storage.session.get("renewTabs");
  if (!renewTabs.includes(id)) await chrome.storage.session.set({ renewTabs: [...renewTabs, id] });
}

// claude.ai's consent page for the client `client`.
function isConsent(url, client) {
  let u;
  try { u = new URL(url); } catch { return false; }
  return u.origin === "https://claude.ai" && u.pathname === "/oauth/authorize" && u.searchParams.get("client_id") === client;
}

// Claude in Chrome's consent page, or claude.ai's sign-in page in its place.
const cicSignIn = (url) => isConsent(url, CIC_CLIENT) || (SIGN_IN_PAGE.test(url) && url.includes(CIC_CLIENT));

// Claude Code's sign-in page: claude.com's address (it leads to claude.ai's), or claude.ai's.
function isCodePage(url) {
  let u;
  try { u = new URL(url); } catch { return false; }
  return isConsent(url, CC_CLIENT) || (u.origin === "https://claude.com" && u.pathname === "/cai/oauth/authorize" && u.searchParams.get("client_id") === CC_CLIENT);
}

// Past the consent: where claude.ai sends the page then. Claude Code's own address, or its success page;
// claude.ai's page « installed » for Claude in Chrome (an address of its own up to its version 1.0.110).
const PAST = {
  [CC_CLIENT]: (u) => (u.protocol === "http:" && /^(localhost|127\.0\.0\.1)$/.test(u.hostname)) || (u.origin === "https://platform.claude.com" && u.pathname.startsWith("/oauth/code/")),
  [CIC_CLIENT]: (u) => (u.origin === "https://claude.ai" && u.pathname.startsWith("/chrome/")) || (u.protocol === "chrome-extension:" && u.hostname === CIC_ID),
};

// Runs in claude.ai's page: whether it names `email` (a whole address), its button among
// `labels`, which is pressed only when `press` and the page names the account at that moment, and whether
// it asks for a check that a person is there (hCaptcha's challenge, in a frame of its own, there from the start and out
// of view until then): nothing is pressed then. `text` is what it said before the press.
function consentLook(email, labels, press) {
  // Our own bar names the account too: not in the page's text, and gone from here on.
  document.getElementById("claude-bascule-bar")?.remove();
  const text = document.body ? document.body.innerText : "";
  const named = (text.toLowerCase().match(/[a-z0-9._%+'-]+@[a-z0-9-]+(?:\.[a-z0-9-]+)+/g) || []).map((n) => n.replace(/^['.-]+|['.-]+$/g, ""));
  const word = (b) => (b.innerText || b.value || "").trim();
  const buttons = [...document.querySelectorAll("button, [role=button], input[type=submit]")].filter((b) => word(b));
  const button = buttons.find((b) => labels.includes(word(b)) && !b.disabled);
  const mine = named.includes(email.toLowerCase());
  const challenge = /^https:\/\/([a-z0-9-]+\.)*hcaptcha\.com\/.*[#&?]frame=challenge/;
  const inView = (f) => {
    const r = f.getBoundingClientRect();
    return r.width > 20 && r.height > 20 && r.bottom > 0 && r.right > 0 && f.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  };
  const check = [...document.querySelectorAll("iframe")].some((f) => challenge.test(f.src) && inView(f));
  const pressed = !!(press && button && mine && !check);
  // They have just clicked or typed here, that frame included.
  const active = !!(navigator.userActivation && navigator.userActivation.isActive);
  if (pressed) button.click();
  return { mine, others: named.some((n) => n !== email.toLowerCase()), button: !!button, pressed, check, active, text, buttons: buttons.map(word).slice(0, 8) };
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
  if (!isCodePage(cmd.url)) return { ok: false, error: "not Claude Code's sign-in page" };
  if (cmd.sitting) {
    const tab = await sittingTab(false);
    if (!tab || sittingOver) return { ok: false, closed: true };
    await chrome.tabs.update(tab.id, { url: cmd.url, active: true });
    return approve(tab.id, cmd, CC_CLIENT);
  }
  let tab;
  try {
    tab = await chrome.tabs.create({ url: cmd.url, active: !cmd.press });
    if (!cmd.press) await chrome.windows.update(tab.windowId, { focused: true });
  } catch (e) {
    // No window with tabs is open.
    tab = (await chrome.windows.create({ url: cmd.url, type: "popup", focused: !cmd.press, width: 1000, height: 860 })).tabs[0];
  }
  await ours(tab.id);
  if (!cmd.press) return { ok: true };
  const r = await approve(tab.id, cmd, CC_CLIENT);
  // Claude Code's own address gets its answer, then shows its success page.
  if (r.ok) await sleep(3000);
  chrome.tabs.remove(tab.id).catch(() => {});
  return r;
}

// How long a press of the consent is given before another. claude.ai first looks whether a person is there, most times by
// itself: that takes seconds, or tens of them on a busy computer, and each press starts it over. Less when the page shows
// nothing new since: that press may be lost. By itself, a page is left `MOST_MS` at most.
const TAKEN_MS = 40000, LOST_MS = 12000, MOST_MS = 100000;
// The page then comes in front, for that long: one that is behind is given less of the computer.
const FRONT_MS = 15000;

// What a page says that it did not say before.
function news(before, after) {
  const lines = (s) => s.split("\n").map((l) => l.trim()).filter(Boolean);
  const had = new Set(lines(before));
  return lines(after).filter((l) => !had.has(l)).join(" / ");
}

// Follow the consent page of `client` in the tab `id` to its end. By itself a minute at most, longer while claude.ai
// answers a press, and claude.ai's sign-in page ends it: `again` (with `reauth` in its address: the session works,
// Anthropic wants a more recent sign-in). In a sitting the user signs in there; it ends when they close the window, or a
// quarter of an hour after their last step. A check that a person is there (a captcha) is theirs: nothing is pressed any
// more, which would start it over, and the page is left to them, in view, until they are done with it, close it, or
// show no sign for `CHECK_MS`. With nobody asked to be there (a renewal by itself), it ends the page: `check`.
async function approve(id, cmd, client) {
  const start = Date.now();
  const me = (following = { over: false, tab: id });
  const { sitting } = cmd.sitting ? await chrome.storage.session.get("sitting") : {};
  let seen = null, page = "", at = "", moved = start, sent = start, back = 0, pressed = 0, first = 0, since = 0, before = "", front = false, wrong = 0, nobody = 0, barred = 0, checked = cmd.person ? start : 0, told = false;
  const shown = () => (seen ? `${page} [${seen.buttons.join(", ")}]` : page || "nothing");
  const refused = () => ({ ok: false, page: shown(), said: seen ? news(before, seen.text) : "", error: "claude.ai's consent was not accepted" });
  const answering = (now) => pressed > 0 && now - since < TAKEN_MS;
  const goes = (now) => (cmd.sitting ? now - moved < 900000 : checked ? now - checked < CHECK_MS && now - start < CHECK_MOST_MS : now - start < 60000 || (answering(now - 2000) && now - start < MOST_MS));
  while (goes(Date.now())) {
    await sleep(cmd.sitting ? 300 : 500);
    if (cmd.sitting && skipped) return { ok: false, skipped: true };
    if (cmd.sitting && sittingOver) return { ok: false, closed: true };
    if (me.over) return { ok: false, error: "another sign-in began" };
    const tab = await chrome.tabs.get(id).catch(() => null);
    if (!tab) return cmd.sitting ? { ok: false, closed: true } : { ok: pressed > 0 && !checked, check: !!checked, error: "the sign-in page was closed" };
    let u = null;
    try { u = new URL(tab.url || ""); } catch { /* not loaded yet */ }
    if (!u) continue;
    page = u.protocol === "https:" ? u.host + u.pathname : u.protocol + "//" + u.hostname;
    if (tab.url !== at) { at = tab.url; moved = Date.now(); wrong = nobody = 0; }
    if (PAST[client](u)) return { ok: true, page };
    if (!isConsent(tab.url, client)) {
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
        return { ok: false, again: true, reauth: u.searchParams.has("reauth"), page, error: "claude.ai asks to sign in" };
      }
      continue;
    }
    const look = (press) => chrome.scripting.executeScript({ target: { tabId: id }, func: consentLook, args: [cmd.email, cmd.labels || [], press] }).then((x) => x[0].result);
    try {
      seen = await look(false);
      if (seen && seen.check && !checked) {
        if (!cmd.sitting && client === CC_CLIENT) return { ok: false, check: true, page: shown(), error: "claude.ai asks for a check that a person is there" };
        checked = Date.now();
        if (!cmd.sitting) await chrome.tabs.update(id, { active: true });
        // They asked for the move: its window comes to the front too.
        if (cmd.front) await toFront(tab);
      }
      if (checked && seen && !told && client === CIC_CLIENT) {
        told = true;
        rpc("web.cic_check", { client: await CLIENT }).catch(() => {});
      }
      if (checked) {
        me.checked = true;
        checked = Math.max(checked, me.shown || 0, seen && seen.active ? Date.now() : 0);
      } else if (first && !front && client === CIC_CLIENT && Date.now() - first > FRONT_MS) {
        front = true;
        await chrome.tabs.update(id, { active: true });
      }
      if (!seen || !seen.button) continue;
      if (!seen.mine) {
        // The page names the account a moment after its button shows.
        if (seen.others) {
          wrong = wrong || Date.now();
          if (Date.now() - wrong > (cmd.sitting ? 3000 : 10000)) return { ok: false, other: true, page: shown(), error: "claude.ai's page names another account" };
        } else if (!cmd.sitting && !checked && !answering(Date.now())) { // theirs, it may be loaded again
          nobody = nobody || Date.now();
          if (Date.now() - nobody > 20000) return { ok: false, page: shown(), error: "claude.ai's page did not name its account" };
        }
        continue;
      }
      wrong = nobody = 0;
      if (checked) continue;
      if (pressed) {
        const taken = seen.text !== before;
        // Nor is it pressed again when that press would not have its time.
        const over = pressed >= (taken ? 2 : 3) || (!cmd.sitting && Date.now() - start > MOST_MS - TAKEN_MS);
        if (Date.now() - since < (taken || over ? TAKEN_MS : LOST_MS)) continue;
        // In a sitting the user may press it themselves.
        if (over && cmd.sitting) continue;
        if (over) return refused();
      }
      await sleep(700); // the page settles before it takes a press
      const p = await look(true);
      if (p && p.pressed) {
        pressed++;
        since = Date.now();
        if (!first) [first, before] = [since, p.text];
        if (client === CIC_CLIENT) rpc("web.cic_pressed", { client: await CLIENT }).catch(() => {});
      }
    } catch (e) {
      // The page is on its way elsewhere.
    }
  }
  if (cmd.sitting) return { ok: false, late: true };
  if (checked) return { ok: false, check: true, page: shown(), error: "claude.ai asks for a check that a person is there" };
  return pressed ? refused() : { ok: false, page: shown(), error: "the sign-in page did not open" };
}

// They are done: claude.ai goes back to `to` (its saved session, which is the latest), else to what it
// was before the first one; the pages opened for them close, the sitting's window after it said who
// is signed in (`show`). A browser that was opened for it ends with that window. On a session that has no copy
// anywhere, which they may have just signed in to, claude.ai stays, and the service asks again.
async function renewEnd(cmd) {
  const { renewBefore, renewTabs = [] } = await chrome.storage.session.get(["renewBefore", "renewTabs"]);
  for (const t of new Set([...renewTabs, ...(await optionsPages()).map((t) => t.id)])) chrome.tabs.remove(t).catch(() => {});
  const tab = await sittingTab(false);
  const said = !!(tab && cmd.show && cmd.show.done.length);
  if (said) {
    await chrome.storage.session.set({ sitting: { ...cmd.show, over: true } });
    if (tab.url !== WAIT_PAGE) await chrome.tabs.update(tab.id, { url: WAIT_PAGE }).catch(() => {});
  }
  const now = await capture(true); // the last account's session, as claude.ai left it
  const stays = await unsaved(now);
  const { unlistedBefore } = await chrome.storage.local.get("unlistedBefore");
  const back = cmd.cookies && cmd.cookies.length ? cmd.cookies : renewBefore || unlistedBefore;
  const moved = !stays && !!back && !(cmd.to && now && now.account === cmd.to) && keyOf(await sessionCookies()) !== keyOf(back);
  if (moved) await setSession(back);
  // The user's pages are on another account: claude.ai followed a switch (`reload`), or the browser was
  // closed in the middle and came back with them.
  if (!stays && back && (cmd.reload || (moved && !renewBefore))) await reloadClaudeTabs();
  // Not before the cookies are on the disk: a browser that closes meanwhile is asked again.
  if (!stays) forgets = setTimeout(() => chrome.storage.local.remove("unlistedBefore"), 35000);
  await chrome.storage.session.remove(["renewTabs", "sitTab", ...(stays ? [] : ["renewBefore"])]);
  if (!stays) await capture(true);
  if (said) await sleep(2500);
  if (tab) await chrome.tabs.remove(tab.id).catch(() => {});
  await chrome.storage.session.remove("sitting");
  // The browser may have been opened twice on it.
  if (cmd.show) await closeWaiting();
  // The service may open a page next: in a browser that ends with that window, it would bring it back with all its
  // tabs. One that goes on without a window (macOS) answers in the end.
  if (tab && !(await chrome.windows.getAll()).length) await sleep(5000);
  await answer(cmd, stays ? UNSAVED : { ok: true });
  if (updateWaits && !stays) selfUpdate(updateWaits);
}

// ---- Moving Claude in Chrome. Another extension: its own page is not ours to touch, claude.ai's consent for
// it is. The service opens its options page (an extension may not), and says out and in there.

// Claude in Chrome's options pages opened for a move: their address has a mark.
const OPTIONS = `chrome-extension://${CIC_ID}/options.html?claude-bascule=`;
const at = (address) => (t) => [t.url, t.pendingUrl].some((u) => u && u.startsWith(address));
const optionsPages = async () => (await chrome.tabs.query({})).filter(at(OPTIONS));

// Such a page opens in each profile that may be the one of the Connector at work. In another one, this Connector tells
// the service, which looks elsewhere, and closes it: nobody else can. One that nobody asks for goes too. While one is
// there, the sign-in pages Claude in Chrome opens are the move's, and close with it.
chrome.tabs.onUpdated.addListener(async (id, info) => {
  if (info.url && cicSignIn(info.url) && (await optionsPages()).length) ours(id);
  if (!(info.url || "").startsWith(OPTIONS)) return;
  const r = await rpc("web.page", { client: await CLIENT, page: info.url }).catch(() => null);
  if (!r || r.ours) await sleep(12000);
  const { renewTabs = [] } = await chrome.storage.session.get("renewTabs");
  if (!renewTabs.includes(id)) chrome.tabs.remove(id).catch(() => {});
});

// Whether the page the service opened is in this profile: the browser may have opened it in another one.
async function movePage(cmd) {
  for (const end = Date.now() + 10000; Date.now() < end; await sleep(200)) {
    const tab = (await optionsPages()).find(at(cmd.page));
    if (tab) { await ours(tab.id); return { ok: true }; }
  }
  return { ok: false };
}

async function moveReload(cmd) {
  for (const t of (await optionsPages()).filter(at(cmd.page))) chrome.tabs.reload(t.id).catch(() => {});
}

// claude.ai has just let Claude in Chrome in. By a move, the service knows; else they signed it in themselves, and what
// waited for that is over.
chrome.tabs.onUpdated.addListener(async (id, info) => {
  let u = null;
  try { u = new URL(info.url || ""); } catch { return; }
  if (u.origin !== "https://claude.ai" || !PAST[CIC_CLIENT](u)) return;
  // Whose account that is comes first: they may have signed in to it a moment ago.
  await capture();
  rpc("web.cic_done", { client: await CLIENT }).catch(() => {});
});

// claude.ai's tabs, and before claude.ai went to the account of the move (renewPut): its consent page may open before
// this one is told to look for it.
let tabsBefore = null;
const claudeNow = async () => new Map((await chrome.tabs.query({ url: "https://claude.ai/*" })).map((t) => [t.id, t.url]));

// Press the consent page Claude in Chrome opens, only when it names the account. One that was open before is not
// this move's. The page closes after: Claude in Chrome's own is in view again.
async function moveConsent(cmd) {
  const me = (following = { over: false });
  const before = tabsBefore || (await claudeNow());
  tabsBefore = null;
  let tab;
  for (const end = Date.now() + cmd.within; !tab; await sleep(200)) {
    if (me.over || Date.now() > end) return { ok: false, error: "Claude in Chrome's sign-in page did not open" };
    tab = (await chrome.tabs.query({})).find((t) => [t.url, t.pendingUrl].some((u) => u && before.get(t.id) !== u && cicSignIn(u)));
  }
  await ours(tab.id);
  // It opened in front: the page that was there comes back, and this one is pressed behind it. Not when it is theirs
  // to press.
  const was = behind.get(tab.windowId);
  if (cmd.person) await toFront(tab);
  else if (was && was !== tab.id) await chrome.tabs.update(was, { active: true }).catch(() => {});
  const r = await approve(tab.id, cmd, CIC_CLIENT);
  if (following) following.checked = false;
  if (r.ok) await closePast(tab.id);
  else if (!r.again) {
    // For the system's accessibility to press: it only sees the page in front.
    chrome.tabs.update(tab.id, { active: true }).catch(() => {});
    closePast(tab.id);
  }
  return r;
}

// Close that page once it is past the consent. Then, or once it is gone, Claude in Chrome's own is put in view again: in
// its place, Chrome shows the page beside it.
async function closePast(id) {
  for (const end = Date.now() + 60000; Date.now() < end; await sleep(500)) {
    const tab = await chrome.tabs.get(id).catch(() => null);
    let u = null;
    try { u = new URL((tab && tab.url) || ""); } catch { /* on its way */ }
    const past = !!u && PAST[CIC_CLIENT](u);
    if (tab && !past) continue;
    for (const t of await optionsPages()) await chrome.tabs.update(t.id, { active: true }).catch(() => {});
    if (!past) return;
    await sleep(500);
    chrome.tabs.remove(id).catch(() => {});
    return;
  }
}

// The page that was in front of each window before the one that is now.
const behind = new Map(), front = new Map();
chrome.tabs.onActivated.addListener(({ tabId, windowId }) => {
  if (front.get(windowId) !== tabId) behind.set(windowId, front.get(windowId));
  front.set(windowId, tabId);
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
