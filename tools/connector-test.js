#!/usr/bin/env node
// How the Connector follows claude.ai's consent pages (extension/chrome/background.js, `approve`): the extension's own
// script, in a browser made of a few variables, on a clock of its own. A real Chrome plays it too (tools/moves-e2e.py),
// where minutes are minutes.
"use strict";
const fs = require("fs"), path = require("path"), vm = require("vm"), assert = require("assert");
const SRC = fs.readFileSync(path.join(__dirname, "../extension/chrome/background.js"), "utf8");
const CIC = "fcoeoabgfenejglbffodgkkbkcdhcgfn";
const CLIENTS = { move: "dae2cad8-15c5-43d2-9046-fcaecc135fa4", renewal: "9d1c250a-e61b-44d9-88ed-5944d1962f5e" };
const OPTIONS = `chrome-extension://${CIC}/options.html?claude-bascule=1-0.`;

// One consent page, until the Connector says what became of it. In seconds: when the page is there (`load`), how long
// claude.ai looks whether a person is there, which each press starts over (`looks`), what the page does meanwhile
// (`mute`: it says nothing of it; `nameless`, `bare`: it shows no account, no button), and what else may come: the tab is
// closed (`closed`), or once claude.ai has looked, its sign-in page (`signIn`), or a captcha (`captcha`).
async function play(kind, { load = 1, looks = 0, mute, nameless, bare, closed, signIn, captcha, sitting = false } = {}) {
  let now = 1e12, turns = 0;
  const start = now, timers = new Set(), did = { presses: [], hidden: [], front: [], told: [], checked: [], answer: null };
  const secs = () => Math.round((now - start) / 100) / 10;
  const later = (f, ms, ...a) => { const t = { at: now + Math.max(0, ms || 0), n: turns++, go: () => f(...a) }; timers.add(t); return t; };
  const never = { addListener() {} }, shown = [];
  const store = (kept = {}) => {
    const some = (k) => Object.fromEntries([].concat(k).filter((x) => x in kept).map((x) => [x, kept[x]]));
    return { get: async (k) => some(k), set: async (v) => { Object.assign(kept, v); }, remove: async (k) => { for (const x of [].concat(k)) delete kept[x]; } };
  };

  const url = `https://claude.ai/oauth/authorize?client_id=${CLIENTS[kind]}&state=s`;
  const tabs = new Map([[1, { id: 1, windowId: 1, url: OPTIONS, status: "complete" }], [2, { id: 2, windowId: 1, url: "https://claude.ai/robots.txt", status: "complete" }]]);
  let active = 1, look = null, asks = false;
  const show = (id) => {
    if (active === id) return;
    did.front.push([secs(), id]);
    active = id;
    for (const f of shown) f({ tabId: id, windowId: 1 });
  };
  const open = (front) => {
    tabs.set(3, { id: 3, windowId: 1, url: "", pendingUrl: url, status: "loading" });
    if (front) show(3);
    later(() => { if (tabs.has(3)) Object.assign(tabs.get(3), { url, status: "complete" }); }, load * 1000);
  };
  const through = () => {
    look = null;
    if (captcha) { asks = true; return; }
    const to = signIn ? "https://claude.ai/login?reauth=1&from=%2Foauth" : kind === "move" ? "https://claude.ai/chrome/installed" : "http://localhost:1/callback?code=c";
    if (tabs.has(3)) tabs.get(3).url = to;
  };
  // What `consentLook` finds in the page.
  const page = (email, labels, press) => {
    const button = !(look && bare), mine = !(look && nameless);
    const text = ["Authorize", mine && "Logged in as bob@x.io", look && !mute && "Authorizing…"].filter(Boolean).join("\n");
    const pressed = press && button && mine;
    if (pressed) {
      did.presses.push(secs());
      did.hidden.push(active !== 3);
      if (look) timers.delete(look);
      look = looks === Infinity ? {} : later(through, looks * 1000);
    }
    return { mine, others: false, button, pressed, check: asks, active: false, text, buttons: ["Deny", button && labels[0]].filter(Boolean) };
  };

  let heard;
  const port = {
    onMessage: { addListener: (f) => { heard = f; } },
    onDisconnect: never,
    postMessage: (m) => {
      if (m.method === "web.result") did.answer = { at: secs(), ...m.params };
      if (m.method === "web.cic_pressed") did.told.push(secs());
      if (m.method === "web.cic_check") did.checked.push(secs());
      later(() => heard({ id: m.id, result: { ok: true } }), 5);
    },
  };
  const tab = (id) => { if (!tabs.has(id)) throw new Error("no tab"); return { ...tabs.get(id), active: id === active }; };
  const chrome = {
    runtime: { connectNative: () => port, getManifest: () => ({ version: "1" }), getURL: (p) => "chrome-extension://ours/" + p, id: "ours", onMessage: never, onStartup: never, onInstalled: never },
    storage: { session: store(sitting ? { sitTab: 3 } : {}), local: store() },
    tabs: {
      onUpdated: never, onActivated: { addListener: (f) => shown.push(f) },
      get: async (id) => tab(id),
      query: async () => [...tabs.keys()].map(tab),
      create: async () => { open(); return tab(3); },
      update: async (id, c) => { const t = tab(id); if (c.url) open(); if (c.active) show(id); return t; },
      // Chrome shows the one beside it.
      remove: async (id) => { tabs.delete(id); if (active === id) show(2); },
    },
    windows: { onFocusChanged: never, get: async () => null, update: async () => null, getLastFocused: async () => null, getAll: async () => [] },
    cookies: { getAll: async () => [], onChanged: never },
    alarms: { create() {}, onAlarm: never },
    scripting: {
      executeScript: async ({ target, func, args }) => {
        if (func.name !== "consentLook" || tab(target.tabId).url !== url) throw new Error("another page");
        return [{ result: page(...args) }];
      },
    },
  };
  vm.runInNewContext(SRC, {
    chrome, URL, URLSearchParams, console, setTimeout: later, clearTimeout: (t) => timers.delete(t), navigator: { userAgent: "x" }, crypto: { randomUUID: () => "x" },
    Date: class extends Date { static now() { return now; } }, AbortSignal: { timeout: () => null }, fetch: async () => { throw new Error("offline"); },
  });
  const ask = { id: 9, email: "bob@x.io", labels: ["Authorize"] };
  if (sitting) tabs.set(3, { id: 3, windowId: 1, url: "chrome-extension://ours/renew.html", status: "complete" });
  for (const f of shown) f({ tabId: 1, windowId: 1 });
  later(() => {
    heard({ push: kind === "move" ? { ...ask, type: "move_consent", within: 150000 } : { ...ask, type: "renew_consent", url, sitting, press: true } });
    // Claude in Chrome opens its consent in front of its own page.
    if (kind === "move") later(open, 1000, true);
  }, 0);
  if (closed) later(() => tabs.delete(3), closed * 1000);
  // What goes on for a minute after the answer counts too.
  while (timers.size && secs() < (did.answer ? did.answer.at + 60 : 4000)) {
    // What was waiting for what just happened goes first.
    for (let i = 0; i < 4; i++) await new Promise(setImmediate);
    const next = [...timers].sort((a, b) => a.at - b.at || a.n - b.n)[0];
    timers.delete(next);
    now = Math.max(now, next.at);
    next.go();
  }
  return { ...did, active };
}

const near = (at, secs) => Math.abs(at - secs) < 3;
const gaps = (t) => t.slice(1).map((x, i) => x - t[i]);
const REFUSED = "claude.ai's consent was not accepted";

const TESTS = {
  async "a usual consent is pressed once, behind the page in view"() {
    for (const kind of ["move", "renewal"]) {
      const r = await play(kind, { looks: 2 });
      assert.deepEqual([r.answer.ok, r.hidden], [true, [true]]);
      assert.deepEqual(r.front.map(([, id]) => id), kind === "move" ? [3, 1] : [], "it was in view as it opened only");
      assert.equal(r.told.length, kind === "move" ? 1 : 0, "the service knows of a move's");
      assert(r.answer.at < 12, `${r.answer.at}`);
    }
  },
  async "one press has the time claude.ai takes, and its page comes in front"() {
    for (const kind of ["move", "renewal"]) {
      const r = await play(kind, { looks: 38 });
      assert.deepEqual([r.answer.ok, r.presses.length], [true, 1]);
      if (kind === "renewal") { assert.deepEqual(r.front, [], "nobody asked for it"); continue; }
      const [, , [at, which], ...after] = r.front;
      assert(which === 3 && near(at, r.presses[0] + 15), `${r.front}`);
      // And Claude in Chrome's own page after it, not the one beside it.
      assert.deepEqual(after.map(([, id]) => id), [1]);
    }
  },
  async "through a moment after it was given up, or closed: Claude in Chrome's own page is in view again"() {
    for (const how of [{ load: 25, looks: 44 }, { looks: Infinity, closed: 30 }]) {
      const r = await play("move", how);
      assert.equal(r.active, 1, `${JSON.stringify(how)} ${r.front}`);
    }
  },
  async "a press that shows nothing may be lost: two more come, and the last has its time"() {
    const r = await play("move", { looks: 38, mute: true });
    assert.deepEqual([r.answer.ok, r.presses.length], [true, 3]);
    assert(gaps(r.presses).every((g) => near(g, 12.5)), `${r.presses}`);
  },
  async "claude.ai never answers: said once the last press had its time, with what the page said"() {
    for (const [mute, presses, at] of [[false, 2, 84], [true, 3, 68]]) {
      const r = await play("move", { looks: Infinity, mute });
      assert.deepEqual([r.answer.ok, r.answer.error, r.presses.length], [false, REFUSED, presses]);
      assert(near(r.answer.at, at), `${r.answer.at}`);
      assert.equal(r.answer.said, mute ? "" : "Authorizing…");
      assert.equal(r.answer.page, "claude.ai/oauth/authorize [Deny, Authorize]");
    }
  },
  async "nothing is given up while a press has its time"() {
    for (const how of [{ nameless: true }, { bare: true }]) {
      const r = await play("move", { looks: 38, ...how });
      assert.deepEqual([r.answer.ok, r.presses.length], [true, 1], JSON.stringify(how));
    }
    // The page came late.
    const r = await play("renewal", { load: 56, looks: 38 });
    assert.deepEqual([r.answer.ok, r.presses.length], [true, 1]);
  },
  async "no press is made that would not have its time, and it ends before the service stops waiting"() {
    for (const load of [1, 20, 40, 57]) for (const mute of [false, true]) {
      const r = await play("renewal", { load, looks: Infinity, mute });
      assert.equal(r.answer.error, REFUSED);
      assert(r.answer.at < 104, `${load}: ${r.answer.at}`);
      assert(r.answer.at - r.presses[r.presses.length - 1] >= 38, `${load}: ${r.presses} then ${r.answer.at}`);
    }
  },
  async "what ends it is said at once"() {
    let r = await play("move", { looks: 5, signIn: true });
    assert.deepEqual([r.answer.ok, r.answer.again, r.answer.reauth], [false, true, true]);
    assert(near(r.answer.at, r.presses[0] + 5), `${r.answer.at}`);
    r = await play("move", { looks: Infinity, closed: 10 });
    assert(near(r.answer.at, 10), `${r.answer.at}`);
    // No page at all.
    r = await play("renewal", { load: 1e6 });
    assert.deepEqual([r.answer.ok, r.presses.length], [false, 0]);
    assert(r.answer.at < 63, `${r.answer.at}`);
  },
  async "a captcha is the person's: nothing is pressed any more, and they are given five minutes"() {
    const r = await play("move", { looks: 3, captcha: true });
    assert.deepEqual([r.answer.ok, r.answer.check, r.presses.length, r.checked.length], [false, true, 1, 1]);
    assert(near(r.checked[0], r.presses[0] + 3) && r.front[2][1] === 3, `${r.checked} ${r.front}`);
    assert(near(r.answer.at, r.checked[0] + 300), `${r.answer.at}`);
    // Nobody is asked to be there for a renewal by itself.
    const alone = await play("renewal", { looks: 3, captcha: true });
    assert(alone.answer.check && near(alone.answer.at, alone.presses[0] + 3) && !alone.front.length, `${alone.answer.at}`);
  },
  async "where they sign in themselves, it is theirs after that"() {
    const r = await play("renewal", { looks: Infinity, sitting: true });
    assert.deepEqual([r.answer.ok, r.answer.late, r.presses.length], [false, true, 2]);
    assert(near(r.answer.at, 900), `${r.answer.at}`);
  },
};

(async () => {
  let failed = 0;
  for (const [name, test] of Object.entries(TESTS)) {
    try {
      await test();
      console.log("ok: " + name);
    } catch (e) {
      failed++;
      console.log("FAILED: " + name + "\n" + (e.stack || e));
    }
  }
  process.exit(failed ? 1 : 0);
})();
