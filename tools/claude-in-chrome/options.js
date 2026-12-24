// The options page of the stand-in: a sidebar that ends with the account's button and its menu, which holds
// the address and « Log out », and exists only while it is open; or the sign-in, with the button of each case.
"use strict";
const root = document.getElementById("root");
let shown;

function h(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) k.startsWith("on") ? e.addEventListener(k.slice(2), v) : e.setAttribute(k, v);
  e.append(...kids);
  return e;
}
const say = (type) => chrome.runtime.sendMessage({ type }).catch(() => {});

// Opens on mousedown; the click that follows from no pointer (a screen reader) within half a second does
// not close it again.
function menuButton(button, menu, place) {
  let open = false, at = -Infinity, pointer = false;
  const set = (v, t) => { open = v; button.setAttribute("aria-expanded", String(v)); if (v) { at = t; place.append(menu); } else menu.remove(); };
  button.addEventListener("pointerdown", () => { pointer = true; });
  button.addEventListener("mousedown", (e) => { if (e.button === 0) set(!open, e.timeStamp); });
  button.addEventListener("click", (e) => {
    if (pointer) { pointer = false; return; }
    if (open && e.detail === 0 && e.timeStamp - at < 500) return;
    set(!open, e.timeStamp);
  });
  document.addEventListener("keydown", (e) => { if (e.key === "Escape" && open) set(false, e.timeStamp); });
}

function signedIn(s) {
  // The same display name for every account, as one person's own accounts have.
  const account = h("button", { "aria-haspopup": "menu", "aria-expanded": "false" }, "Sam Example", h("small", {}, " Personal"));
  const menu = h("div", { role: "menu" }, h("div", {}, s.account), h("div", { role: "menuitemradio", "aria-checked": "true", tabindex: "-1" }, "Personal"),
    h("div", { role: "menuitem", tabindex: "-1", onclick: async () => { await say("log_out"); location.reload(); } }, "Log out"));
  const foot = h("div", { class: "foot" }, account);
  menuButton(account, menu, foot);
  const more = h("button", { "aria-haspopup": "menu", "aria-expanded": "false" }, "More actions"), row = h("div", {}, "claude.ai", more);
  menuButton(more, h("div", { role: "menu" }, h("div", { role: "menuitem", tabindex: "-1" }, "Forget this site")), row);
  return h("div", { class: "shell" }, h("div", { class: "side" }, h("h1", {}, "Claude in Chrome settings"), h("button", {}, "Permissions"), h("button", {}, "Options"), foot),
    h("main", {}, h("h2", {}, "Permissions"), row));
}

function signedOut(s) {
  const kind = s.stop && s.stop.kind;
  const [title, body, button, press] = kind === "new_account" ? [`Continue as ${s.stop.email}?`, "Continue only if this account is yours.", "Continue", () => say("sign_in")]
    : kind === "signed_out" ? ["Sign in to Claude", "The side panel uses your claude.ai session.", "Sign in on claude.ai", () => chrome.tabs.create({ url: "https://claude.ai/login" })]
    : kind === "free" ? ["Claude in Chrome requires a paid plan", "On claude.ai, you’re using a Free plan.", "Open claude.ai", () => chrome.tabs.create({ url: "https://claude.ai/" })]
      : ["Log in", "Claude in Chrome is available to all paid plan subscribers", "Log in", () => say("sign_in")];
  return h("main", {}, h("h1", {}, title), h("p", {}, body), h("button", { onclick: press }, button));
}

function paint(s) {
  const key = JSON.stringify([s.account, s.signed, s.stop]);
  if (key === shown) return;
  shown = key;
  // On its way to another account: neither.
  const between = s.account && !s.signed && !s.stop;
  root.replaceChildren(s.signed ? signedIn(s) : between ? h("p", {}, "…") : signedOut(s));
}
chrome.storage.local.get("s").then(({ s }) => s && paint(s));
chrome.storage.onChanged.addListener((c) => { if (c.s && c.s.newValue) paint(c.s.newValue); });
