# Rules for agents working on Claude Bascule

- Write code comments, documentation and commit messages in English. User-facing strings go
  through `app/ui/i18n.js` (six languages) or the daemon's `tr()`; never hard-code one language.
- **Tokens never leave their place.** Never print, log, commit or send an access or refresh token.
  Show a short SHA-256 fingerprint instead (`store::fp`). `.gitignore` blocks credential files; do
  not weaken it.
- **One live copy of each refresh token.** Copying a refresh token creates two holders; the first
  to refresh invalidates the other. Move tokens, never duplicate them.
- **Tokens move only through `vault::switch` and `vault::place`**, under Claude Code's own locks
  (`claude_locks.rs`), with their trace in `switch.json`. Whose tokens a place holds is read from the
  tokens themselves (`vault::active_account`), never from `.claude.json` alone. Never end a Claude Code
  that may be refreshing a token, never run two refreshes in a row, never hold a lock around a run of
  Claude Code or a request. A `claude` command run in Claude Code's own place either reads no sign-in
  (`CLAUDE_CODE_SIMPLE=1`, the plugin commands), waits for the refresh's answer (`vault::refresh`), or
  runs only while the token there is good for 15 minutes more (`claude auth status`, `daemon/auth.rs`).
  A change there runs `vault/sim.rs` with many orders
  (`BASCULE_SIM_RUNS=50000 cargo test -p bascule-core --lib vault::sim`).
- **Backups** (`backup.rs`, written 0600 on the user's request) carry the claude.ai session and
  Claude Code's live sign-in. An import never overwrites what a machine already has, and tries a
  sign-in before it says that it is restored; restoring one on another computer makes a second holder,
  which the import report says (the owner chose this: the first to renew keeps it).
- **A claude.ai session stays in the browser that signed in.** claude.ai refuses a session copied
  into another browser (`account_session_invalid`, seen on 2026-11-24) and that browser ends up
  signed out. Backups restore it only on the computer that made them; never copy one elsewhere.
- **Flatpak browsers get their own socket, which answers the browser's methods only**
  (`control::browser_may`: the Connector's `BROWSER_METHODS` and its popup's `POPUP_METHODS`, the
  same list the native messaging host allows): their sandbox must never reach the rest (tokens,
  exports, imports, account removal, sign-in: `popup.sign_in` only opens claude.ai's sign-in window
  in the browser, for the user). A popup method sends only what the popup shows
  (`popup::view`) and takes only narrowed parameters (`popup::call`). Never change a Flatpak app's
  permissions: Flatpak's file about it gets one variable of its environment from us, which opens nothing
  (`launcher::overrides`).
- **A sign-in that works is never replaced by one that does not.** A new one is made in a folder of its
  own; it reaches `vault::place` through `login::found`, `prove` and `place` only (`settle` for the three),
  once it is known to be the account's and Anthropic answered a request made with it.
- **No test starts a program of the user's**: neither Claude Code (`login::Program`), nor a browser, nor a
  notification (the service's `Hands`). What opens one refuses in a unit test (`platform::not_in_a_test`).
- **The browser is the user's.** It is opened on their click only (`opener.rs`), never closed nor started again,
  but on their click on « Restart Chrome » (`opener::restart`: SIGTERM, once). A window made in it is a `popup`:
  a normal one in a browser that has just opened takes the place of their last session. claude.ai is never taken
  from an account somebody is using, except in the window they asked for; it goes back to what it was, or where
  they put it since (`renew::finish_batch`), and their pages are not loaded again for a renewal or a move. A
  consent (Claude Code's, Claude in Chrome's) is pressed only when the page names the account; claude.ai's own
  sign-in is theirs alone, never worked around.
- **Claude in Chrome's Log out wipes what the person saved in it** (shortcuts, scheduled tasks). A move
  (`web/moves.rs`) looks first whom it is signed in with and lets it follow claude.ai by itself; it presses Log out
  only when they asked, or when a session needs it (`cic::Kept::used`), and reads whom it is on again right before,
  on the page of the very profile the Connector is in: the accessibility reads all of a browser's windows together.
  It is pressed only once claude.ai itself said that it takes the account's session; when the rest fails, Claude in
  Chrome is signed in again where it was (but for a captcha, below), and is not signed out twice for nothing
  (`Kept::tried`). The account's menu, which holds Log out, is open only while it is read: our window may have the
  keyboard. Never write in its storage, never give a site permission back.
- **A captcha is the person's to answer.** claude.ai's consent can ask for one (`Kept::check`): nothing here answers it,
  presses that page again, tries again without them, or tries to look like a person.
- **Nothing opens nor changes while they are on claude.ai or type**, however late it is, no browser is started for a move (`place.rs`),
  and what is missing is waited for, with a word for it (`cic::Wait`), never guessed: « sign in again » is said only
  when claude.ai said so. What is owed and where claude.ai goes back is written before anything changes.
- **Chrome is driven through the Connector and the system's accessibility only.** Never through its DevTools: the
  person has to allow that at each start of Chrome.
- **The accessibility helper (`a11y_linux.py`) makes plain D-Bus calls** and walks only the pages
  it needs. libatspi loads a whole application's tree first and hangs on a browser with many tabs.
  On Windows and macOS (`a11y_win.rs`, `a11y_mac.rs`) too, only the browser's windows are walked,
  down to the pages they show, never into the tab strip. Never change a macOS privacy setting:
  only the user grants the Accessibility permission. Never turn a screen reader's switch on, nor listen on the
  bus as an assistive technology does: each key of a GTK 3 program would then go through it (`a11y_ear.rs`).
- **A launcher the user wrote is theirs** (`launcher.rs`): its command is not taken apart, only preceded.
  What Claude Bascule puts in another program follows that program, and `leave.rs` takes it out.
- **Only `security` writes Claude Code's keychain items** (`keychain.rs`), their text on its standard
  input: written by any other program, Claude Code can no longer read them.
- **Windows' Credential Manager** (`credman.rs`): once Claude Code keeps its sign-in there, none is written
  to its file (`refuse_write`, asked by `Slot::ready_oauth` for every writer), and no Claude Code is run
  where it would move one there (`refuse_run`, asked by `renew` and `Login::start`). That account is in use and out of reach: never
  show it as signed out.
- **On Windows, Claude Code is started by `platform::claude`, never through `cmd`**: an argument would
  run as a command, and giving up on it would leave Claude Code running behind.
- **Run the Linux end-to-end tests only through `tools/cic-e2e-linux.sh`** (`--renew` for the sign-ins,
  `--moves` for what follows a switch in the browser, `--reach` for how the browser is reached): it gives them a
  home, a runtime folder, D-Bus session and accessibility bus of its own. `at-spi-bus-launcher` binds
  `$XDG_RUNTIME_DIR/at-spi/bus` in any session: started with the desktop's runtime folder, it takes the place of
  the desktop's own bus and breaks every app's accessibility until the user logs in again.
- **No start of ours ends their browser** (`opener::hand_over`): starting the program of a browser that runs hands
  it a page, and ends it with all its windows when it does not answer for 20 seconds. Open something in it
  through `opener` only, after asking the Connector when a move does it. Never start one for a move; close one on
  their click on « Restart Chrome » only.
- **`tools/winmac-e2e.py` works in the computer's own folders**: on a GitHub runner only, and it refuses elsewhere.
- **Artifacts are published by Claude Code, never by Claude Bascule** (`artifacts.rs`): a `claude -p`
  given no prompt, whose only add-on is `mod/pages`, calls Claude Code's own Artifact tool. No model is
  asked, so it costs the account no usage: keep it that way (the lab's `pages` scenario checks it).
  Never call an artifact API or the claude.ai connectors with an account's token.
- **An offered reset is the person's, and cannot be given back.** One is used on their word only: a click
  they confirmed, `bascule reset`, or the setting `use_resets` they chose (`ask`, never by itself, unless
  they did). Every use goes through `resets::Claim`: its id on the disk before the request leaves, the
  same id each time it goes again, the account's numbers read before each time, one claim at a time. A
  change there is tried in the lab (`tools/claude-lab/lab.py offered-reset reset-by-itself
  killed-in-a-reset`), never against Anthropic with a real account.
- **Never read quotas with an expired token**: Anthropic answers 429 to every later try for an
  hour. `vault::refresh` checks that Claude Code moved the expiry. The status line is not a source
  of quotas (it lags behind the account).
- **Never touch the real `~/.claude` (or the macOS keychain) during tests.** Use isolated folders
  through `BASCULE_CLAUDE_DIR`, `BASCULE_STATE`, `BASCULE_VAULT`, `BASCULE_CONFIG`. Record the
  fingerprint of the real credentials before and after any manual test and report a change.
- Only `claudeAiOauth` (credentials), `oauthAccount` and `approvedAccountMoves` (`.claude.json`;
  the latter only adds entries between listed accounts, `vault::approve_moves`) are ever written;
  every other key keeps its very text. Writes are atomic, private, under Claude Code's lock for that
  file, and never through a symlink.
- The Claude Code mod (`mod/`) is installed, updated and removed through Claude Code's own CLI
  (`claude plugin marketplace add`, `claude plugin install --scope user`, `claude plugin
  uninstall`): never edit Claude Code's settings or plugin files by hand. Install tests use a
  throwaway `CLAUDE_CONFIG_DIR` and `HOME` (`claude_mod.rs`), never the real Claude Code.
- Facts about Claude Code internals come from reading the installed bundle and change with updates:
  note the Claude Code version with any new observation in `docs/internals.md`. See for yourself in the
  lab (`tools/claude-lab/lab.py`): the real Claude Code, made-up accounts, no network, never the real
  `~/.claude`. What Claude Bascule relies on there gets a scenario.
- Session detection and resume go through the Claude Code mod (`mod/`, `claude_mod.rs`,
  `resume.rs`): it says with each report where the session stands, a limit that stopped it included,
  and submits the resume message with the mods API (`$.prompt.submit`): one message per stop and per
  conversation, never over a turn of the main loop, an open dialog or a prompt being typed. A stop
  ends with an answer of Claude's (never `busy`, a turn that merely started, or time) or by the
  person's hand, for good: a prompt of theirs, Escape, « Dismiss ». The transcript says which
  (`transcript.rs`), and is read before anything is sent; in doubt, the session is only shown. The
  only Claude Code menu it answers is the usage-limit menu Claude Code opens by itself, from a limit
  Claude Bascule takes on until Claude answers a turn (a `command.run` hook answering
  `/rate-limit-options` in its place); the one the person opens is theirs. The only prompt it drops
  is Claude Code's own late continue of a session it already had go on. A dialog that is open waits
  for the person, and the resume goes once it is closed. Never simulate keystrokes. The mod never
  reads credentials and no token passes through it; it reads the prompt box only to see that it
  changes or is emptied. What it says must stay readable by the service of another version, both
  ways: sessions stay open for days. Its tests run with `claude plugin test` in `mod/bascule`.
- **The page never rebuilds what the person is touching** (`app/ui`, the Connector's popup): describe the
  page from the state and let `draw()` (`dom.js`) change what differs; name repeated elements with
  `data-k`; take the element from `ev.currentTarget` in a handler. An action goes through `act()` with a
  `key` (its button waits meanwhile), a dialog that would lose something has `stays`. A new error of the
  service gets words in `ERRORS` (`i18n.js`), a new event words in `evText`, a new field the page reads goes in
  `tools/state-fields.txt`. The ring around a button is for whoever moves with the keyboard only (`.keys`).
  After a change there: `node tools/strings-check.js`, `tools/ui-behaviour.py`, `tools/ui-check.py --quick`,
  and `tools/sync-extension.sh` for the popup's copies.
- **The service never stops for good and never hangs unseen** (docs/internals.md, « The service »).
  Nothing slow runs in its loop (`daemon/turns.rs`): what waits for a program, a disk or the network
  runs on a thread (`alive::spawn`), or has a limit of seconds (`platform::output_within`); a loop
  silent for three minutes in one step ends the service. What threads share is behind `sync::Mutex`,
  a flag is a `sync::Raised`: a panic frees both. A file of its own is read with `kept::read`, never
  with an error that stops the service.
- **Tests and scripts end only the processes they started**, by their number. `pkill bascule` ends the
  service of whoever runs them.
- **An update never leaves a machine without its service** (docs/internals.md, "Updates"). The versions
  already out run the next release's `dist/install.sh` and `dist/install.ps1`: these stay plain `sh`
  and Windows PowerShell 5.1 (ASCII), check before they change anything, replace a program in one
  step, keep what they replace, and stop processes of this install only, by their number, never by
  name. Something added to what is installed goes in `put` (and before the extension's manifest).
  Run them only on a throwaway machine: `tools/update-lab.py` on a CI runner.
- PR titles follow Conventional Commits; every merge on `main` that changes what people run is released
  (CONTRIBUTING.md).
