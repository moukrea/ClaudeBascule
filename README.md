<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/header-dark.png">
    <img src="assets/header-light.png" alt="Claude Bascule" height="72">
  </picture>
</p>

<p align="center">
  <b>Claude Bascule is an independent, free and open-source tool. It is not made by Anthropic,<br>
  not affiliated with Anthropic, and not endorsed or sponsored by Anthropic.</b><br>
  <sub>Claude and Claude Code are trademarks of Anthropic.</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshot-dark.png">
    <img src="assets/screenshot-light.png" alt="Claude Bascule: three accounts with their quotas" width="860">
  </picture>
</p>

If you use several Claude accounts with Claude Code, Claude Bascule moves Claude Code to another
account **before** you hit a usage limit, and gets the work a limit interrupted going again.

- **Automatic switch**: when the account in use nears a limit (95 % by default), Claude Code moves
  to the account your sessions can go on with for longest, or to the next one in your order. They
  follow at their next message.
- **All your quotas at a glance**: 5-hour, weekly and per-model limits of every account, and the
  resets Anthropic offers you.
- **Offered resets, used when they serve**: in one click, or by themselves when no account has quota
  left, if you say so.
- **Switch by hand** whenever you like, in one click.
- **A limit does not stop you**: the request it refuses goes again on the next account, in the same
  turn. The agents of a workflow go on too.
- **Interrupted sessions go on by themselves** once an account has room, with a message of your choice,
  or in one click if you prefer to be asked. Both through Claude Bascule's mod for Claude Code.
- **Everything adjustable**: thresholds, delays, the order of accounts, notifications, theme,
  language (English, French, German, Spanish, Italian, Portuguese).
- **Updates itself**: a new version installs on its own, within a few hours, once nothing is under
  way (a switch, a sign-in), or when you click **Update**. One that does not work on your computer
  gives way to the version you had, by itself. **Settings → About** turns updates off.

Your sign-in tokens stay on your computer. Claude Bascule only talks to Anthropic to read quotas and to
use a reset you were offered, as Claude Code does.

## Install

You need [Claude Code](https://docs.anthropic.com/claude-code) installed.

**macOS and Linux**: open a terminal and run

```sh
curl -fsSL https://github.com/moukrea/ClaudeBascule/releases/latest/download/install.sh | sh
```

**Windows**: open PowerShell and run

```powershell
irm https://github.com/moukrea/ClaudeBascule/releases/latest/download/install.ps1 | iex
```

The same command updates Claude Bascule. It installs for your user only (no administrator rights),
starts with your session, and starts again by itself if it ever stops.

> Linux: x86_64 with glibc 2.34 or later (Debian 12, Ubuntu 22.04, Fedora 35, RHEL 9 and newer; not
> Alpine), and WebKitGTK 4.1 for the window (present on most desktops; the installer tells you if it is missing).
> WSL: run the Linux command inside the distribution, where Claude Code runs. Without systemd there, your
> first Claude Code session starts Claude Bascule, once its mod is installed.
> macOS: the app is not notarised by Apple; installing with the command above avoids the warning.

## First steps

1. Open **Claude Bascule**. The account Claude Code is signed in with is already there.
2. Click **Add an account** and sign in to each of your other Claude accounts in your browser. If
   Claude Code was signed in with none, it uses the first one you add.
3. That's it: automatic switching is on (the lightning toggle at the top).

If your Claude Code keeps its files elsewhere than in `~/.claude` (you set `CLAUDE_CONFIG_DIR`), run
`bascule status` in a terminal where it is set, before you add an account: Claude Bascule switches that
Claude Code from then on. Once it has switched the one in `~/.claude`, the command prints the line to put
in its settings instead; the account in use in `~/.claude` stays signed in there, and you sign it in
again. Claude Bascule switches one folder. If you had one per account, behind aliases, start plain
`claude` from now on: a session started in another folder does not follow.

A Claude Code sign-in lasts about 30 days, using it does not extend it, and Anthropic only gives a new
one to somebody who signed in to claude.ai recently. So on each of your computers, each account needs
one sign-in to claude.ai about once a month; with its Connector in your browser (below), Claude Bascule
does the rest:

- Each time you sign an account in to claude.ai, for whatever reason, its Claude Code sign-in is made
  again behind your page. Nothing is asked.
- Otherwise, three days before the first sign-in ends, one notification says how many accounts to sign in
  again on that computer, and before when. Its button, an account's card, the window's or the Connector's banner, or
  `bascule renew`, opens one small window in your browser (which opens if it is closed) on claude.ai's
  sign-in, with the address filled in. You sign in; the next account that ends within ten days follows,
  so that they all end together, a month later; then claude.ai goes back to the account it was on. A bar
  over the page lets you skip an account; closing the window stops there.

An account whose sign-in ended counts as signed out and is never switched to. When it is the one Claude
Code uses, Claude Code is signed out: with automatic switching on, Claude Bascule moves it to another
account. Without the Connector, the same buttons sign the account in by hand.

An account whose plan ended, or whose payment is late, is left the same way: Claude Code cannot use it, so your
sessions go on with another one, and Claude Bascule takes it back by itself once it is paid.

Claude Code holds a session whose account changed since it started, until you say whether it
goes on with the new one, which then receives its history. Claude Bascule answers yes for your
listed accounts, so a switch never stops a session: **Settings → Switching** turns this off.

## Use the resets Anthropic offers

Anthropic sometimes offers an account a reset: its week, its five hours or a model's week start again from
zero at once. Each account's card shows those it has. **Use**, on the card of an account at its limit or in
the list behind the gift, uses one after a confirmation: what starts again, how many are left, until when,
and what you would lose when the account still has quota. So does `bascule reset <account>`, and, on Linux,
the button of the notification that says a limit is near.

**Settings → Accounts → Use offered resets** says when Claude Bascule uses one by itself:

- **When I ask** (what it does unless you choose otherwise): never.
- **When no account has quota left**: once a session needs an account and none has room, the reset that
  ends first is used, and your sessions go on. Not when an account is back within half an hour.
- **As soon as an account reaches its limit**: its own reset first, before switching to another account.

With the last two, a reset about to end is not lost: it is used in its last day once the limit is reached,
in its last 12 hours from 80 % on. Each use is told, with how many are left.

A reset that was used cannot be taken back, so Claude Bascule never risks a second one: it reads the account
right before, asks for one at a time, and when Anthropic's answer is lost, finds out what became of it from
the account's quotas before anything else, even if the computer stopped meanwhile.

## Resume sessions after a limit: the Claude Code mod

Claude Bascule works on its own: it reads every account's quotas from Anthropic (the account in
use every 5 minutes, more often as it fills up) and switches before a limit stops your work.

It installs its mod for Claude Code by itself (Claude Code 2.1.333 or later), and tells you so
once. In each Claude Code session of a terminal, the mod:

- holds a request that a usage limit refuses, while Claude Bascule takes Claude Code to an account that
  has room, and sends it again: the turn goes on as if nothing had happened, and none of your agents is
  lost. It does the same when the account's sign-in or its plan ends. (With **Settings → Resume → Resume
  without asking** off, a session waits for your word, and only its agents go on.)
- lets per-model limits (a model's weekly limit) count only for models your sessions are using;
- when no account has room, gets the session going again with your message as soon as one does, be it
  minutes or days later, across restarts and updates. **Settings → Resume** has it ask you first instead. The
  message never goes over a running turn, a question Claude Code is asking you, or a prompt you are
  typing; it is tried again until Claude answers, and Claude Bascule tells you if it gives up. A
  session you went on with, interrupted or dismissed is left alone. One you open again more than a
  day after its limit waits for your word;
- does the same for a session an outage cut (no network, Anthropic's servers in trouble, a computer that
  slept) or a sign-in that ended, once Claude Code has stopped trying by itself: it goes on as soon as the API
  answers again, or with another account;
- says, when an account switch comes in the middle of a conversation, which account it goes on with and how much of it
  Claude had to read again there (see [Questions](#questions));
- keeps Claude Code's usage-limit menu ("What do you want to do?") from holding the session when
  Claude Bascule takes the limit on: the session shows what happens instead. Typing
  `/rate-limit-options` yourself still opens the menu. A menu that is open waits for you: the session
  resumes as soon as you close it, and the app says so meanwhile.

The mod is installed with Claude Code's own plugin command, for your user only, and follows the
app's updates, in the sessions already open too. It never reads your sign-in. **Settings → Claude
Code** shows its version and the sessions connected, and removes it for good. A session marked
"older mod" was opened under an earlier Claude Bascule: start it again, or type `/reload-plugins` in
it, to give it all of this. The Claude Code dot at the top of the window shows how many sessions are
connected.

## claude.ai in your browser (optional)

Claude Bascule can switch claude.ai in Chrome, Edge, Brave or Chromium along with Claude Code,
or on its own from an account's menu. It needs its small companion extension,
**Claude Bascule Connector**, installed once:

1. Open **Settings → Browser** in Claude Bascule: it shows the extension's folder for the browser
   you pick (Chrome, Chromium, Brave, Edge or Vivaldi; on Linux, Flatpak installs too, each with
   its own copy of the extension).
2. In the browser, open `chrome://extensions`, turn on **Developer mode** (and leave it on: the browser
   stops the extension without it), click **Load unpacked** and choose that folder.
3. Sign each account in to claude.ai once in that browser (the button **Sign in in the browser**
   opens the page). Claude Bascule keeps each session in its private folder, like the tokens.

The extension follows Claude Bascule's updates by itself: each update rewrites its folder, and
the extension reloads its new code. Its toolbar button (pin it from the puzzle-piece menu) opens a
small Claude Bascule, even with the window closed: your accounts and their quotas, switching,
the sessions to resume, and the automatic switch.

claude.ai changes account while you are not using it: with one of its pages in front of you, it waits
until you leave it. A page where you typed something is not loaded again. Where you sign in to claude.ai
yourself, it stays until the next switch, and an account that is not in your list is never taken away.

The Claude in Chrome extension keeps its own sign-in, and Claude Code's browser tools only reach
it when it is signed in with the same account. Claude Bascule moves it to the new account by itself, when
one of your sessions uses it (it did in the last day, or is about to: its call then waits a few seconds). It
presses the extension's buttons through your system's accessibility like a screen reader: a window with its page
opens for a few seconds, once you have not typed for a moment. It is signed out only when your claude.ai session
for the new account is known to work.

Signing Claude in Chrome out also removes the shortcuts and scheduled tasks saved in it. So
Claude Bascule does not do it for nothing: a Claude in Chrome that follows claude.ai's account by itself, as its
recent versions can, is not signed out (claude.ai switches with it), and one no session uses stays where it is until
one does, or until you press **Move it now** in **Settings → Browser**. When a move fails all the same, it is signed
in again on the account it was on, and tried again a minute, then five minutes later. After three failures the next try
is yours to ask for, and a notification says so. Nothing to set up at a switch:

- **Windows**: nothing to set up.
- **Linux**: nothing to set up either, on a desktop that has Python 3 with its GLib bindings (`python3-gi`,
  `python3-gobject`) and `at-spi2-core`, as GNOME and KDE do. A Chrome that was already open when Claude Bascule
  was installed, or that a program started apart from your desktop, has to start again once: Claude Bascule asks,
  and **Restart Chrome** does it on your click; the tabs come back. It never closes Chrome by itself.
- **macOS**: only you can allow Claude Bascule to use the accessibility. The first time it is
  needed, Claude Bascule asks once (a notification and macOS's prompt, or **Settings → Browser →
  Allow**), then moves Claude in Chrome as soon as you allowed it. macOS ties that permission to one
  version: after an update Claude Bascule asks again. Remove its old line from the list (**−**) first:
  ticking it again is not enough.

A move that cannot run yet (Chrome closed or started before its accessibility was on, the screen locked,
claude.ai in use) waits and runs at the next chance: **Settings → Browser** says what it waits for. One that
failed is tried again by itself. The only other thing Claude Bascule may ask, once per account: to sign that
account in to claude.ai in Chrome, when no session is saved for it or claude.ai no longer accepts the saved
one. It then finishes on its own.

## Artifacts follow the switch (optional)

An artifact belongs to the account that published it. Turn on **Republish the artifacts with each
switch** (the page icon next to the accounts' title, or Settings → Switching): after each switch,
the pages the open sessions published under the previous account are published again under the new
one, from their files on your computer, by Claude Code itself. It asks no model anything, so it uses
none of the new account's usage limits; each copy counts in that account's artifacts of the day. Each
account has a page once: when you come back to one, its own link gets what changed meanwhile, unless others
may see it there: that is then yours to decide. A copy is private and has its own link, which its session goes on with; the
comments, the earlier versions and the sharing stay with the first one. The Log lists the new links,
and the pages that could not follow with the reason (a file that is gone, a page made from a claude.ai
template or that keeps data there). It needs the Claude Code mod, which is how Claude Bascule sees the
open sessions.

## Back up your accounts

**Settings → Accounts → Export all accounts** (or **Export this account** in an account's menu)
saves a JSON file in your Downloads folder: each account with its name, icon, place in the
rotation, claude.ai session and Claude Code sign-in. **Import a backup** (same place, or in
**Add an account**) adds the accounts that are missing and never overwrites what is already here.

The file holds those accounts' sign-ins: keep it like a password. An import puts an account's
Claude Code sign-in back when it has none on this computer (or one that ended), tries it, and says what it
found; on a computer where Claude Code was never signed in, Claude Code then uses one of the accounts, with
nothing else to do. The claude.ai session only comes back
on the computer that made the backup: claude.ai refuses a session moved to another browser, so
on another computer sign the account in to claude.ai once there. Claude Code renews its sign-in every
few hours and each renewal retires the previous one: the sign-in in a backup works as long as it
was not renewed since the export (the import says when it was), and when two computers hold the same one,
the first to renew keeps it and the other has to sign in again. From a terminal: `bascule export` and
`bascule import <file>`.

## Uninstall

- **Linux**: `~/.local/bin/bascule uninstall && rm -rf ~/.local/bin/bascule ~/.local/bin/bascule-app ~/.local/share/claude-bascule ~/.config/systemd/user/claude-bascule.service ~/.config/autostart/claude-bascule-service.desktop ~/.local/share/applications/claude-bascule.desktop`
- **macOS**: `~/.local/bin/bascule uninstall && rm -rf ~/Applications/Claude\ Bascule.app ~/Applications/.claude-bascule ~/Library/LaunchAgents/io.github.moukrea.claudebascule.plist ~/.local/bin/bascule`
- **Windows**: in PowerShell `& "$env:LOCALAPPDATA\Programs\ClaudeBascule\bascule.exe" uninstall; if ($?) { Get-Process bascule -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep 1; Remove-Item -Recurse "$env:LOCALAPPDATA\Programs\ClaudeBascule", "$([Environment]::GetFolderPath('Programs'))\Claude Bascule.lnk" }`

`bascule uninstall` stops the service and takes out what Claude Bascule put in your browsers, your desktop and Claude
Code (its mod); its programs are only removed once that worked, and it says what did not.
Your settings and the saved accounts stay in a private folder ([docs/internals.md](docs/internals.md#folders))
until you delete it.

## Questions

- **How do I stop it?** To pause the automatic switch, use the switch at the top of the window. To stop
  the service itself on Linux: `systemctl --user stop claude-bascule` until your next session, or
  `systemctl --user disable --now claude-bascule` for good. On macOS:
  `launchctl disable gui/$(id -u)/io.github.moukrea.claudebascule`, then the same with `bootout`. On
  Windows: turn it off in Settings > Apps > Startup, then end it in the Task Manager. On macOS and
  Windows a service that is only ended is started again.
- **Is it allowed?** Claude Bascule switches between accounts that are yours; check that your use
  of several accounts follows [Anthropic's terms](https://www.anthropic.com/legal).
- **What does "Claude can't use thinking from another organization" mean?** Claude Code says it when a conversation
  goes on with another account, with the latest models. It is normal, and nothing is lost for good: Claude reads that
  conversation again once, which takes some of the new account's quota (a long one is a few hundred thousand tokens),
  without its earlier thinking. Anthropic lets only the account that thinking was written on read it. Everything
  written in the conversation is still there, and the thinking can be read again once Claude Code is back on that
  account. In a session that was open during the switch, the mod adds a line that says which account it is, and what
  was read again.
- **Can another program trigger a switch?** A proxy in front of Claude Code can report a refused
  request with `bascule limit`, and `bascule usage --json` gives the quotas: see
  [For other programs](docs/internals.md#for-other-programs).
  [Claude Passerelle](https://github.com/moukrea/ClaudePasserelle) does it when you turn on
  **Settings → Integration → Claude Bascule** there: when Anthropic refuses a request for a usage
  limit, Claude Bascule switches to the next account.
- **Something is wrong?** [Open an issue](https://github.com/moukrea/ClaudeBascule/issues).
- **Want to help?** See [CONTRIBUTING.md](CONTRIBUTING.md).

MIT licence. Account icons from [Lucide](https://lucide.dev) (ISC licence).
