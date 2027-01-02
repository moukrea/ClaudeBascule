// The stand-in's account, as Claude in Chrome 1.0.121 has it (read in its bundle, December 2026):
// - « Log in » opens claude.ai's consent page in a tab, or loads the one it opened before again, in front, while that
//   one is still there; the page hands its answer over with a message (`oauth_redirect`), and the tab then shows
//   claude.ai/chrome/installed.
// - « Log out » also removes the shortcuts saved in the browser (`shortcuts` here).
// - With `follow` (a flag of Anthropic's servers), it goes by itself to the account claude.ai is on, as its
//   script on claude.ai's pages reports it: silently for an account it was on before, after « Continue » for
//   another one; signed out of claude.ai, it signs out too. The shortcuts are kept, by account. On an account whose
//   plan does not have it (`free`), it says so and waits for another one.
// Its first state is start.json, written by the test; each change is told to the test's claude.ai.
"use strict";
const CLIENT = "dae2cad8-15c5-43d2-9046-fcaecc135fa4";
const NONE = { account: null, signed: false, stop: null, follow: false, known: [], free: [], shortcuts: null, away: {}, outs: 0, state: null };
let turn = Promise.resolve();
const one = (f) => (turn = turn.then(f).catch((e) => console.error(e)));

async function read() {
  const { s } = await chrome.storage.local.get("s");
  if (s) return s;
  const start = await fetch(chrome.runtime.getURL("start.json")).then((r) => r.json()).catch(() => ({}));
  return write({ ...NONE, ...start });
}
async function write(s) {
  await chrome.storage.local.set({ s });
  fetch("https://claude.ai/cic?state=" + encodeURIComponent(JSON.stringify(s))).catch(() => {});
  return s;
}
// Another account takes its place: what it saved is put away and brought back when it follows claude.ai,
// and gone otherwise.
function become(s, who) {
  const away = { ...s.away };
  if (s.follow && s.account && s.account !== who) away[s.account] = s.shortcuts;
  const shortcuts = s.account === who ? s.shortcuts : (away[who] ?? null);
  return { ...s, account: who, signed: true, stop: null, away, shortcuts, known: [...new Set([...s.known, who])] };
}
async function site() {
  const s = await read();
  if (!s.follow || !s.account) return;
  const r = await fetch("https://claude.ai/api/account", { credentials: "include" });
  const who = r.ok ? (await r.json()).email_address : null;
  if (s.free.includes(who)) return s.stop ? null : write({ ...s, signed: false, stop: { kind: "free" } });
  if (who === s.account && s.signed) return;
  if (!who) return write({ ...s, signed: false, stop: { kind: "signed_out" } });
  if (!s.known.includes(who)) return write({ ...s, signed: false, stop: { kind: "new_account", email: who } });
  // Its tokens go first; the new ones come a moment later.
  await write({ ...s, signed: false, stop: null });
  await new Promise((r) => setTimeout(r, s.slow || 700));
  return write(become(await read(), who));
}
let consent;
async function signIn() {
  const s = await read();
  const state = crypto.randomUUID();
  await write({ ...s, state });
  const q = new URLSearchParams({ client_id: CLIENT, response_type: "code", scope: "user:profile user:inference user:chat",
    redirect_uri: `chrome-extension://${chrome.runtime.id}/oauth_callback.html`, state, code_challenge: "x", code_challenge_method: "S256" });
  const page = "https://claude.ai/oauth/authorize", url = page + "?" + q;
  const open = consent && (await chrome.tabs.get(consent).catch(() => null));
  if (open && (open.pendingUrl || open.url || "").startsWith(page)) {
    await chrome.tabs.update(open.id, { url, active: true });
    await chrome.windows.update(open.windowId, { focused: true });
  } else consent = (await chrome.tabs.create({ url })).id;
}
chrome.runtime.onMessage.addListener((m) => {
  if (m.type === "site") one(site);
  if (m.type === "sign_in") one(signIn);
  if (m.type === "log_out") one(async () => { const s = await read(); return write({ ...NONE, follow: s.follow, known: s.known, free: s.free, away: s.away, outs: s.outs + 1 }); });
});
chrome.runtime.onMessageExternal.addListener((m, sender, reply) => {
  if (sender.origin !== "https://claude.ai" || m.type !== "oauth_redirect") return false;
  one(async () => {
    const q = new URL(m.redirect_uri).searchParams, s = await read();
    if (!s.state || q.get("state") !== s.state) return reply({ success: false });
    await write({ ...become(s, q.get("code") + "@example.com"), state: null });
    reply({ success: true });
    await chrome.tabs.update(sender.tab.id, { url: "https://claude.ai/chrome/installed" });
  });
  return true;
});
one(read);
