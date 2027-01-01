#!/usr/bin/env node
// Check the texts of the window, of the Connector's popup and of the service, in the six languages.
//
//     node tools/strings-check.js     # one line per problem; exit status 1 when there is one
//
// - Every language has every text, with the same placeholders, and a plural has its two forms.
// - A text a script asks for exists; so does the one named after a value of the service (a window, a
//   session's state, what a renewal waits for: the values are read in the Rust sources). A text
//   nothing asks for is an error too.
// - Each language keeps one form of address (« vous », « Sie », « tú », « tu », the formal
//   Portuguese) and one word for each thing (BANNED).
// - A time stands alone in its sentence: it can be an hour, a weekday or a date.
// - The service's errors have words of their own (ERRORS in i18n.js), or are named here as ones
//   that no person meets (INTERNAL). So have an update's reasons, the installers' included
//   (UPDATE_ERRORS), or they are named here as « the installer stopped » (PLAIN).
//
// No dependency: node alone.
"use strict";
const fs = require("fs"), path = require("path"), vm = require("vm");
const ROOT = path.join(__dirname, "..");
const read = (f) => fs.readFileSync(path.join(ROOT, f), "utf8");
const problems = [];
const wrong = (text) => problems.push(text);

const page = {};
vm.createContext(page);
vm.runInContext(read("app/ui/i18n.js") + ";this.out = { I18N, ERRORS, USAGE_ERRORS, UPDATE_ERRORS };", page);
const { I18N, ERRORS, USAGE_ERRORS, UPDATE_ERRORS } = page.out;
const LANGS = Object.keys(I18N), EN = I18N.en;
const app = read("app/ui/app.js");
const scripts = [app, ...fs.readdirSync(path.join(ROOT, "extension/chrome")).filter((f) => f.endsWith(".js")).map((f) => read(`extension/chrome/${f}`))].join("\n");

// The service's sources, without their tests.
const CORE = "crates/bascule-core/src";
function rust(dir) {
  const out = {};
  for (const e of fs.readdirSync(path.join(ROOT, dir), { withFileTypes: true })) {
    const f = `${dir}/${e.name}`;
    if (e.isDirectory()) { if (e.name !== "tests") Object.assign(out, rust(f)); continue; }
    if (!e.name.endsWith(".rs") || /tests?\.rs$/.test(e.name)) continue;
    const text = read(f), tests = text.search(/^#\[cfg\((all\()?test.*\n(#\[.*\n)*(pub(\(\w+\))? )?mod \w+ \{/m);
    out[f] = tests < 0 ? text : text.slice(0, tests);
  }
  return out;
}
const core = rust(CORE);
// A module of the tests in a file of its own.
for (const [f, text] of Object.entries(core)) {
  for (const m of text.matchAll(/#\[cfg\((?:all\()?test\b.*\n(?:#\[.*\n)*(?:pub(?:\(\w+\))? )?mod (\w+);/g)) delete core[`${f.replace(/\.rs$/, "")}/${m[1]}.rs`];
}
const all = Object.values(core).join("\n");
const body = (text, start) => { // from `start` to the brace that closes what it opens
  const i = text.indexOf(start);
  if (i < 0) return "";
  let depth = 0;
  for (let j = text.indexOf("{", i); j < text.length; j++) {
    if (text[j] === "{") depth++;
    if (text[j] === "}" && --depth === 0) return text.slice(i, j + 1);
  }
  return "";
};
const every = (text, re) => [...new Set([...text.matchAll(re)].map((m) => m[1]))];

// ---------- the languages agree ----------
const holes = (t) => [...t.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort().join(",");
for (const l of LANGS) {
  for (const k of Object.keys(EN)) {
    if (!(k in I18N[l])) wrong(`${l} has no ${k}`);
    else if (holes(I18N[l][k]) !== holes(EN[k])) wrong(`${l}.${k}: {${holes(I18N[l][k])}} where English has {${holes(EN[k])}}`);
  }
  for (const k of Object.keys(I18N[l])) if (!(k in EN)) wrong(`${l}.${k} is not in English`);
}
const ALONE = ["ended_other", "notes_other", "err_other", "e_other"]; // « other », not a plural
for (const k of Object.keys(EN)) {
  const m = k.match(/^(.*)_(one|other)$/);
  if (m && !ALONE.includes(k) && !(`${m[1]}_${m[2] === "one" ? "other" : "one"}` in EN)) wrong(`${k} has no other form`);
}

// ---------- every text asked for is there, and every text is asked for ----------
const TABLES = ERRORS.concat(USAGE_ERRORS, UPDATE_ERRORS);
const literals = new Set(every(scripts + JSON.stringify(TABLES.map((e) => e[1])), /"([A-Za-z0-9_]+)"/g));
const used = new Set();
const has = (k) => k in EN || (`${k}_one` in EN && `${k}_other` in EN);
const use = (k) => [k, `${k}_one`, `${k}_other`].forEach((x) => used.add(x));
for (const k of literals) if (has(k)) use(k);
// tr("x"), tr(a ? "x" : "y"), trn("x", n)
for (const m of scripts.matchAll(/\btrn?\(((?:[^()]|\((?:[^()]|\([^()]*\))*\))*)\)/g)) {
  const first = m[1].split(/,(?![^{([]*[})\]])/)[0];
  for (const [, k, more] of first.matchAll(/(?:^|[?:(]\s*)"([a-z0-9][a-z0-9_]*)"(\s*\+)?/g)) if (!more && !has(k)) wrong(`a script asks for ${k}, which no language has`);
}
for (const [, k] of TABLES) if (!has(k)) wrong(`i18n.js names ${k} for an error, which no language has`);
// Texts named after a value: the values, from where they are decided.
const list = (name) => every((scripts.match(new RegExp(`const ${name} = \\[(.*?)\\];`, "s")) || ["", ""])[1], /"(\w+)"/g);
const snake = (s) => s.replace(/([a-z])([A-Z])/g, "$1_$2").toLowerCase();
const variants = (name) => every(body(all, `pub enum ${name} {`).replace(/\/\/.*$/gm, ""), /^\s+([A-Z]\w*)[,({]/gm).map(snake);
const settings = body(app, "function openSettings(");
const rows = every(settings, /\b(?:row|tg|num)\("(\w+)"/g);
const VALUES = {
  tab_: list("PAGES"),
  theme_: list("THEMES"),
  accent_: every(body(app, "const ACCENTS = {"), /(\w+): \[/g),
  stab_: every(settings, /^ {4}(\w+): \(\) =>/gm),
  buttons_: ["classic", "macos"],
  side_: ["left", "right"],
  rule_: ["headroom", "order", "headroom_h", "order_h"],
  use_: every(core[`${CORE}/resets.rs`], /\("(\w+)", Mode::/g).flatMap((v) => [v, v + "_h"]),
  by_: every(core[`${CORE}/engine.rs`], /pub const \w+: &str = "(\w+)"/g),
  f_: every(body(app, "function renderJournal(").match(/options: \[([^\]]*)\]/)[1], /"(\w+)"/g),
  s_: rows.filter((r) => r !== "t_"),
  t_: ["five_hour", "seven_day", "model"],
  mod_link_: every(body(app, "function modState("), /"(\w+)"/g),
  mod_tip_: every(body(app, "function modState("), /"(\w+)"/g),
  w_: every(core[`${CORE}/usage.rs`], /"((?:five_hour|seven_day)\w*)"/g).filter((w) => w !== "seven_day_overage_included"),
  st_: variants("EntryState").filter((s) => s !== "dismissed"), // kept in the service only
  status_: ["idle", "busy", "waiting", "unknown"],
  lt_: every(all, /reason: Some\("(\w+)"/g),
  imp_cli_: variants("Cli").filter((v) => v !== "waits"), // « waits »: between the two halves of an import
  art_: variants("Why"),
  imp_web_: every(core[`${CORE}/backup.rs`], /"(restored|here|other_machine|none)"/g),
  import_: every(core[`${CORE}/backup.rs`], /"(added|completed|unchanged|refused)"/g),
  renew_hold_: every(body(all, "fn renew_view("), /v\["hold"\] = json!\("([a-z_]+)"\)/g),
  err_: every(body(core[`${CORE}/popup.rs`], "fn error_kind("), /\{\s*"([a-z_]+)"\s*\}/g).filter((k) => k !== "rate_limited"), // err429
  waits_: every(body(all, "fn update_blocker("), /Some\("(\w+)"\)/g),
  cic_hold_: variants("Wait"),
  ax_: every(body(core[`${CORE}/a11y.rs`], "pub fn is_missing("), /"(\w+)"/g),
  web_hold_: ["later", ...every(body(core[`${CORE}/cic.rs`], "pub fn site(") + body(core[`${CORE}/web.rs`], "fn connector_goes("), /Wait::([A-Z]\w+)/g).map(snake)],
  // Where an "error" event comes from; one with no words of its own has ev_error.
  ev_error_: every(all, /"where": "(\w+)"/g).filter((w) => `ev_error_${w}` in EN),
};
for (const [prefix, values] of Object.entries(VALUES)) {
  if (!values.length) wrong(`tools/strings-check.js finds no value for ${prefix}: what it reads has moved`);
  for (const v of values) {
    const k = (prefix === "t_" ? "s_t_" : prefix) + v;
    if (has(k)) use(k); else wrong(`${k} is missing: the service or the window has the value « ${v} »`);
    if (prefix === "s_" || prefix === "t_") use(k.replace(/^s_/, "h_"));
  }
}
for (const k of every(scripts, /"([a-z_]+_)"\s*\+/g).concat(every(scripts, /\bknown\("([a-z_]+_)"/g))) {
  if (!VALUES[k] && k !== "h_" && k !== "s_t_" && Object.keys(EN).some((x) => x.startsWith(k))) wrong(`texts are named ${k}…: tools/strings-check.js must know which (VALUES)`);
}
for (const k of Object.keys(EN)) if (!used.has(k)) wrong(`${k}: nothing asks for this text`);

// ---------- the service's own texts ----------
const strings = core[`${CORE}/daemon/strings.rs`];
const service = {};
for (const [, k, row] of strings.matchAll(/"([a-z_]+)" => \[((?:\s*"(?:[^"\\]|\\.)*",?)+)\s*\]/g)) {
  service[k] = [...row.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map((m) => m[1].replace(/\\\s*\n\s*/g, "").replace(/\\"/g, '"'));
  if (service[k].length !== 6) wrong(`the service's ${k} has ${service[k].length} languages`);
  for (const t of service[k]) if (holes(t) !== holes(service[k][0])) wrong(`the service's ${k}: « ${t} » has other placeholders than the English`);
}
if (Object.keys(service).length < 10) wrong("tools/strings-check.js cannot read daemon/strings.rs any more");
const outside = Object.entries(core).map(([f, t]) => (f.endsWith("daemon/strings.rs") ? t.replace(/"[a-z_]+" => \[/g, "") : t)).join("\n");
// format!("update_{what}_title"): a text named on the way.
const named = every(outside, /format!\(\s*"([a-z_]*\{\w*\}[a-z_{}]*)"/g).filter((f) => f.replace(/\{\w*\}/g, "").length > 3).map((f) => new RegExp(`^${f.replace(/\{\w*\}/g, "\\w+")}$`));
for (const k of Object.keys(service)) if (!new RegExp(`"${k}"`).test(outside) && !named.some((n) => n.test(k))) wrong(`the service's ${k}: nothing asks for this text`);
for (const k of every(outside, /\btr\(\s*&?[\w.()]+\s*,\s*"([a-z_]+)"/g)) if (!service[k]) wrong(`the service asks for its text ${k}, which it does not have`);

// ---------- the form of address, the words, the times ----------
const word = (w) => new RegExp(`(?<![\\p{L}\\p{N}])(?:${w})(?![\\p{L}\\p{N}])`, "iu");
const FAMILIAR = {
  fr: word("tu|te|toi|ton|ta|tes|t'\\p{L}+|\\p{L}+-toi"),
  de: word("du|dich|dir|dein|deine|deinem|deinen|deiner|deines"),
  pt: word("tu|ti|teu|tua|teus|tuas|\\p{L}+-te(-\\p{L}+)?"),
};
const FORMAL = { es: word("usted|ustedes|se lo pregunta|permita|haga clic|pulse"), it: word("Lei|prema|acceda") };
// One word for each thing: the others.
const BANNED = {
  en: word("machine|tokens?"),
  fr: word("jetons?|machine|phrase|(?<!/limit-)resets?"),
  de: word("Quoten?|Barrierefreiheit|Bedienungshilfe|Rechners?|Tokens?|Vorgriffs?\\p{L}*"),
  es: word("máquina|equipo|tokens?|Barra de herramientas de"),
  it: word("macchina|tokens?"),
  pt: word("máquina|tokens?"),
};
const AT = /(?:^|[\s(])(?:à|um|a las|hasta las|desde las|alle|dalle|fino alle|às|desde as|até às|jusqu'à|at) \{t\}/i;
const texts = [];
LANGS.forEach((l, i) => {
  for (const [k, t] of Object.entries(I18N[l])) texts.push([l, `${l}.${k}`, t]);
  for (const [k, row] of Object.entries(service)) if (row[i]) texts.push([l, `the service's ${k} (${l})`, row[i]]);
});
for (const [l, name, t] of texts) {
  // Nor a variable's name, nor what Claude reads, which is counted in tokens (as Claude Code says).
  const bare = t.replace(/\{n\} (?:tokens?|jetons)/gi, " ").replace(/\{\w+\}|\b[A-Z]+(_[A-Z]+)+\b/g, " ");
  for (const [rules, says] of [[FAMILIAR, "the familiar form"], [FORMAL, "the formal form"], [BANNED, "a word this language has another one for"]]) {
    const m = rules[l] && bare.match(rules[l]);
    if (m) wrong(`${name}: « ${m[0].trim()} » is ${says}: « ${t} »`);
  }
  if (AT.test(t)) wrong(`${name}: {t} may be a weekday or a date: let it stand alone: « ${t} »`);
}

// ---------- the errors ----------
// What no person meets: a program that asks wrong, or what is caught before it reaches a page.
const INTERNAL = [
  /needs '\w+'|needs 1 to 100|no setting given|the popup may not change|unknown method|not allowed$|invalid JSON|invalid settings|bad key/,
  /^threshold_percent must be|^use_resets must be|^only https links|^(no session|no port|no target|stdin|stdout|no output)$/,
  /service already runs|no active account|no tokens?$|no oauthAccount kept|not on this system/,
  /^(connect |run security|open the (browser|folder)|start the browser|ask the browser for a window|the page was not opened|Claude Bascule's own program|no parent directory|no file name)/,
  // Claude Code's own words, quoted as they are (mod_failed), and the numbers of a quota read's refusal.
  /^claude (7|plugin list): |^claude 7$|^usage: HTTP/,
  /^no answer$/, // a reason the service gives in words (`in_words`)
  /^signed out$/, // a quota read's: the card says it with its button
  // A switch the service began by itself, which waits, and stops: nobody asked for it.
  /^7: Claude Code cannot use its plan$/,
  // A renewal's own error, passed on: « 7 » has the words.
  /^7: not kept|^7 \(7\)$/,
  // The browser that does not open for a sign-in: the window then has the other way (sit_by_hand).
  /^no command$|^not an application$|^the browser did not open$/,
  /^notifications take no click here|^start the program that asks|^a test names the program/,
  /unexpected sign-in address|the installer is not text|no release published yet/,
  // A run of pages stopped by a switch, and a Flatpak browser's folder: only the journal's file has them.
  /^the account changed meanwhile$|^no folder$|is not a folder of its own$|^listen for the browser$/,
  /^a new sign-in is made in a folder|^there is no new sign-in to move/,
  /^no release in its address|^swap the folders|^which version/,
  /^open (keeper\.lock|7)$|^start the endpoint's thread|state folder is not the usual|service's endpoint is gone/,
  // `bascule uninstall`, which only a terminal runs.
  /^systemd did not stop it|^the service does not stop/,
  // Why nobody but the person starts the service again: in the journal's file, and the Log's tooltip.
  /^no way to start it on|^systemd looks after it|^it was turned off in/,
  /no way to move Claude in Chrome now/,
  // An import asks whose a sign-in is; without an answer, its quotas say whether it works.
  /^profile: /,
  // « Restart Chrome » is offered on Linux only, while the browser runs.
  /^nothing to restart on this system|^the browser is closed$|^nothing is opened in a test/,
  // Quoted in the Log, after « A notification could not be shown ».
  /^the desktop did not show the notification|^no notifications on this system/,
];
const text = (s) => s.replace(/\\\s*\n\s*/g, "").replace(/\\"/g, '"').replace(/\{[^{}]*\}/g, "7");
const said = [];
for (const [f, t] of Object.entries(core)) {
  for (const re of [/(?:bail!|anyhow!|\b(?:Err|Failed)\(\s*format!)\(\s*"((?:[^"\\]|\\.|\\\n)*)"/g, /\b(?:Err|Failed)\(\s*"((?:[^"\\]|\\.)*)"/g, /\.context\(\s*"((?:[^"\\]|\\.)*)"/g, /with_context\(\|\|[\s{]*format!\(\s*"((?:[^"\\]|\\.|\\\n)*)"/g]) {
    for (const m of t.matchAll(re)) said.push([f, text(m[1])]);
  }
  for (const [, name] of t.matchAll(/\bbail!\(([A-Z_]+)\)/g)) {
    const m = t.match(new RegExp(`const ${name}: &str = "((?:[^"\\\\]|\\\\.)*)"`));
    said.push([f, m ? text(m[1]) : name]);
  }
  // The text of an `ensure!` is its last one: what it checks may have some too.
  for (const m of t.matchAll(/\bensure!\(([\s\S]*?)\);/g)) {
    const last = every(m[1], /"((?:[^"\\]|\\.|\\\n)*)"/g).pop();
    if (last) said.push([f, text(last)]);
  }
}
for (const m of read(`${CORE}/a11y_linux.py`).matchAll(/return "([A-Za-z][^"]{14,})"/g)) said.push(["a11y_linux.py", m[1].replace("%s", "x")]);
if (said.length < 60) wrong("tools/strings-check.js cannot read the service's errors any more");
const words = (table, e) => table.some(([re]) => re.test(e));
const quota = USAGE_ERRORS.slice(0, -1), update = UPDATE_ERRORS.slice(0, -1); // the last line takes all
// What an update stops at that « The installer stopped before the end » says well enough.
const PLAIN = [/^the installer |^curl or wget|^not found:|^the release has no checksum|is already installed, newer|^Claude Bascule 7 is not installed: |extension's folder could not/];
const ofUpdate = (f) => /\/(updates?|net)\.rs$|\/update\//.test(f) || f.startsWith("dist/");
for (const f of ["dist/install.sh", "dist/install.ps1"]) {
  // What it fills in is a 7, as for the service; a reason between brackets is a `why` or a `what`.
  const bare = (s) => s.replace(/\$\((?:[^()]|\([^()]*\))*\)|\$\{[^}]*\}|\$\w+/g, "7").replace(/`"/g, '"');
  const t = read(f), fails = [...t.matchAll(/^(?!\s*#).*?\bfail \d+ (?:"((?:[^"\\`]|[\\`].)*)"|'([^']*)')/gim)].map((m) => bare(m[1] ?? m[2]));
  const whys = [...t.matchAll(/^(?!\s*#).*?\bwhy = ?'([^']+)'|^(?!\s*#).*?\bwhy="([^"$]+[^"]*)"/gim)].map((m) => bare(m[1] ?? m[2]));
  if (fails.length < 12 || !whys.length) wrong(`tools/strings-check.js cannot read the reasons of ${f} any more (${fails.length}, ${whys.length})`);
  const key = (e) => UPDATE_ERRORS.find(([re]) => re.test(e))[1];
  for (const e of fails) {
    said.push([f, e]);
    // Whatever the reason it quotes, the sentence keeps its words.
    for (const why of whys) for (const full of [e.replace("(7)", `(${why})`), e.replace(/: 7$/, `: ${why}`), e.replace(/, but 7$/, `, but ${why}`)]) if (key(full) !== key(e)) wrong(`${f}: « ${full} » says « ${EN[key(full)]} » and « ${e} » says « ${EN[key(e)]} »`);
  }
}
for (const [f, e] of said) {
  if (/^7*$/.test(e.replace(/[\s:]/g, ""))) continue; // another error, passed on
  if (INTERNAL.some((re) => re.test(e))) continue;
  if (ofUpdate(f) ? !words(update, e) && !PLAIN.some((re) => re.test(e)) : !words(ERRORS, e) && !words(quota, e)) {
    wrong(`${path.basename(f)}: « ${e} » has no words of its own: ${ofUpdate(f) ? "UPDATE_ERRORS" : "ERRORS"} in app/ui/i18n.js, or ${ofUpdate(f) ? "PLAIN" : "INTERNAL"} here when ${ofUpdate(f) ? "« The installer stopped » says it" : "nobody can meet it"}`);
  }
}
// ---------- the Log ----------
// Each event the service journals has words in the Log, or is one that `journal.rs` leaves out.
const FILE_ONLY = every((core[`${CORE}/journal.rs`].match(/const LEFT_OUT: &\[&str\] = &\[(.*?)\];/s) || ["", ""])[1], /"([a-z_.]+)"/g);
const kinds = new Set(every(all, /(?:\b\w*(?:event|note|log)\(\s*(?:&?[\w.]*paths\w*(?:\(\))?,\s*)?|push(?:_back)?\(\s*\(?\s*)"([a-z_]+(?:\.[a-z_]+)*)"/g));
for (const [, a, b] of all.matchAll(/let kind = if \w+ \{\s*"([a-z_.]+)"\s*\} else \{\s*"([a-z_.]+)"/g)) kinds.add(a).add(b);
if (kinds.size < 30) wrong("tools/strings-check.js cannot read the service's events any more");
const told = new Set(every(body(app, "function evText("), /case "([a-z_.]+)"/g));
for (const k of kinds) if (!told.has(k) && !FILE_ONLY.includes(k)) wrong(`the event ${k} has no words in the Log: evText in app/ui/app.js, or LEFT_OUT in journal.rs`);

// Claude in Chrome's buttons, as the guided move names them: they are the ones Claude Bascule presses.
const pages = core[`${CORE}/pages.rs`];
for (const [k, name] of [["cic_out", "LOGOUT"], ["cic_in", "SIGNIN"], ["cic_allow", "APPROVE"]]) {
  const there = every((pages.match(new RegExp(`const ${name}: &\\[&str\\] = &\\[(.*?)\\];`, "s")) || ["", ""])[1], /"([^"]+)"/g);
  for (const l of LANGS) if (!there.includes(I18N[l][k])) wrong(`${l}.${k}: « ${I18N[l][k]} » is not a button of pages.rs's ${name}`);
}

for (const p of problems) console.log(p);
console.log(problems.length ? `${problems.length} problems` : `OK: ${Object.keys(EN).length} texts of the window and ${Object.keys(service).length} of the service, in ${LANGS.length} languages; ${said.length} errors.`);
process.exit(problems.length ? 1 : 0);
