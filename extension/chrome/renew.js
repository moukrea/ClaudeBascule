// The sitting's window between two of claude.ai's pages: which account comes next, which are signed in
// (background.js, renewPut and renewEnd). Claude Bascule also opens a closed browser on it.
"use strict";
let shown = false;
function paint(s) {
  shown = !!s;
  const lang = [s && s.lang, navigator.language].map((l) => String(l || "").slice(0, 2).toLowerCase()).find((l) => I18N[l]) || "en";
  const tr = (k, v = {}) => I18N[lang][k].replace(/\{(\w+)\}/g, (_, x) => v[x] ?? "");
  const over = !!(s && s.over);
  document.documentElement.lang = lang;
  document.getElementById("title").textContent = over ? tr("sit_over")
    : s && s.label ? tr(s.of > 1 ? "sit_title_of" : "sit_title", { a: s.label, n: s.n, of: s.of }) : tr("sit_start");
  document.getElementById("body").textContent = tr(over ? "sit_close" : "sit_body");
  document.getElementById("wait").hidden = over;
  document.getElementById("done").replaceChildren(...((s && s.done) || []).map((a) => {
    const li = document.createElement("li");
    li.textContent = "✓ " + a;
    return li;
  }));
}
paint(null);
// The browser was opened on this page and nothing came: this browser does not reach Claude Bascule.
setTimeout(() => {
  if (shown) return;
  const lang = document.documentElement.lang;
  const lost = /Windows/.test(navigator.userAgent) ? "popup_no_host_win" : "popup_no_host";
  document.getElementById("body").textContent = I18N[lang][lost];
  document.getElementById("wait").hidden = true;
}, 100000);
chrome.storage.session.get("sitting").then((r) => { if (r.sitting) paint(r.sitting); });
chrome.storage.session.onChanged.addListener((c) => { if (c.sitting && c.sitting.newValue) paint(c.sitting.newValue); });
