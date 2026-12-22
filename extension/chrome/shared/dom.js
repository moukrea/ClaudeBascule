// How the window and the Connector's popup draw (tools/sync-extension.sh gives the popup its copy).
// Texts go in as text only: nothing a name, a title or an error holds becomes markup.
"use strict";

// An element from its description. What it was given stays on it (`_a`: its attributes, `_on`: its
// handlers), so that draw() can tell what changed.
function el(tag, attrs = {}, ...kids) {
  const e = document.createElement(tag);
  e._a = {};
  e._on = {};
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "text") e.textContent = v;
    else if (k.startsWith("on")) listen(e, k.slice(2), v);
    else attr(e, k, v === true ? "" : String(v));
  }
  e.append(...nodes(kids));
  return e;
}
const nodes = (kids) => kids.flat(Infinity).filter((k) => k !== null && k !== undefined && k !== false)
  .map((k) => (k.nodeType ? k : document.createTextNode(String(k))));
function attr(e, k, v) {
  e._a[k] = v;
  e.setAttribute(k, v);
  if (k === "value" && e.nodeName === "TEXTAREA") e.value = v;
}
function listen(e, type, fn) {
  if (!(type in e._on)) e.addEventListener(type, (ev) => { if (e._on[type]) e._on[type](ev); });
  e._on[type] = fn;
}
// `node` holds these and nothing else, all new.
const fill = (node, ...kids) => node.replaceChildren(...nodes(kids));

// A ring shows where the keyboard is, for whoever moves with it (`keys`, style.css): never after a
// click, nor on what a click opened.
const MOVES = ["Tab", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End"];
document.addEventListener("keydown", (e) => {
  const types = /^(INPUT|TEXTAREA)$/.test(e.target.nodeName) && !/^(checkbox|range)$/.test(e.target.type);
  if (e.key === "Tab" || (MOVES.includes(e.key) && !types)) document.documentElement.classList.add("keys");
}, true);
document.addEventListener("pointerdown", () => document.documentElement.classList.remove("keys"), true);

// A page is described anew each time the state changes, then draw() changes what is on screen into
// that description and leaves alone what is right already. The elements stay the same ones: the
// focus, the caret, the text being typed, a button held down and a bar on its way all survive what
// the service says meanwhile.
//   - `data-k` names an element among its siblings (an account's card, a session's row).
//   - A field gets the described value when that value changes, not when what is typed differs.
//   - A handler reads its element from the event (ev.currentTarget): the element it was written
//     with is a description, which may never be on the page.
function draw(node, ...kids) { change(node, nodes(kids)); }

const kind = (n) => (n.nodeType !== 1 ? "text" : n._a ? [n.nodeName, n._a["data-k"], (n._a.class || "").split(" ")[0], n._a.type].join(" ") : "drawing");
const fits = (a, b) => kind(a) === kind(b) && (kind(a) !== "drawing" || a.isEqualNode(b));

function change(node, next) {
  let at = node.firstChild;
  const drop = (until) => { while (at !== until) { const gone = at; at = at.nextSibling; gone.remove(); } };
  for (const n of next) {
    let c = at;
    while (c && !fits(c, n)) c = c.nextSibling;
    if (!c) { node.insertBefore(n, at); continue; }
    // What comes before it on screen is gone, unless the focus is there: it may come further down.
    if (focusIn(at, c)) node.insertBefore(c, at); else { drop(c); at = c.nextSibling; }
    become(c, n);
  }
  drop(null);
}
const focusIn = (from, to) => { for (let e = from; e !== to; e = e.nextSibling) if (e.contains(document.activeElement)) return true; return false; };

// A button that waits for its action loses the focus: it has it again after, if nothing else took it.
let waits = null;
function become(e, next) {
  if (e.nodeType !== 1) { if (e.data !== next.data) e.data = next.data; return; }
  if (!next._a) return;
  const was = e._a;
  e._a = next._a;
  if ("disabled" in e._a && !("disabled" in was) && e === document.activeElement) waits = e;
  for (const k of Object.keys(was)) if (!(k in e._a)) e.removeAttribute(k);
  for (const [k, v] of Object.entries(e._a)) if (was[k] !== v) e.setAttribute(k, v);
  if (waits === e && !e.disabled) { waits = null; if (document.activeElement === document.body) e.focus({ preventScroll: true }); }
  if (e.type === "checkbox") e.checked = "checked" in e._a;
  else if ("value" in e && e._a.value !== was.value && e.value !== (e._a.value || "")) e.value = e._a.value || "";
  for (const type of Object.keys(e._on)) if (!next._on[type]) e._on[type] = null;
  for (const [type, fn] of Object.entries(next._on)) listen(e, type, fn);
  change(e, [...next.childNodes]);
}
