// On claude.ai's pages: says when the organization of claude.ai's session changed, when the page loads and
// when it gets the focus.
"use strict";
let last;
function tell(always) {
  const org = (document.cookie.match(/(?:^|;\s*)lastActiveOrg=([^;]+)/) || [])[1];
  if (!always && org === last) return;
  last = org;
  chrome.runtime.sendMessage({ type: "site" }).catch(() => {});
}
tell(true);
addEventListener("focus", () => tell(true));
cookieStore.addEventListener("change", (e) => { if ([...e.changed, ...e.deleted].some((c) => c.name === "lastActiveOrg")) tell(false); });
