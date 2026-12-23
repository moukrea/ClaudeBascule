# How Claude Bascule works

For contributors. Facts about Claude Code come from reading its installed bundle and from
observation (Claude Code 2.1.x, November 2026); they can change with any Claude Code update.

## Where Claude Code keeps an identity

| | Linux, Windows | macOS |
| --- | --- | --- |
| Tokens | `~/.claude/.credentials.json`, key `claudeAiOauth` | login keychain, service `Claude Code-credentials`, account `$USER` (JSON text) |
| Account | `~/.claude.json`, key `oauthAccount` | same |

- With `CLAUDE_CONFIG_DIR=<dir>`, the files are `<dir>/.credentials.json` and `<dir>/.claude.json`;
  on macOS the keychain service becomes `Claude Code-credentials-<first 8 hex of sha256(dir)>`.
- `.credentials.json` holds other keys (MCP logins under `mcpOAuth`): only `claudeAiOauth` is ever
  written, every other key is kept.
- A running Claude Code re-reads its credentials when the file's modification time changes, before
  its next request. A switch therefore reaches every running session at its next request.
- A refresh token serves once: each refresh returns a new one, which retires it. It must have **one**
  live copy: copying it makes two holders, and the first refresh invalidates the other. Claude Code
  saves the answer only if the token it sent is still in place, and drops it otherwise.

### Whose tokens they are

Since December 2026 a sign-in writes who it is for next to the tokens: `claudeAiOauth.accountUuid` and
`organizationUuid`, the same as in `oauthAccount`; a refresh keeps them and does not add them to an
older block. `.claude.json` names an account too, but every session rewrites that whole file, at times
from an older copy: seen a few hundred milliseconds after a switch, the old account's name was back
over the new account's tokens. So the account in use is the one whose tokens are in place
(`vault::active_account`): their own ids first, then what Claude Bascule itself put there last
(`switch.json`, below), then `.claude.json`. Its name is put right 3 and 10 seconds after a switch, and
whenever it stays wrong for five seconds (a `/login` writes the name first, the tokens a moment later).

### Claude Code's locks

Read in the bundle of 2.1.337 and observed with 2.1.341 to 2.1.355. A lock is a folder: made with
`mkdir` (it fails while another program holds it), its time touched every few seconds, removed after.
One left untouched for its time was abandoned, and the next program removes it and takes it.

| Lock | Held around | Abandoned after |
| --- | --- | --- |
| `<dir>/.oauth_refresh.lock`, then `<dir>.lock` (the one older versions know) | a token refresh, from before the request to the save | 60 s |
| `<dir>/.storage-write.lock` | each change of the credentials (inside the first two during a refresh) | 15 s |
| `<conf>.lock` (`~/.claude.json.lock`) | each change of the global config | 10 s |

`<dir>` is `~/.claude` or the `CLAUDE_CONFIG_DIR`; `<dir>.lock` stands next to its real path. A session
that finds a refresh under way waits about 17 s, then its turn fails (« another Claude Code process is
refreshing it »): an abandoned lock blocks every session for a minute. Each program reads the file
again once it holds the lock, changes it, writes a temporary file and renames it. The first folder a
Claude Code makes gets a time in whole milliseconds at once; every other one keeps the time `mkdir` gave
it until it is touched, some five seconds later.

Claude Bascule takes the same locks for each change it makes (`claude_locks.rs`), for the time of the
move only, and never around a run of Claude Code or a request. Its own carry a mark in their time, from
the first instant (made aside, then renamed to the lock's name if nobody has it): left by a program of
ours that was killed, they are removed at the service's next start instead of blocking the sessions.
Any other is Claude Code's, whatever its time, with Claude Code's own delays. A lock that looks abandoned
is watched for up to six seconds before it is taken over: when a computer wakes up every lock looks old,
and its holder goes on.

Without these locks, a switch during a refresh lost the outgoing account's sign-in (the answer was
dropped), and a credentials save under way put the old account back over the new one.

## The vault

Each account has its own `CLAUDE_CONFIG_DIR` under the state folder (`accounts/<id>`). The active
account's tokens live in Claude Code's own place; resting accounts' tokens live in their vault
directory. The files keep every key Claude Bascule does not change exactly as Claude Code wrote it.

A switch (`vault::switch`) holds the refresh and credentials locks of the three folders, then:

1. checks that it can be done: the incoming sign-in is usable and is that account's,
2. writes the new files next to the old ones, so that a full disk stops it here,
3. notes what is about to move in `<state>/switch.json`: accounts and fingerprints, never a token,
4. puts the outgoing tokens in the outgoing account's vault directory,
5. puts the incoming `claudeAiOauth` in Claude Code's place, and reads it back,
6. empties the incoming account's directory of that very sign-in (one live copy; a newer one that
   landed there meanwhile stays), and ends the note,
7. gives the locks back, and writes the incoming `oauthAccount` in `.claude.json` under its own lock.
   When that file cannot be written just then, the switch is done all the same, the event says why, and
   the name follows later: sessions go by the tokens.

Before all that, the approvals of "Sessions keep going on the new account" (below) must be in
`.claude.json`. Where one is missing and cannot be written (the file is a link, or mounted), a switch
would stop every open session on a question: it is refused, with nothing touched. At a limit, or once the
sign-in ended, they are stopped already: the switch is made, and each session asks before it goes on. An
empty file is waited for: the next session that saves anything writes it whole again. Claude Bascule
never writes through a link.

An error undoes what was begun. When the service is killed in the middle, `vault::heal` finds the note
at its next start and finishes the move or undoes it, from what each place holds. Every minute (ten on
macOS) it also looks for a second copy of a sign-in, a sign-in filed in another account's directory
(left by 0.18.1 and before), and one that waits in the active account's directory.

0.18.1 and before kept no note, and the sign-ins of before December 2026 do not say whose they are: after
the update, the first look asks that version's journal which account it switched to last, and the vault
which account's sign-in left its entry (`moves::put_by_an_older_version`), before it believes
`.claude.json`. `vault/older.rs` tries every state such a version can leave.

When Claude Code holds a lock for more than three seconds (a slow refresh), nothing changes and the
switch is tried again each second, for a minute and a half (`switch.waits` in the journal); the window
and the command line get their answer once it is done.

`vault/sim.rs` tries all this against a model of Claude Code: thousands of random orders of switches,
refreshes, sign-ins and config writes, with kills and failing writes at any step.

Resting tokens are refreshed by Claude Code itself, run with that account's `CLAUDE_CONFIG_DIR` when
less than five minutes are left (earlier it does nothing). What each command does, observed with
2.1.341 to 2.1.355 against a stand-in for the token server:

- `claude mcp get <a name nobody has>` looks at the account's claude.ai connectors, so it refreshes
  the token first, saves it, and ends in about a second; it waits up to 30 s for a slow answer and
  starts no MCP server. This is the one used, in Claude Code's own place too, where no session may
  have worked for hours.
- `claude mcp list` refreshes it as well, then waits for each connector (a minute with dead ones) and
  starts the user's servers. Tried once in the vault entry where the first changed nothing, the next
  time.
- `claude auth status` ends after 8 seconds or less, answer or not: sent then, the new token is lost.
  Never used.
- `claude plugin …` does the same behind any of its commands, in Claude Code's own place, at each start
  of the service. Claude Bascule runs them with `CLAUDE_CODE_SIMPLE=1` (`claude_mod.rs`): Claude Code
  then never reads the sign-in, and the commands give the same answers.

A refresh is not asked for when the result could not be saved (a full disk: Claude Code does not look
first), nor a second time right after one that changed nothing; the service does not ask for one either
while Anthropic does not answer. It is over once the new token is in place and its locks are given back,
whatever the command goes on with. The process is in a group and a systemd scope of its own (one that a
logout lets finish): neither a restart of the service nor a deadline ends it between the answer and the
save.

Claude Bascule checks that the expiry moved and never reads quotas with an expired token: Anthropic
answers those with 429s (`Retry-After: 3600`) on every later try, which is how quota reads stalled for
days in December 2026. Signing in runs `claude auth login --email <email>` in a folder of its own
(« Where a new sign-in lands », below).

### A sign-in lasts about 30 days

Observed with Claude Code 2.1.352 (December 2026, four accounts):

- `claudeAiOauth.refreshTokenExpiresAt` is the sign-in time plus 30 days (plus 27.6 for one of
  them), and a refresh keeps it (each refresh changes the refresh token, not that date). Only a new
  sign-in (`claude auth login`) gives more time.
- Once that time passed, Claude Code (run there by a refresh in a vault entry) rewrote the block:
  `accessToken` and `refreshToken` removed, `expiresAt: 0`, a new key `loginEnded: "time_limit"`;
  `refreshTokenExpiresAt`, `subscriptionType`, `rateLimitTier`, `scopes`, `accountUuid` and
  `organizationUuid` kept.
- In the lab (below): that date is the sign-in's answer (`refresh_token_expires_in`). Claude Code acts on
  the end when the server refuses a refresh (`400 invalid_grant`): it empties both tokens, and adds
  `loginEnded` only when the date passed. An open session then says "Login reached its time limit · Please
  run /login" and sends nothing; it works again at its next message once a switch brought another account.

A block with `loginEnded`, without a refresh token, or whose refresh expiry passed is no usable
sign-in (`store::sign_in_ended`; the reason is `loginEnded`'s value, `time_limit` for an expiry
Claude Code has not acted on yet, or `no_refresh_token`). Its account is signed out, with the
reason in `AccountState::ended`, in the service's and the popup's views and in `bascule status`:

- `vault::switch` refuses to move it into Claude Code's place (that would sign Claude Code out);
  the automatic switch, the popup and the app never offer it. Claude Code is not run for it, its
  quotas are not read, and the numbers read before are dropped.
- When it sits in Claude Code's place (the active account), Claude Code is signed out. With the
  automatic switch on, the service switches to another account (reason `signed_out: <reason>`);
  the switch checks the ended block in to the account's vault entry, unless a new sign-in is
  already there.
- Its card says the sign-in ended and offers the sign-in.

From `refresh_days_before` days before the refresh expiry (3 by default), the card says by when to
sign in again (`renew_by` in the service's view) and offers it.

#### Where a new sign-in lands (`login.rs`, `daemon/signin.rs`)

`claude auth login` runs in `accounts/.signin-<id>` (`Paths::signin_slot`), whether by hand, from
`bascule login` or renewed: what the account has stays untouched meanwhile. The service runs one at a time
(`WebHub::signing`). A finished one takes the account's place in three steps, and only so (`login::settle`
does the three at once for the command line without the service):

1. `login::found`: the folder holds a usable sign-in of that account: its own address, and the
   organization known here (`vault::not_theirs`: the same address can have two, with other limits and
   other people). Any other one is thrown away and reported, however it was made.
2. `login::prove`: the account's quotas are read once with it, beside the service's loop. Anthropic refused
   it (401): it is thrown away, the account keeps what it had, and that counts as a failed renewal. Nobody
   can say (no network, a proxy, a 429): it waits in its folder and is tried again after 1, 5, 15 minutes,
   then every hour, one account at a time; the card says it is being checked. An account with nothing
   usable left takes it unchecked: there is nothing to lose.
3. `login::place`: `vault::place` moves it where the account's tokens belong at that moment, under Claude
   Code's locks and with its trace, as a switch does: Claude Code's place for the active account (running
   sessions take it at their next request), its vault entry otherwise. Accepted by Anthropic, it takes the
   place of a sign-in that ends later too, which may have been revoked without a sign of it here; not that of
   the same one used there since, nor of a `/login` made a moment after it. While Claude Code renews the
   token there, it is tried again every few seconds, without another check.

A folder a stopped service or a terminal left is taken a minute after it was made, an unfinished one is
cleared after an hour, that of a renewal that failed at once, and that of an account no longer listed
within a minute. A sign-in an older version left in the active account's vault entry (`vault::waiting`) takes
the same steps from there. `bascule login` runs outside the service: while its folder is there (15 minutes
after its last change), the service does not renew that account by itself, which would empty it.

#### What Anthropic asks before it lets Claude Code in

Claude Code's sign-in page is claude.ai's consent, so it needs a claude.ai session, and a recent one.
Seen on the real pages on 22 December 2026 (Claude Code 2.1.352, Chrome 159):

- With sessions signed in to claude.ai 27 days and more before, for four accounts of four, the page
  led to `https://claude.ai/login?reauth=…&from=…&email=…`: claude.ai's sign-in, with the address filled in,
  which goes back to the consent (`from`) once signed in. The session itself still worked for claude.ai.
- With a sign-in made a moment before, the consent showed at once, took the Connector's scripted press, and
  Claude Code had its new sign-in 22 seconds after the claude.ai one.

How recent a claude.ai sign-in must be is not known: each try writes how old it was in the journal
(`web_age_h` in `renew.done` and `renew.again`), and `Recent` in `renewals.json` keeps the oldest one that was
accepted and the youngest one that was not (27 days until it learns better): no try is made past that age.
Nobody can answer that sign-in page but the user. So the product is: **one claude.ai sign-in a month for
each account on each computer, everything else by itself.**

#### Renewing by itself (`renew.rs`)

What is tried without the user (`renew::by_itself`), in an open browser only, one account at a time,
the active one last, and never by taking claude.ai away from an account somebody is using: nobody is at the
computer, or claude.ai is on that account already.

- **fresh**: the user has just signed the account in to claude.ai, for whatever reason (a session the
  Connector had not seen, after one of claude.ai's sign-in pages was open), and its Claude Code sign-in is
  more than a day old, or ended. claude.ai is on it then: at once and without a word, 30 more days for
  nothing.
- **quiet**: once for each claude.ai sign-in, half way between the ages known to be accepted and refused
  (13.5 days at first). Accepted, it moves the end, and teaches how old a sign-in may be.
- **due**: in its last days, or ended by its time (never one the user signed out of).

`reauth` is a cause of its own (`cic::Cause::Reauth`): the saved session is kept, and nothing is tried
again before a new claude.ai sign-in of that account. Any other failure is tried again after 1, 5, 15, 60
minutes, then every 6 hours, and at once when the Connector connects, Chrome comes back on the
accessibility bus or DevTools is allowed. The setting `auto_renew` turns all of this off.

What a renewal does (`renew::start`), never during a Claude in Chrome move or a sign-in by hand:

1. claude.ai in the browser is put on the account's saved session (`web-session.json`), by the Connector
   (`renew_put`). What claude.ai was on is noted first (`renew_back`, written in `renewals.json`).
2. `claude auth login --email <email>` runs in the account's sign-in folder with `BROWSER` set to
   Claude Bascule's own program and `BASCULE_LOGIN_URL_TO` to a private file in the state folder: started
   that way, the program writes the address there and exits (`login::take_url`), so nothing opens. An
   address without Claude Code's client id is refused.
3. The Connector opens the page in a tab behind the user's and presses **Authorize** itself
   (`renew_consent`, `chrome.scripting` in the claude.ai page), only when the page names the account's whole
   address at that moment. A page that takes real presses only is left to the next ways: Chrome's DevTools
   on a connection Chrome already allowed, then the system's accessibility (`a11y_flow.rs`,
   `a11y_linux.py`), which presses the page of the sign-in under way only (its `state`). Both stay as long
   as they cost nothing to keep true: when a month of journals shows that they never serve for a sign-in
   (`way` in `renew.done`), they go, and so do the quiet tries if none was ever accepted.
4. Claude Code finishes by itself; its new sign-in takes its place as any other (above).
5. Once nothing else is to renew, claude.ai goes back to what it was, or to where the user put it meanwhile
   (a sign-in on a page of their own, « Switch claude.ai here », a switch that claude.ai follows), and the
   pages opened for it close (`renew_end`). The way back is kept until the Connector says it did it, nothing
   else starts in the browser before, and a service that restarts in the middle does it first. The user's own
   claude.ai pages are not loaded again, unless the account changed or the browser was closed meanwhile.
   An account outside the list has no copy in the vault: the Connector keeps its session in the browser's own
   storage until it is back.

**One browser at a time** (`WebHub::heard`). A claude.ai session is refused in another browser than the one
that signed in, so each Connector has a random id of its own in its browser, sent with what it says; the
native messaging host adds it to its polls. The first one that comes is in charge; the others get no command
and change nothing, until it leaves, or until the user signs in to claude.ai over there while nothing is
under way. A saved session notes its browser and only serves there. Settings → Browser says so when there
are several.

What `claude auth login` does, observed with Claude Code 2.1.352 (December 2026, run in a sandbox with
no network, a throwaway `HOME` and `CLAUDE_CONFIG_DIR`, and a recording `xdg-open`):

- It opens its sign-in page with `$BROWSER <address>` when `BROWSER` is set: the program is
  started directly, with the address as its only argument (a path with a space works; a value with
  arguments, such as `prog --flag`, is not run, and nothing else opens then). Without `BROWSER`,
  it calls `xdg-open`, and only when `DISPLAY` is set.
- The address it hands over is
  `https://claude.com/cai/oauth/authorize?code=true&client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e&response_type=code&redirect_uri=http%3A%2F%2Flocalhost%3A<port>%2Fcallback&scope=…&code_challenge=…&code_challenge_method=S256&state=…&login_hint=<email>`;
  claude.com answers it with a redirect (307) to `https://claude.ai/oauth/authorize` with the same
  query. Claude Code listens on that local port and finishes the sign-in when the browser comes
  back there; the bundle names `https://platform.claude.com/oauth/code/success?app=claude-code`
  as the page it sends the browser to then.
- With `forceLoginOrgUUID` in its settings, it adds `orgUUID=<id>` to the address: a renewal that ended in
  another organization of the same address is tried once more that way.
- It waits for the browser to come back for 20 minutes at least (stopped there, still waiting), so the
  service gives up a sign-in by hand nobody touched for a quarter of an hour.
- It also prints `Opening browser to sign in…`, `If the browser didn't open, visit:`, a shorter
  `https://claude.ai/oauth/authorize?z-…&login_hint=…` address whose page ends on a code to paste,
  and `Paste code here if prompted > ` (without a newline).

#### Signing in with the user (`daemon/sitting.rs`)

What is left is asked once (`renew::asks`, `Daemon::ask`): one notification for all the accounts, when the
first one has `refresh_days_before` days left, again on its last day, and when it ended; while somebody is at the
computer (`presence.rs`), or later on when nobody comes. Accounts signed in one after the other end one after
the other: the first question covers the others for 20 hours (`renew::Asked`). A claude.ai sign-in made less
than an hour ago is about to do it by itself, and is not asked about; one that did not get through (the
browser closed too soon) is. The setting `notify` does not silence it: only the user can do it. An account
kept out of the rotation is asked for on its own card only. `renewals.json` keeps what was asked, so that an
update does not ask again.

On Linux the notification has a button. A program of its own puts it and waits for the click
(`question.rs`), in a systemd unit of its own: the service restarts at each update, and systemd ends all that
runs in its unit; the button would be dead from then on.

The notification, the window's and the popup's banner, the account's card and `bascule renew` all do the
same thing (`renew.start`): a **sitting**, unless an update is being installed.

1. The browser opens when its Connector does not answer (below). One small window shows Claude Bascule's
   page (`renew.html`), then Claude Code's sign-in page, which leads to claude.ai's sign-in with the address
   filled in. An account claude.ai has no session for is signed in there too.
2. The user signs in to claude.ai. A bar over that page (`signInBar`, beside the page's body, never in its
   text) says which account is asked for, that the other claude.ai pages wait, and lets them go on without
   this account. The page goes back to the consent, which the Connector approves; when it does not go back
   by itself (a link opened from the mail), it is sent there again.
3. The next account follows in the same window: every one that ended or ends within 10 days
   (`renew::SITTING_MS`), the active one last, or first when it has less than a day left. All of them
   then end about the same day: one sitting a month.
4. claude.ai goes back to what it was, the window says who is signed in, and closes.

Closing the window ends the sitting, without a complaint; so does a quarter of an hour without a step.
Signed in with another account of the list: that one is renewed, then the right one is asked for once more.
Any other failure gets a second try. A browser that takes more than 90 seconds to answer is said once, with
what to look at; the sitting goes on when it comes, for 10 minutes. When the browser cannot do it (no
Connector, or turned off), the window starts the sign-in by hand for that account (`login.start`), and the
terminal names `bascule login`; nothing else drives the browser meanwhile.

Whether somebody is there: the time since the last input, and a locked session (`presence.rs`). GNOME 50
on Wayland (December 2026) answers `org.gnome.Mutter.IdleMonitor.GetIdletime`; `org.freedesktop.ScreenSaver.GetSessionIdleTime`
is not supported there, and logind kept `IdleHint=no` after three hours without input with the screen blanking
off. KDE and others answer the second one. What the system does not say counts as somebody.

#### The browser opened for a sign-in (`opener.rs`)

It is opened on the user's click only, never by itself (« Restart Chrome » is the one click that closes it: « How
the browser is reached », below). It opens on the
Connector's page alone (`--profile-directory=<profile> --app=chrome-extension://<id>/renew.html`), in the
profile that has the Connector, with the command of the user's own launcher (its options matter: another
keyring would drop every cookie) and its accessibility on (`launcher::command`). Observed with Chrome
159.0.8154.112 (December 2026):

- Opened that way, the user's tabs are not loaded, and their last session stays the last one: at the
  next start their pages are there. A *normal* window made in such a browser would take its place, so the
  Connector only makes `popup` ones.
- Closing that window ends the browser by itself about a second later, with a normal exit.
- With the browser already open (in another profile, say), the same command adds the window to it.
- Whether the Connector runs at the next start is read in the profile's `Preferences`
  (`extensions.settings.<id>`): `location` 4 for one loaded from a folder; `disable_reasons` empty when on, 4 for
  a reload under way (over at the next start), 16777216 while Developer mode is off (below, « Updating the
  Connector »).
- Adding a permission without a warning (`scripting`) to the folder's manifest loads with no question.
- Chrome writes over its own command line: `/proc/<pid>/cmdline` becomes one text, its words separated by spaces
  (`a11y::main_browser` reads both).

On Linux it runs in a systemd unit of its own (`systemd-run --user --collect`, `KillMode=mixed`): an update
restarts the service, and systemd ends everything in the service's own unit.

#### How it is tested

- The decisions are functions of what is known (`renew.rs`), applied by the daemon
  (`daemon/tests/renewal.rs`), on the three systems.
- `tools/cic-e2e-linux.sh --renew` runs the real service, the real Connector and a real Chrome, with a
  throwaway profile and stand-ins for claude.ai, Claude Code and Anthropic (`tools/renew-e2e.py`; its
  `SCENARIOS` say what each one plays): the sitting with the browser closed, open, or open in another
  profile; what a person does in it (sign in elsewhere, by mail, too soon, skip, close, switch); a service
  or a browser that stops in the middle; two browsers; no network; a refused sign-in.
- No unit test starts Claude Code: `login::Program` names the program that signs in, and without a name
  nothing starts under `cargo test`.
- `tests/cic_e2e.rs` (`renews_`) drives a fixture of the consent page (`fixtures/cic/code-authorize.html`)
  through DevTools and the accessibility.
- Not checked: how Claude Code reads `BROWSER` on Windows and macOS (on Windows the address may come
  quoted, which `login::url_from_args` accepts), and the browser's opening there.

## Quotas

`GET https://api.anthropic.com/api/oauth/usage?cedar_ember=1` with the account's access token,
`anthropic-beta: oauth-2025-04-20` and a `claude-cli/<version>` user agent. It returns the 5-hour
and weekly windows, model-scoped weekly windows (`limits[]`), and, with `cedar_ember=1`, the
offered resets (read only). A 429 is answered by backing off.

Only these numbers are shown. A session's own rate limits (its status line) are not used: they show
what that session's last request returned, so they lag behind the account whenever another session
works.
Between two reads, a window whose reset time has passed shows 0; when a read fails, the card says
when the numbers shown were read.

## Switching rules

- **Anticipation**: when a window of the active account reaches the threshold (95 % by default,
  per-window thresholds possible). A model-scoped window (for example a model's weekly limit)
  counts only while a working session uses that model.
- **On limit**: when a session reports a usage limit, Claude Bascule waits a short collection
  window (30 s by default) for the other sessions to report theirs, switches once, and offers to
  resume the blocked sessions.
- **Next account**: the one with the most headroom on the windows that matter (or a fixed order), with
  the numbers known; when its own are more than two minutes old it is read first, alone. When nobody
  has room, all of them are read at once, and one that answers late is still looked at then.
  An exhausted account comes back after its reset time plus a margin.

### Sessions keep going on the new account

Claude Code (2.1.341 to 2.1.355, turned on in December 2026 by the server flag `tengu_serene_hammock`)
records which sign-in started each session. When the sign-in changed since, the next message is not sent: "This
session belongs to another account, so nothing was sent", and a dialog asks what to do (exit,
change login, copy the session to the new account, continue, or "Continue, and don't ask again for
<from> → <to>"). Continuing sends the session's history to the new account; the dialog says an
organization's admins may be able to read it.

The "don't ask again" answer is kept in the global config (`~/.claude.json`, or `.claude.json` in
`CLAUDE_CONFIG_DIR`): `approvedAccountMoves`, one key per move, `true` as its value, each side
written `login:<accountUuid>:<organizationUuid>` as in `oauthAccount`, joined by `>`:
`login:<uuid>:<org>>login:<uuid>:<org>`. A running session reads it at its next message.

With **Continue sessions on the new account** on (`continue_sessions`, the default), Claude
Bascule writes that key for every pair of the listed accounts, both ways
(`vault::approve_moves`): before each switch, a few seconds after it, and once a minute (a session
that rewrites the file from an older copy, a new account or a new sign-in can each leave one
missing). Only accounts in the list count, with the `oauthAccount` Claude Code wrote for them;
nothing else in the file changes. A dialog that was already open stays for the person to answer.

## The Claude Code mod

Claude Bascule sees the Claude Code sessions through its own mod for Claude Code (`mod/`, a
[mod](https://code.claude.com/docs/en/plugins/mods/overview) is a plugin whose hooks are a
JavaScript module). Observed with Claude Code 2.1.337 and 2.1.352; the mod needs 2.1.304 or later.

**Install.** The mod's files are embedded in the binary. The service writes them as a local
marketplace in `<state>/claude-mod` (`.claude-plugin/marketplace.json` and the plugin `bascule/`,
with a `hooks/where.js` naming this machine's `bascule` and the app's version), then runs Claude
Code's own CLI: `claude plugin marketplace add <state>/claude-mod --scope user` and `claude plugin
install bascule@bascule --scope user` (`claude plugin uninstall` and `claude plugin marketplace
remove bascule` to remove it). The app offers this when it opens, the mod is missing and `claude
--version` is new enough (« Don't ask again » sets `offer_claude_mod = false`); Settings → Claude
Code shows `claude plugin list --json`'s entry and installs, updates or removes it.

**Updates.** Claude Code loads a local marketplace's plugin in place, from the folder. When the app
updates, the service rewrites the files at its start and runs `claude plugin update`; each session
runs the new mod from its next start or `/reload-plugins`.

**Transport.** The mod reaches the service through the `bascule` command, never over the network
and without reading the endpoint's key: `$.process.spawn` keeps one `bascule mod link` child per
session, which long-polls `mod.next` on the local endpoint (Unix socket, or the Windows port and
key it reads itself) and prints each command as a JSON line; `$.process.run` of `bascule mod
report` sends a report (JSON on stdin) to `mod.report`. The link ends with its Claude Code process
(its parent, or `CLAUDE_PID`); a session whose link stops polling for a minute is dropped. The
children inherit the session's environment, where a shell can name other folders (`XDG_STATE_HOME`):
the service writes its own state folder into `where.js`, and the mod passes it on (`BASCULE_STATE`).

**What the mod reports** (`mod.report`, one JSON object with `session`, the conversation's id):

- `hello`: at `session.start`, and again when the service asks (it restarted): title (the first
  prompt's first line, else the folder), folder, `interactive` (a `claude -p` run is not offered
  for resume), status, Claude Code's and the mod's versions.
- `state`: each `session.state` (`busy`, `waiting` with what it waits on, `idle`).
- `limit`: a turn stopped by a usage limit, once per turn. Where settings hooks run,
  `classic.StopFailure` with `error: "rate_limit"`. Where they do not (an organization's built-in
  guard skips `classic.*` hooks in a person's mods), a main-loop `turn.complete` with `reason:
  "error"` while one of `$.session.usage().rateLimits` is at 100 %. Both can arrive for one turn,
  together: the mod checks one at a time, and the service drops a second report when no turn
  started since. `claim` is the full window (`five_hour`, `seven_day`), `resets_at_ms` its reset:
  Claude Code fills the session's rate limits from the response's
  `anthropic-ratelimit-unified-5h-*` and `-7d-*` headers (`-utilization`, `-reset`, `-status`), on a
  subscription only (an API key leaves them empty). Model-scoped weekly windows are not in a
  session's rate limits: without a claim, the service reads the active account and takes the
  windows at their wall. The report takes `limit.report`'s path (mark the account exhausted, switch
  as `switch_on_limit` says) and the session joins the resume list as below; the answer carries a
  message the mod shows as a toast, and `menu`, the text it answers Claude Code's usage-limit menu
  with (below), when Claude Bascule takes the session on: it switched (or had just switched), or
  it resumes the session when an account comes back. `menu` is null for a `claude -p` run and when
  automatic switching or `switch_on_limit` is off: the menu is then Claude Code's as usual.
- `resume`: its answer to a resume request: `sent`, `busy` (the session went on by itself),
  `needs_you` (a prompt waits on the person; `limit_menu` when it is Claude Code's usage-limit
  menu), `refused` (Claude Code's reason, after three tries ten seconds apart) or `duplicate`.
  `needs_you` for a dialog between turns (the usage-limit menu, `dialog open`) is followed by
  `sent` once the dialog closed and the mod sent the request (or `busy` when the session went on by
  itself meanwhile).

**Resume.** After a switch, the sessions a limit stopped are collected (`collect_seconds`), then
sent the resume message: at once with `auto_send`, else when the user clicks Send. With no account
left they wait; when the first account comes back (a return after its reset, or the active
account's own reset), they are resumed then. To send, the service queues `{"type": "resume", "id",
"text"}` for the session's link; the mod submits the text as the user's own (`$.prompt.submit({
text, asUser: true })`) only while the session is idle, never twice for one id, and never over a
prompt that waits on the person. The next turn's `busy` confirms it (`confirm_seconds`).

A request the mod cannot send at once does not fail silently: the card shows why (`needs_you`
with the dialog, `refused` with Claude Code's reason, "the session did not restart" when no turn
followed a `sent` within `confirm_seconds`, "not connected" when the session's link is gone) and
the journal has a `resume.needs_you` or `resume.failed` event. Dismissing a held request in the
app sends the mod `{"type": "cancel", "id"}`, so it is not sent when the dialog closes.

**The usage-limit menu** (Claude Code 2.1.352, observed with a throwaway `CLAUDE_CONFIG_DIR` and
`HOME`, fake credentials and a local stand-in for the Messages API answering 429 with the
`anthropic-ratelimit-unified-*` headers of a reached limit, in a network namespace with loopback
only). When a turn stops on a usage limit, an interactive session shows "You've hit your 5-hour
limit" (or "weekly limit") and then either:

- with "Continue automatically at usage limit" on (`autoContinueAtUsageLimit`, the default) and a
  reset less than a day away: "set to continue automatically at <time>" and a footer with a
  countdown; the session is `idle` and a `$.prompt.submit` lands at once;
- otherwise (that setting off, or a limit that resets more than a day later, such as a weekly
  one): Claude Code runs `/rate-limit-options` by itself about 10 ms after the turn ends. The menu
  ("What do you want to do?": stop and wait for the reset, wait here and continue automatically at
  the reset, switch to usage credits) holds the session: `session.state` goes `busy`, then
  `waiting` with `waitingFor: "dialog open"`, and back to `idle` only once someone answers it or
  presses Escape. Under it, `$.prompt.submit` neither lands nor is refused: the call stays pending,
  the prompt shows above the menu, no request is sent, and it enters as soon as the menu closes;
  `$.command.run` queues the same way; `$.prompt.fill` answers `refusal: "dialog"`. A change of
  credentials (a switch) leaves the menu open.

The mods API has nothing that closes an open menu: `ui.key` is never raised under the engine's own
menu, no render component draws it, `$.turn.abort` ends only a model turn, and a `command.run`
hook's answer after `next(e)` "replaces a printed output, not a panel or prompt it opened". But
the menu comes through `command.run` (`command: "rate-limit-options"`, `origin.kind: "composer"`,
the same as when typed), and a hook that answers `{ text }` without calling `next(e)` runs no
command: no menu opens, the text shows as the command's output under the mod's name, and the
session goes back to `idle`. So the mod, for the first `rate-limit-options` run after a main-loop
turn that stopped on a limit, waits for the service's answer to its limit report (10 s at most)
and, when it carries `menu`, answers with that text (`isTextDisplayOnly`: it goes in no request).
Any other run, a later one or one with no `menu`, opens the menu as usual. A resume request that
finds the menu open (or another dialog between turns) is held: the mod answers `needs_you` and
sends it once the session has been `idle` for 1.5 s with no turn started since. Outside the
terminal (`claude -p`, the SDK stream that IDE and desktop hosts use) no menu opens: the host gets
a `rate_limit_event` and the session is `idle`.

**Claude Code's own continue** (Claude Code 2.1.337). After a usage limit, an interactive session
shows « set to continue automatically » and continues by itself once the window resets, after a
random delay (50 s and 92 s in two tries). It drops that continue when the login changed (« your login
changed or ended »), which is what a switch does, and when the person types a prompt; a mod's
`$.prompt.submit({ asUser: true })` does not cancel it. So after a switch Claude Bascule resumes as
above, but when the account the session stopped on comes back with no switch, it waits up to 5
minutes for Claude Code's own turn (which marks the session resumed) and sends its message only if
none came.

## The lab

`tools/claude-lab/lab.py` tries the real Claude Code with this checkout's service and mod. Each scenario
(`tools/claude-lab/scenarios.py`) gets a computer of its own: an empty home, three made-up accounts, `bascule
daemon`, the mod installed by `bascule mod install`, and interactive Claude Code sessions in tmux.

```sh
cargo build -p bascule
tools/claude-lab/lab.py                       # every scenario, with the `claude` of your PATH
tools/claude-lab/lab.py --list
tools/claude-lab/lab.py weekly-limit --keep DIR   # one; DIR keeps its trace, its journal and Claude Code's debug log
```

That computer is a set of Linux namespaces (`unshare`: user, mount, network, processes). Nothing in it sees your
home, `/tmp`, `/run`, the network or your programs, so nothing in it can touch or stop them, and it ends with
everything it started.

A stand-in (`api.py`) answers in the place of Anthropic's servers, under their own names (the sandbox's
`/etc/hosts`, and a certificate that Claude Code trusts through `NODE_EXTRA_CA_CERTS` and the service through
`SSL_CERT_FILE`), so both run as they are, with the addresses they have. It serves the Messages API, with the
`anthropic-ratelimit-unified-*` headers of the limit a scenario sets, the quotas, the sign-ins (`/v1/oauth/token`,
the profile) and the server's flags. Like the real one, it takes each refresh token once. The accounts sign in with
`claude auth login` and `bascule login`, a small program standing for the person's browser (`browser.py`): the files
are the ones this version of Claude Code writes.

**When it runs.** The CI job "Claude Code" runs it for every pull request with npm's `stable`.
`.github/workflows/claude-code.yml` runs it every six hours with `latest` and `next`, unless that version got
through already with the same lab, mod and service; while something fails, one issue says what, with the trace
(`report.py`), and is closed once everything gets through.

**Adding a scenario.** Write a function in `scenarios.py`: it gets the computer (`w`), which `w.ready()` brings to
a session at work on account `one`, with `two` (the least used) and `three` at rest. `w.one.limit("seven_day",
3 * DAY)` ends its week, `w.token_ends(…)` its access token, `w.sign_in_ends(…)` its sign-in; `s.type(…)`,
`s.ask(…)`, `s.refused(…)` and `s.goes_on("two")` drive and check a session, `each_in_its_place(w, w.two)` checks
where the sign-ins are, `w.wait(what, happened, seconds)` anything else. Check what the person or the servers see,
not the journal or the mod's messages, which change with the service. Then run it several times (`--times 5`): one
that fails now and then is worth nothing. A fault with no fix yet is written all the same and marked `known`, with
its name; the fix removes the mark.

**What it does not see:**

- What Anthropic turns on from its servers. Claude Code asks for its flags as it starts (`/api/eval/…`) and keeps
  them in its global config (`cachedFeatureFlags`, `cachedGrowthBookFeatures`); the lab's server turns on only
  those of `sandbox.FLAGS`. A change can sit in the program for weeks before its flag comes: "This session belongs
  to another account" was in 2.1.341. To find the flag behind something seen for real, put every `tengu_…` name
  found in the program in a file (`--flags FILE`, a JSON object of `true`), and halve it for as long as the thing
  shows. `other-account` fails and says so when its flag no longer brings the question.
- The real pages: claude.ai's sign-in and consent, Claude in Chrome (for those, `tests/cic_e2e.rs`).
- The real servers: their limits, and whether they still answer what the stand-in does.
- Windows, and macOS, where Claude Code keeps its sign-in in the keychain.

## claude.ai in the browser

A claude.ai session is a set of cookies on `claude.ai` (`sessionKey`, `sessionKeyV3`, their `LC`
variants, `routingHint`, `lastActiveOrg`; the first ones are HttpOnly). The **Claude Bascule
Connector** extension (`extension/chrome`, fixed ID `comipnngbifajjpfbagbmlfgckllcobj` from the
manifest's `key`) reads and sets them with `chrome.cookies`, and talks to the service through the
browser's native messaging: the installer registers the host `io.github.moukrea.claudebascule`,
which is `bascule` itself (started with the extension's origin as argument; see
`crates/bascule/src/native_host.rs`). The host relays `web.hello`, `web.capture` and `web.result`
to the service, and long-polls `web.next` for commands: `switch`, those of the sign-ins and of the moves
(`renew_put`, `renew_consent`, `renew_end`, `renew_show`), and those of the moves alone (`move_look`, `move_page`,
`move_consent`). `web.hello` says with `can` which of them the Connector knows (`sign_in`, `move`). A command
with an `id` is answered with it (`web.result`). It also relays the popup's requests (below); it allows nothing
else (`control::browser_may`).

- A capture (sent when the session cookies change) asks claude.ai who is signed in
  (`/api/account`, then `/api/bootstrap` when the first answers with a challenge page), is matched
  to an account by that email, else by `lastActiveOrg` against each account's `organizationUuid`,
  and saved to `accounts/<id>/web-session.json` (private). claude.ai sets some of its cookies again in its
  answers: about the very same ones it is asked once in ten minutes. The match by `lastActiveOrg` is a guess
  (`checked: false`): it takes the place of no saved session, and nothing is moved or signed out on its word.
- claude.ai can stop accepting a session that still has its cookies (`401`, or `403` with
  `account_session_invalid`; `/api/bootstrap` then has no account): the browser is in fact signed
  out. The capture says so (`session: "invalid"`), the service shows claude.ai as signed out and
  forgets the vault's copy of that same session, since switching to it would sign the browser out.
- claude.ai goes to another account (`switch`) once the session in place is saved: the session cookies are
  replaced and claude.ai has to name the account. Only then are its pages loaded again, once, except those the
  browser put to sleep and those where something is typed. Else the browser goes back to the session it had, and
  no page was touched.
- A claude.ai session belongs to the browser that signed in: copied into another browser it is
  refused (seen on 2026-11-24). Sessions never move between browsers or computers.
- The Claude in Chrome extension signs in on its own (OAuth with PKCE through `claude.ai/oauth/authorize`,
  tokens in its own storage), with the account claude.ai is on. Claude Code's browser tools only reach a Claude in
  Chrome signed in with the same account, so Claude in Chrome follows each switch too.
- The Connector gives itself a random name (`client`), and a session serves in the browser it came from only. The
  Connector of a Flatpak browser goes by the name of that application (`<its id>/<client>`), whatever it says:
  what runs in that sandbox cannot ask for another browser's sessions.

### claude.ai and Claude in Chrome follow Claude Code

They go to Claude Code's account with nothing asked of the user, as the settings say (`web_follow`,
`cic_follow`) or as the switch was asked for. Two functions decide (`cic.rs`, tested on every system), at once on a
switch and then every second (`Daemon::cic_reconcile`): `cic::site` for claude.ai, `cic::decide` for Claude in
Chrome. What they know is in one place (`cic::Kept`), written to `claude-in-chrome.json` in the state folder as it
changes: the next service goes on from there.

| | |
|---|---|
| `account`, `out`, `other` | Where Claude in Chrome is, as its own page last said: on that account, signed out, or on one that is not known. |
| `client`, `place` | The browser that is about (its Connector's name), and the profile. |
| `follows_site` | It goes after claude.ai by itself (below): the two cannot be apart. |
| `choice` | What was chosen with the last switch, or by hand since, for as long as Claude Code stays on that account. |
| `asked`, `web_asked` | The accounts the user asked them to be on, until they are. |
| `web_for` | The account claude.ai has already followed Claude Code to. |
| `told` | The accounts the user was asked to sign in to claude.ai, and has not. |

- **claude.ai** follows each switch once, however long the browser was closed, and is put back on Claude Code's
  account when it is signed out. Where the user puts it after a switch, it stays until the next one. An account
  outside the list is never taken away.
- **Claude in Chrome** is moved until its page names the account. One the user puts elsewhere by hand stays there
  until the next switch.
- Nothing starts while a sign-in, a renewal or a move has the browser, nor while claude.ai is on its way back
  after one (`renew::Back`), nor while an update is installed.
- **What is missing is waited for**, and shown in Settings → Browser (`web_hold`, `cic_hold`):

| | What is waited for | Looked at again |
|---|---|---|
| `browser` | The browser: it is closed, or has no Connector. | when it connects |
| `chrome` | Chrome started again with its accessibility (Linux). | when it is there |
| `permission` | The Accessibility permission (macOS), asked once per version. | when it is given |
| `not_installed` | Claude in Chrome, which is not in this browser. | every 30 s |
| `sign_in` | A session of claude.ai's for the account: the user is asked once, with a button that opens the sign-in. | when they have signed in |
| `in_use` | The user: one of claude.ai's pages is in front of the window they use, or was less than two minutes ago; or they are typing, when a window has to open (for five minutes at most). | every 20 s |
| `locked` | The screen: it is locked, and no window shows. | every 20 s |
| `hidden` | Claude in Chrome's page in view: it could not be read. | every 10 min |
| `theirs` | claude.ai, on an account outside the list, where it stays. | when it changes |
| `offline` | claude.ai: it did not answer. | every 2 min |
| `later` | The next try: the last one failed. | 1, 5, 15, 60 min, then every 6 h |

A new switch, the browser that comes back and Chrome reachable again are tried at once. What the user asked for
(« Switch Claude in Chrome », « Use on claude.ai ») does not wait for them to stop using claude.ai. A failed move
gets its cause from its error (`cic::cause`); one entry per try goes to the activity list, and a move made by itself
never opens the window nor notifies.

#### A move of Claude in Chrome (`web/moves.rs`, `a11y_flow.rs`)

The service presses Claude in Chrome's own buttons like a screen reader, through the system's accessibility, or
through Chrome's DevTools when a connection it allowed is open (never a new one, which would make Chrome ask).
The two are tried in turn, DevTools first. The Connector does what concerns claude.ai: an extension may not touch
another one's pages. Nothing is touched before everything is known to be there:

1. Claude in Chrome's options page opens in the profile it was last seen in, in a window of its own
   (`--profile-directory=… --new-window`; a tab behind the user's through DevTools), with the move's mark in its
   address (`options.html?claude-bascule=<id>`). The Connector says whether that page is in its own profile
   (`move_page`): one opened in another profile is closed and the next profile that has Claude in Chrome is tried.
2. The page says whom Claude in Chrome is signed in with. On the account already: nothing is pressed. A page that
   cannot be read ends the move there (`hidden`).
3. The Connector puts claude.ai on the account (`renew_put`, as for a renewal), claude.ai's own word being needed;
   the user's pages are not loaded again. A session claude.ai refuses ends the move: it goes back, and Claude in
   Chrome was not touched.
4. Claude in Chrome is given six seconds to follow by itself. Else it is signed out (**Log out**, a button up to
   1.0.109, then an item of the account menu that ends its sidebar) and **Log in** (or **Continue**) is pressed.
5. The Connector presses claude.ai's consent page (`move_consent`): only the page opened since then, at
   `https://claude.ai/oauth/authorize` with Claude in Chrome's own `client_id`, and only when it names the
   account's whole address. After eight seconds the service's steps press it, on the same conditions. claude.ai's
   sign-in page in its place ends the move, with what it says: signed out, or `reauth` (Anthropic wants a more
   recent sign-in).
6. Its page names the account. Else, when it was signed out for nothing, claude.ai is put back on the account
   Claude in Chrome was on and it is signed in again there.
7. The pages opened close, and claude.ai goes back to what it was, as after a renewal (`renew_end`), unless it
   follows Claude Code too.

Where claude.ai goes back is written before the first of these steps (`renew_back`), and where Claude in Chrome is
as soon as it changes. When the accessibility cannot work on a computer and the user asks for a move, they press
**Log out** and **Log in** themselves on the page opened for it, and the Connector does the rest.

#### What Claude in Chrome does (read in its version 1.0.121)

- **Log in** opens claude.ai's consent page in a tab. claude.ai hands the answer to the extension with a message
  (`oauth_redirect`, `onMessageExternal`), then shows `https://claude.ai/chrome/installed`: that tab stays, and the
  Connector closes it.
- **Log out** also removes what is saved in it: shortcuts, scheduled tasks, the sites' permissions, settings. Hence
  the look before anything is pressed, and the moment it is given to follow by itself.
- A setting on Anthropic's side (`cic_follow_site`) makes it follow claude.ai: a script on claude.ai's pages tells it
  of the session there when a page loads, takes the focus, or the cookies change. To an account it was on before it
  goes by itself, with what it had saved for it; for another it asks « Continue as …? »; with claude.ai signed out
  it offers « Sign in on claude.ai ». Claude Bascule finds out by seeing it move (`follows_site`): from then on
  claude.ai stays on the account Claude in Chrome was moved to, and goes with it even where only Claude in Chrome
  follows Claude Code.

### The popup

The Connector's toolbar button opens `popup.html`, a small Claude Bascule that works with the
window closed (the service runs on its own). Its requests go to the extension's service worker
(`chrome.runtime.sendMessage`), then through the native messaging host (on its own thread, so a
switch does not hold the Connector's reports) to the service. The service allows a browser
`control::POPUP_METHODS`, defined in `crates/bascule-core/src/popup.rs`:

| Method | Does | Why a browser may |
| --- | --- | --- |
| `popup.state` | the view the popup shows (`popup::view`) | no token, fingerprint, email behind a display name, path, raw error or resume text |
| `popup.switch` `{to}` | `switch`, following the settings for claude.ai and Claude in Chrome | moves tokens inside the machine; the report (fingerprints) is not returned |
| `popup.reread` | `reread` | reads quotas as the service would |
| `popup.resume` `{sessions}` | `resume.send` without texts | only sessions already offered, with the user's own message: the popup cannot write to a session |
| `popup.dismiss` `{sessions}` | `resume.dismiss` | forgets an offer |
| `popup.settings` `{settings}` | `settings.set` for `popup::SETTINGS` (`auto_switch`), booleans only | the automatic switch, as the window's toggle |
| `popup.sign_in` | `renew.start` for all the accounts that need it | opens claude.ai's sign-in in the browser; the user signs in there, and the answer says nothing of the accounts |
| `popup.open` | starts the app's window when it is closed | nothing leaves the service |

Its strings, account icons, logo and fonts are the app's: `tools/sync-extension.sh` copies them
into `extension/chrome/shared` (the extension has no build step) and CI fails when the copies
differ (`--check`).

### Updating the Connector

The extension is loaded unpacked from a folder that each update of Claude Bascule rewrites in
place, file by file, the manifest last: `install.sh` on Linux
(`~/.local/share/claude-bascule/chrome-extension`) and macOS
(`~/Library/Application Support/ClaudeBascule/chrome-extension`), `install.ps1` on Windows
(`chrome-extension` in `%LOCALAPPDATA%\Programs\ClaudeBascule`), and, for
Flatpak browsers, the service itself at each start (from the first folder). The browser keeps
running the code it loaded, so:

- The manifest's version is the app's: `0.0.0` in the repository, set when it is packaged
  (`dist/package.sh`, `dist/package.ps1`). Every release thus changes it.
- `web.hello` answers with the folder's version (`folder_version`). When it differs from the
  running one, the extension calls `chrome.runtime.reload()`, at most once per change of version
  and three times in ten minutes (`chrome.storage.local`), and only when it was loaded unpacked
  (`management.getSelf().installType` is `development`, no `update_url`): a store copy updates
  through its store.
- After an update the service restarts while the browser may keep its host running: polls
  without a hello make the service send `reload` once, which the extension answers with a new
  hello. The host goes on with the program it was started from, on Windows too (its file is renamed).
- A Connector from before this mechanism (no `self_update` in its hello) is sent `reload` by the
  service when the versions differ, once per version.
- An unpacked extension runs only while the browser's Developer mode is on. Observed with Chrome 159 (December
  2026): turned off, Chrome stops the Connector at once (`disable_reasons` 16777216, written within ten
  seconds), and at each start; turned on, it runs again at once, with the folder's code. The service reads
  that in the browser's preferences when the Connector is not there (`opener::developer_off`), and asks the
  user once.
- The browser finds the program to start for the Connector (its native messaging host) in a file of its own
  folder. The installer writes it for the browsers it finds; the service, for each one installed since, or
  never opened yet (`hosts.rs`, within half a minute). The Connector tries again every minute. A service run
  from anywhere else than the installer's place writes none.

### Flatpak browsers (Linux)

A browser installed with Flatpak (`com.google.Chrome`, `org.chromium.Chromium`,
`com.brave.Browser`, `com.microsoft.Edge`, `com.vivaldi.Vivaldi`) sees neither `~/.local` nor
the service's socket, but its sandbox shares its own folder `~/.var/app/<id>` at the same path.
At start, the service puts in `~/.var/app/<id>/data/claude-bascule/` a copy of `bascule` (the
native messaging host), a copy of the extension (the folder to load in that browser) and a
socket, and writes the host's manifest in `~/.var/app/<id>/config/<browser>/NativeMessagingHosts`.
A browser installed later gets the same within half a minute, and so does one whose folder was made anew.
Its sandbox writes in that folder: the service writes nothing there through a link, and leaves an app that has
one alone.
The host uses the socket next to itself when there is one; that socket answers the browser's
methods only (`web.hello`, `web.next`, `web.capture`, `web.result`, `web.cic_done`, and the
popup's `popup.*`: `control::browser_may`). No Flatpak permission is changed. The browser Claude Bascule works with is the setting `browser`
(`chrome`, `chrome-flatpak`...; Chrome first when empty).

#### How the pages are read and pressed

The pages are found by their address (the document's `URI` attribute on Linux, the document's
value in UI Automation, `AXURL` on macOS); only the browser's windows are walked, down to the
pages they show (never into the tab strip), and only the two pages concerned are read. The
buttons' names are Claude in Chrome's and claude.ai's in all their languages (`cdp.rs`).

- **Linux** (`a11y_linux.py`, which `a11y_bus.rs` asks for the pages and the presses: plain D-Bus calls through
  Gio; libatspi would load a whole browser's tree first). A button is pressed with its first action, Chrome's default one (a
  click); the list of actions is never asked for, since Ubuntu 22.04's AT-SPI bridge aborts Chrome
  when one of them has no name. What Chromium does, read in its sources (`main`, December 2026):
  - It joins the desktop's accessibility bus only when it starts, and only when
    `ACCESSIBILITY_ENABLED`, `GNOME_ACCESSIBILITY` or `QT_ACCESSIBILITY` is `1` in its
    environment, else when the bus launcher's `org.a11y.Status.IsEnabled` is true, else when
    `org.gnome.desktop.interface toolkit-accessibility` is
    (`ui/accessibility/platform/atk_util_auralinux.cc`, `ShouldEnableAccessibility`, called from
    `InitializeAsync` at start). `--force-renderer-accessibility` is not checked there, and a
    Chrome started off the bus cannot join it later (`InitializeAsync` runs again on key events
    only once the native accessibility mode is already on). at-spi2-core 2.61 and later no longer
    derive `IsEnabled` from `toolkit-accessibility`: it is true only while an assistive technology
    listens to events (its NEWS, 2.61.0).
  - On the bus, it builds its pages' accessibility once an assistive technology reads an object's
    attributes or relations (`ax_platform_node_auralinux.cc`: `AtkGetAttributes` and
    `AtkRefRelationSet` call `OnExtendedPropertiesUsedInWebContent`, "a good signal to enable
    accessibility for Orca users"; the same in Chromium 110). The helper reads the attributes of
    the browser's application and windows before each move (`wake`), so a Chrome on the bus started
    without `--force-renderer-accessibility` needs no restart (`cic_e2e.rs` checks it).

  What it takes to be reached, and what the user is asked when it is not, is the next section.
- **Windows** (`a11y_win.rs`, UI Automation through the `windows` crate): nothing to prepare.
  Chrome builds its pages' tree when a UI Automation client asks for it, and gives a page's
  address as its document's value. A button is invoked; a button that opens a menu has no Invoke
  pattern and its default action does nothing, so it is expanded (Chrome then clicks it), with the
  other ways in turn until it reports its menu open. No window is brought forward.
- **macOS** (`a11y_mac.rs`, the Accessibility API): Claude Bascule's service needs the
  Accessibility permission, which only the user grants (`AXIsProcessTrustedWithOptions` shows
  macOS's prompt; Settings → Browser shows its state). For a move, the service sets
  `AXEnhancedUserInterface` (what VoiceOver sets) on the browser's application element, which
  makes Chrome build its pages' tree without a launcher flag; AppKit answers that the attribute is
  not implemented, but Chrome acts on it. `AXManualAccessibility` (Electron's) is tried first;
  Chrome answers that it does not support it. A browser that has just started does not answer
  yet and is asked again at each walk. The attribute is set back when the move ends, unless it
  was already on. Buttons are pressed with `AXPress`.

- **DevTools** (`cdp.rs`): a button gets the events a mouse press gives, scripted in the page first (they also reach
  a page Chrome does not show, in a window covered by others, where Chrome drops real mouse events), then real ones
  (`Input.dispatchMouseEvent`). Without a Connector, claude.ai's session is read and set in the profile Claude in
  Chrome is in, through a page of claude.ai's where nothing runs (`robots.txt`), closed after. Chrome asks the user
  to allow each connection: a program of its own holds the one they allowed until the browser closes (`bascule
  cdp-keeper`, in a systemd unit or a process group of its own, so that no update ends it). Any program of the user
  can reach its socket: it lets a move's requests pass and nothing else (`cdp_guard.rs`), on claude.ai's pages and
  Claude in Chrome's, with claude.ai's session cookies; no other page or cookie is shown, read or touched. The port
  is in `DevToolsActivePort`, in the browser's folder of profiles: the file outlives the browser, so a port nobody
  answers on is left alone until the file changes, or for ten minutes. It is looked at every half minute, in the
  background. Where no Connector is there to say it, a sign-in to claude.ai made by hand is noticed the same way
  (`devtools::look`): the cookies of a page of claude.ai's the user has open are compared with the last look, and
  claude.ai is asked who it is only when they changed. No page is opened for that.

The steps are the same for all of them (`a11y_flow.rs`, tested with a browser made of a few variables).
`crates/bascule-core/tests/fixtures/cic` holds pages that stand in for Claude in Chrome's options
page (the 1.0.110 layout, with its account menu's behaviour) and claude.ai's consent and sign-in
pages; `tests/cic_e2e.rs` drives them in a real Chrome with a throwaway profile, through the accessibility and through DevTools, in English,
French and Japanese, signed in, signed out, with claude.ai on another account (never approved)
and with claude.ai signed out until the "user" signs in. The CI job "Claude in Chrome move" runs
it on ubuntu-22.04 (through `tools/cic-e2e-linux.sh`, a session of its own that never touches the
desktop's accessibility bus), windows-latest and macos-latest: GitHub's macOS runners already allow the
runner's shell in Privacy & Security → Accessibility, so the test program, started from it, is
allowed too. `BASCULE_A11Y_DEBUG=1` traces what each platform sees and presses, and what the
fixture page receives.

`tools/moves-e2e.py` (`tools/cic-e2e-linux.sh --moves`) plays whole moves with the real service, Connector and
Chrome, a stand-in for claude.ai and one for Claude in Chrome with its real id (`tools/claude-in-chrome`): both ways
it has to change accounts, a session that is missing or refused, claude.ai that does not answer or is in use, an
account outside the list, the service killed in the middle, the browser closed. `tools/reach-e2e.py` (`--reach`)
does the same for the next section: Chrome started by another program, through a launcher the user wrapped, without
its accessibility, installed after Claude Bascule, with Developer mode turned off, under another program's window,
with an update in the middle of a DevTools connection. The CI job « Browser on today's desktop » plays it on the
last Fedora (`tools/today.Containerfile`), with some of the moves: GNOME's compositor on Wayland, where a window can
be minimized or covered, and an accessibility bus whose switch works otherwise.

#### How the browser is reached on Linux (`launcher.rs`, `a11y::Watch`, `daemon/reach.rs`)

Whatever starts Chrome (its icon, a link, the session, another program, itself after its update), it joins the
bus, so that the next move can press in it:

- **The desktop's switch**, `org.a11y.Status.IsEnabled` on the session bus, is what Chrome goes by when its
  environment says nothing. The service turns it on while Claude in Chrome follows, the Connector was seen and
  Claude in Chrome is installed; never the screen reader's switch. Up to at-spi2-core 2.60 it is the setting
  `toolkit-accessibility` and stays on. From 2.61 on it is on only while an assistive technology listens, or
  once it was asked for, and falls back when the last of them leaves or the bus starts anew (read in the
  launcher of 2.62.2, seen with it). So it is asked for again when the bus's socket changes
  (`$XDG_RUNTIME_DIR/at-spi`), when the browser's processes change and every ten minutes. A look asks which
  applications are on the bus, never for a page, and runs the helper for a tenth of a second; between two
  looks nothing runs. Without a desktop (no display) the bus is not started.
- **The desktop entries**, for a Chrome started before the service: a copy of the system's entry in
  `~/.local/share/applications`, which the desktop takes first, runs `env ACCESSIBILITY_ENABLED=1 <the command>`
  (Flatpak: `flatpak run --env=…`). A copy follows its package, goes with the browser (`TryExec` names its
  program: the desktop hides it even when Claude Bascule is gone), and is made from the entry the desktop
  would take, Flatpak's before the hidden one of the same name in Google's package. Its first line says what
  was written: one the user changed is theirs from then on. An entry of the user's, there or in
  `~/.config/autostart`, keeps its command, whatever wraps the browser, with the variable in front. A link is
  left alone. All this is read again only when one of these files changes.
- Up to 0.18.1 the launchers also had `--force-renderer-accessibility`, right after the first word of the
  command (which broke `prime-run chrome`: such an entry is repaired). It has Chrome build the accessibility
  of every page all the time. Measured with Chrome 159 on a page that replaces 400 rows 120 times, in seconds
  of processor: 11 off the bus, 12 on the bus, 24 with the flag. The helper turns the pages' accessibility on
  when a move reads them, and from then on, until Chrome's next start, it costs the same as the flag (20 to 25):
  nothing turns it off from outside.

The browser looked at is the one the Connector runs in: the process that started its native messaging host,
which the socket names (`SO_PEERCRED`). A Flatpak browser is on the bus through a program that filters it
(`xdg-dbus-proxy`).

`a11y::Access` says how it stands: `ready`; `restart` (it started without its accessibility: from its next
start); `off` (closed, and nothing would change its next start); or what is missing on the computer: `no_python`,
`no_gi` (PyGObject; the system's `/usr/bin/python3` is tried before the first one of the `PATH`), `no_bus`
(at-spi2-core), `no_answer`. Each change is in the journal (`cic.access`).

**What only the user can do** is asked once (`reach_ask`): a notification, while somebody is at the computer, when a
move waits for it; not again for the same run of the browser, nor within a day, nor after an update
(`reach.json`). When it was done and did not help, it is asked again three days later, then nine; once a move has
worked, the next time is a first one.

- `restart`: « Restart Chrome », on the notification, in Settings → Browser and where a move was asked for
  (`browser.restart`). On that click only, the browser's main process gets SIGTERM, once: seen with Chrome 159,
  it closes in a moment as when the session ends (`exit_type` `SessionEnded`), its windows kept, without
  asking about text being typed in a page. When it is gone, it starts again through the user's launcher, in a
  systemd unit of its own, and the move runs. One profile was open: `--profile-directory=<it>
  --restore-last-session`. Several: with those options Chrome opens its choice of a profile, or one of them with
  a new tab over its former windows; `was.restarted` set to true in `Local State`, as Chrome's own restart does,
  brings them all back (`opener::windows_back`).
- something missing: its name, and the package's in the main distributions.
- Developer mode turned off (« Updating the Connector »).
- `allow`: without the Connector, Chrome's DevTools are the only way, and each run of Chrome asks to allow them. When
  they were allowed once and a browser that started again listens on its port while something waits: « Connect
  now » (`cdp.connect`), once for each run.

## Artifacts after a switch

An artifact belongs to the account that published it: once Claude Code works for another account,
the open sessions can no longer update their pages, and claude.ai in the browser (which follows
the switch) cannot open them. With `republish_artifacts` on, after each switch Claude Bascule
publishes those pages again under the new account (`crates/bascule-core/src/artifacts.rs`):

1. It reads the transcripts of the sessions the mod connected (`<claude dir>/projects/*/<conversation>.jsonl`)
   for successful publishes: the `Artifact` tool (`file_path`, `files`, `icon`, the link in its
   result) and the claude-artifacts connector's `publish_files` / `publish_version`. The last
   publish of each link counts; closed sessions are left out.
2. A page belongs to the account that was active when it was published (the `switch` events of
   `events.jsonl`), or to the account of Claude Bascule's copy (`artifacts.json` in the state
   folder: each copy, its account and the page's first link). Pages the new account owns or
   already has a copy of, at least as recent, are skipped; so are pages whose files are gone.
3. The files are copied into `republish/` in the state folder, and one headless Claude Code run
   publishes them: `claude -p` with `CLAUDE_CODE_ARTIFACT=1` (the Artifact tool is off in `-p`
   otherwise), `--setting-sources project`, `--allowedTools Read,Artifact`, `--no-session-persistence`.
   The new links are read from its `stream-json` output. Claude Bascule calls no artifact API
   itself and passes no token: Claude Code publishes as the account it is signed in with.
4. The journal lists the new links; a notification says how many pages moved. The sessions are
   not told: a session that later updates its page under the new account publishes it anew.

`bascule artifacts` shows what the active account lacks; `--publish` publishes it now.

## What it puts in other programs

`bascule uninstall` takes all of it out (`leave.rs`); the README's commands run it once the service is stopped,
which would put it back, and before the programs are removed. The accounts and settings stay in their folder.

| | Where | When |
| --- | --- | --- |
| Desktop entries (Linux) | `~/.local/share/applications`, `~/.config/autostart` | Claude in Chrome follows |
| The desktop's accessibility (Linux) | `org.a11y.Status.IsEnabled` | the same; turned off again only when it was off before (`accessibility-on`) and no screen reader is on |
| Native messaging hosts | the browser's folder; on Windows the registry | a browser is installed |
| Flatpak browsers (Linux) | `~/.var/app/<id>/data/claude-bascule` and its host | one is installed |
| The mod | Claude Code's plugins | the user installed it |

## Backups

`bascule export` (and the app's export) writes `claude-bascule-<account|accounts>-<date>.json`
(0600) in the downloads folder (`XDG_DOWNLOAD_DIR` on Linux):

```json
{"format": "claude-bascule-accounts", "version": 1, "exported_at": "…", "app_version": "…",
  "machine": "<hash of the machine id and home folder>",
  "accounts": [{"email": "…", "display_name": "…", "icon": "briefcase", "in_rotation": true,
    "claude_ai": {"cookies": [{"name": "sessionKey", "…": "…"}], "saved_at": 0},
    "claude_code": {"oauth": {"refreshToken": "…", "…": "…"}, "account": {"emailAddress": "…"}}}]}
```

`claude_code` is the account's `claudeAiOauth` and `oauthAccount` (Claude Code's own place for the
active account, its vault entry otherwise). An import puts it back when the account has no
usable sign-in here and the backup's has not ended; a usable sign-in already here is never
replaced. A sign-in that ended is not exported.
Each refresh returns a new refresh token (observed on 2026-11-21 with Claude Code 2.1.330: the
fingerprint changed, the refresh expiry stayed), so a backup's sign-in works until the original
is renewed, and two computers holding the same one end with one signed out at the first renewal.
`machine` (hash of the machine id and home folder) tells the report that it came from another
computer, and keeps the claude.ai session on the computer that made it (claude.ai refuses a
session copied into another browser). An import adds missing accounts, keeps the rotation membership and only fills
what an existing account lacks (sign-in, session, display name, icon).

## Updates

Every machine installs each release by itself, so an update may never leave one without its
service: a release that does not work there gives way to the version before, for good, and an
install stopped at any moment leaves a whole version, which starts with the next session at the
latest. Three guards: the release is tried before it is published, the installer watches over the
version it puts in place, and that version's service watches over itself.

### What is offered, and when

The service asks GitHub for the releases every hour (`check_updates`), and the window when it
opens. It asks again after 1, 2, 5, 15, then 60 minutes when GitHub does not answer (a laptop that
has just woken up has no network yet), and forgets nothing it knew meanwhile; when GitHub's API
refuses (60 requests an hour for an address), the latest version comes from where the website sends
`releases/latest`. Drafts, pre-releases and releases without this system's archive do not count.

**Automatic updates** (`auto_update`, on by default; off when `check_updates` is off) install a
newer release (`update::due`) when:

- the service runs from where the installer puts it (the Programs row of the table under
  [Folders](#folders)), on its usual state folder; a build from source (0.0.0) never updates
  itself, wherever it sits;
- the release is old enough for this machine: each takes it within three hours of its publication,
  at a moment of its own (`update::share_ms`, from the machine's key and the version), so that one
  that does harm can be taken back before it reached them all. When only GitHub's website answers,
  which gives no date, the three hours count from when the service heard of that version;
- it never turned out not to work here (`update-bad.txt`, below), and did not fail in the last day.
  The network does not count as a failure: 5, 15, then 60 minutes later it is tried again; a full
  disk, an hour later;
- nothing an update would cut short is under way: a switch (until `collect_seconds` + 60 s after
  it, its quota re-reads and the artifacts published again), a session to resume, a Claude in
  Chrome move, a sign-in, the Claude Code mod's install, or someone using the window (until it is
  left alone for five minutes, an hour at most). Something that has been under way for a day is
  stuck, and no longer waited for.

A session to resume holds the update because the list lives in the service's memory, which the
update ends. One being collected, sent or confirmed (`pending`, `sending`, `sent`) always holds
it; these last minutes at most. One waiting on the person (`ready`: « Send » not clicked;
`needs_you`: a dialog open) or on an account coming back (`waiting`) holds it for a day at most
since its last change: nothing else ends such an entry until the session starts a turn (typed,
or continued by Claude Code), is closed (its mod stops polling for a minute), or is dismissed.
After that day the update withdraws it as « Dismiss » does (a request the mod holds is
cancelled), journals `resume.withdrawn`, and installs.

The service downloads everything first, while it works as usual (`update::fetch`: that version's
`SHA256SUMS`, installer and archive, in `<state>/update`), and installs only files whose checksum is
listed. When what it knows of the releases is older than two minutes, it asks once more: a release
taken back meanwhile is not installed. Then it runs the installer with
`CLAUDE_BASCULE_VERSION=<version>` and `CLAUDE_BASCULE_ARCHIVE=<the file>`, which stops the service for
a second or two. The installer runs on its own: a systemd unit of its own on Linux (the service's
unit stops all its processes when it restarts), a process group of its own on macOS (launchd stops
the service's group), and a process group of its own, out of the window's job, on Windows, started
as `Get-Content … | Invoke-Expression`: where a group policy asks for signed scripts, PowerShell
runs no script file, whatever `-ExecutionPolicy` says.

**The « Update » button** (`update.install` on the local endpoint) takes the same way, without the
waits: no turn, no day after a failure, and a version that did not work here is given another
chance. Without a service that answers, the window does it itself.

### The installers

`install.sh` and `install.ps1` come with each release, and the versions already out update with
them. In this order:

1. On Linux it looks for the user's systemd first. One that is there and does not answer is waited
   for, a minute and a half, then nothing is changed (75): taken for absent, its service would give
   way to a copy that ends with the installer's own unit.
2. One installer at a time: it holds the folder `<state>/update-lock`, with its process number in
   `pid`, from its first second to its last, however it ends. That folder is what says that an
   install is under way (`update::installer_runs`), to whatever would start a service it finds
   stopped. The installer touches it before each step in which the service may be stopped: one left
   by a computer that was turned off is not believed for longer than ten minutes, even when that
   number is another program's since. Started by the service for a version listed in
   `update-bad.txt`, the installer stops there (services up to 0.18.1 do not read that list).
3. The archive is downloaded when it is not given (five tries, a line silent for a minute is given
   up), checked against `SHA256SUMS`, and unpacked beside what is installed, once the disk is seen
   to have the room. The new program must run (`--version`) and be the version asked: one built for
   a newer glibc changes nothing.
4. The programs in place and the extension are kept (`previous/`: hard links on Linux, a clone on
   macOS, a copy on Windows). `<state>/update-trial/` says which version is on trial, over which
   one.
5. The service's program is replaced in one step: a rename on Linux, a swap of the two apps on
   macOS (`renamex_np`, by `bascule setup-step swap`), a replacing rename on Windows once the
   service is stopped. The window's program and the extension follow, the extension's manifest
   last. At any moment the program that starts with the session is a whole one, old or new; a
   service whose extension folder is of another version than its own (`update::whole`) knows that
   its install was cut, and has that version installed again (`update.repaired`; when it does not
   help, a day later, then each week).
6. The service starts again, in the place of the one that runs, however that one was started: by
   the system, or by hand (it is the process that listens on the service's endpoint). A Claude Code
   it runs is waited for first (a minute and a half at most): it may be refreshing a token, and
   services up to 0.18.1 do not wait when they are asked to end. On macOS, `launchctl bootout`
   comes back before the service is gone, and `bootstrap` is then refused: the script waits, and
   tries again.
7. The new service must answer with its version within two minutes, and be the same process, still
   answering, a minute later. (One look that gets no answer says nothing.) The window opens again
   in between, when it was open (`--after-update`: as it was, without taking the keyboard).
8. Otherwise the previous programs come back, the previous service starts and must answer, and the
   version joins `update-bad.txt`: the service never installs it again by itself, only a newer one.
   It does not join it when the version is not what is wrong: its programs could not be put in
   place, or the service from before could not be ended. Going back by hand
   (`CLAUDE_BASCULE_VERSION=<older>`) lists the version left as well, so it holds. Installing a
   version by hand takes it off the list. Versions up to 0.18.1 do not know `switch.json` ([The
   vault](#the-vault)), and switch accounts without it: when one comes back, by itself or by hand,
   the installer removes that note, and the version that follows looks for whose sign-in is in
   place as it does after 0.18.1.

An install typed in a shell where `CLAUDE_CONFIG_DIR` is set ends with `bascule status`, which tells
the service of that folder: it cannot see a shell's variables. The service then starts again there;
the installer waits for it, and starts it where the system does not.

Their exit codes: 0 installed; 1, 3 (no room) and 75 (the network, a systemd that is busy): nothing
changed; 4: the version does not work here, the one before is back; 5: refused, it did not work here
before; 6: no service answers. The last line of the output says why.

### A version on trial

The installer watches for a minute; what comes later is the service's to see (`update/trial.rs`).
Its start is counted as soon as it has the service's place, before it reads or writes anything: one
that finds the place taken ends, and says nothing of the version. Two minutes later that run counts as good: after the
second good run (a version can start once, then fail on what it wrote), or a week, the previous
programs are deleted (installing that version again meanwhile keeps them). At the third start in a
row that did not last two minutes, with no installer at work, the service journals
`update.giving_up` and starts the installer kept with the trial, which puts the previous version
back as above. A service that is asked to end does not count.

### What is said

`update.json` (state folder) records the update under way: the version it starts from, the one it
installs, when, and who started it. The installer's output goes to `update.log`, its exit code to
`update.exit`. The service the installer starts journals `update.installed` once the installer has made
sure of it, and the app then shows « updated to <version> » once. Otherwise `update.failed` says why:
the installer stopped, or did not finish within 20 minutes; the attempt then stays in `update.json`
with the time of the next try, and in the window (`update.failed` in the service's state) until a
newer version runs. A version that gave way is journaled `update.went_back` by the program that was
taken away (`bascule setup-step went-back`), so that it is said, in the user's language, whatever the
version that came back knows. A notification comes when a version does not install, when one gave
way, and when the machine has been behind for three days. A check that fails four times in a row is
journaled `update.check_failed`.

`tools/update-lab.py` tries all of this for real, on the three systems: CI runs it when a change
touches the updates, and the release workflow with the packages it is about to publish, from the
version people have. A release that fails there is not published. On Apple silicon
(`apple-silicon.yml`) it is tried just after, and made a pre-release if it fails.

## What a restart remembers

Every update restarts the service. `state.json` (state folder) keeps what must not be said or found
out again each time: the accounts at their limit and until when, that « no account left » was said,
the accounts the user was asked to sign in to claude.ai, and, on macOS, the version the
Accessibility permission was asked for. It holds no token.

## Proxies

A machine that reaches the internet through a proxy only gives it to Claude Code in the shell's
variables or in `env` of its settings; the service sees neither. `proxy.rs` looks in the service's
environment, in the company's then the user's Claude Code settings (`managed-settings.json`,
`settings.json`: only the proxy's variables are read), then in `proxy.env` (settings folder, 0600),
where the installer keeps those of the shell it was run from. `HTTPS_PROXY`, `ALL_PROXY`,
`HTTP_PROXY`, `NO_PROXY`, `NODE_EXTRA_CA_CERTS` and `SSL_CERT_FILE` count, in either case for the first
four. Only `http://` proxies can be used; another kind is said in the journal and left out. The
Claude Code the service runs in an account's own folder, where the user's settings are not, is told
of them.

## For other programs

`bascule usage --json` prints each account's windows as the service last read them, numbers only:

```json
{"fetched_at": "2026-11-19T20:55:12Z", "accounts": [{"place": "active", "fetched_at": "2026-11-19T20:55:12Z",
  "windows": [{"name": "seven_day", "percent": 71.0, "resets_at": "2026-11-24T07:00:00Z"}]}]}
```

`place` is `active` or `rest`; window names are `five_hour`, `seven_day`, `seven_day_opus`,
`seven_day_sonnet` and `model:<name>`; a window whose reset time has passed shows 0. No name,
address, token or fingerprint, and no network request (it asks the local service). When the
service does not run, it exits with a non-zero code and prints nothing on stdout.

### Reporting a usage limit

A program in front of Claude Code (a proxy such as Claude Passerelle) sees a refused request
before any session does. It reports it, and Claude Bascule switches as for a session's limit
(setting `switch_on_limit`; the switch rules above):

```sh
bascule limit --source passerelle --claim five_hour --resets-at 1796320554 --request-at-ms 1796302554000
```

or, on the local endpoint, `{"id": 1, "method": "limit.report", "params": {"source": "passerelle",
"claim": "five_hour", "resets_at": 1796320554, "request_at_ms": 1796302554000}}`. Every field is
optional:

- `claim`: the response's `anthropic-ratelimit-unified-representative-claim` (`five_hour`,
  `seven_day`, `seven_day_opus`, `seven_day_sonnet`); anything else counts as the week.
- `resets_at`: its `anthropic-ratelimit-unified-reset` (Unix seconds; `resets_at_ms` in
  milliseconds); without it, five hours.
- `request_at_ms`: when the refused request left. A request sent before the last switch was the
  previous account's: the report then changes nothing (`already_switched`).

No token, address or account name is sent: Claude Bascule knows which account is active. The
answer (one JSON line):

```json
{"switched": true, "from": "pro", "to": "max", "active": "max"}
{"switched": false, "reason": "none_available", "active": "pro", "back": {"account": "pro", "at_ms": 1796320554000}}
```

`reason` is `already_switched`, `auto_off` (automatic switching or `switch_on_limit` is off: the
account is still marked exhausted until its reset), `none_available` (`back`: the first account to
come back, and when), `switching` (`to`: Claude Code holds the switch up, which goes on by itself) or
`failed` (`error`: an account has room, and could not be moved in). After a switch, every Claude Code
session uses the new account from its next request: the proxy replays nothing and reads no
credentials. A session that stopped on the limit is offered for resume as usual (the Claude Code mod).

## The service: one at a time, always there

Everything here depends on one process that runs day and night (`daemon::run_service`). It is
written so that none of its own failures lasts, and that none is silent.

**One at a time** (`alive::Place`). The service holds a lock on `<state>/service.lock` for the life
of its process, however it ends. One started by hand waits up to 15 s for it (up to 90 s while the
other one says that it is ending), then says that the service already runs and exits with code 4. The
system's own (systemd, launchd) waits for as long as it takes: it would otherwise be started again
every few seconds while somebody runs another one. A service from before this lock (0.18) is known by
its endpoint, which answers. Where one has its place and nobody answers (a home two computers share,
the service on the other one), `bascule switch` does the switch itself and says so.

**Started again by the system's own way** when it ends, whatever ended it:

| | What starts it, and starts it again |
| --- | --- |
| Linux | the systemd user unit (`Restart=always`) |
| macOS | the LaunchAgent (`KeepAlive`) |
| Windows | the `Run` entry starts `bascule-app --service` with the session: a small parent (`alive::keep`) that runs `bascule-app --service-run`, the service itself, and starts it again after 1, 2, 4… 60 s; no administrator right, no window |
| Linux without a systemd session (WSL, a container) | nothing does: see below |

**Started again by whoever finds it gone** (`revive.rs`). The mod's link of each session, the
browser's host, the window and the command line start the service when nobody holds its lock and
nobody answers for 20 s (at once for a command a person typed): through launchd, Windows' parent, or
the command of the desktop's autostart entry the installer wrote where there is no systemd session.
Where systemd runs and has the unit it is left to it, which starts it again for ever: one that is
stopped was stopped by somebody. One start at a time (`revive.lock`), then not again for 1, 5, 15
minutes, then an hour, while it does not hold (`revive.json`). Never while an update is under way:
`update.json`, less than 10 minutes old and with no exit code yet, or the folder `update-lock` an
installer holds. Never one the person turned off: an autostart entry with `Hidden=true`, an agent
launchd has disabled, a program taken off Windows' startup programs. Elsewhere than under systemd a
service ended by hand comes back as soon as something looks for it. The journal has `service.revived`
with who did it.

What they start (`platform::start_apart`) holds nothing of theirs: not their output, not their
folder, not a session's `CLAUDE*`, `ANTHROPIC_*` and `BASCULE_*` variables. And it is nobody's child:
when a session ends, Claude Code ends what its programs started, from parent to child. On Linux it
is started twice over (the first child ends at once), on Windows by `bascule-app --start-service`,
which ends as soon as it has started the parent.

**Never stuck unseen.** The loop (`daemon/turns.rs`) turns once a second, in named steps, and nothing
slow runs in it: quota reads have threads of their own (`daemon/reads.rs`; a caller that needs fresh
numbers waits 8 s at most, and a switch waits for a token being renewed). `alive::pulse` holds the
step the loop is at and since when: `state` gives it past five seconds (`busy_ms`, `step`), and the
popup's state since when past a minute (`busy_since`). A watchdog thread ends the process (code 75,
`loop.stuck` in the journal with the step) when the loop stays 3 minutes in one step, or when its
endpoint answers nobody for as long, or another process answers there (`endpoint.lost`: the state
folder was removed, or put back from a copy). The time a computer sleeps does not count. It waits for
nothing that may hang with the rest: fifteen seconds for its own look at the endpoint, four for the
journal, and a minute at most for what must not be cut (`stop::hold`: a token being renewed, a
switch). systemd's own watchdog, fed by the loop only, covers a process that does not run at all: the
service arms it itself (5 minutes, `WATCHDOG_USEC=` on the socket `NotifyAccess=main` gives), since a
unit file can outlive a return to an older version that would never feed it.

**A panic** in any thread is written in the journal (`service.panic`: thread, place in the code, what
it said, long runs of letters and digits cut out), once per place every ten minutes. It frees what
the thread held: flags are `sync::Raised` guards, locks are `sync::Mutex`, which a panic does not
poison (use it, not `std::sync::Mutex`, for what threads share). A step of the loop that panics is
left out for 1, 5, 15 minutes, then an hour, and the others go on; the third time in a row the user
is told.

**Asked to end** (SIGTERM, Ctrl-C; `stop.rs`), the loop is woken, starts nothing more, waits for what
must not be cut (a minute at most: ended between Anthropic's answer and the save, an account would
lose its sign-in), journals `daemon.stop` and ends with code 0. With nothing of the kind under way it
ends within some tens of milliseconds: launchd refuses to load a service that has not ended. The
installer of a version up to 0.18.1 does not wait for that at all, and without systemd the service it
starts finds this one still there and gives up: one goes back with the latest installer
(`CLAUDE_BASCULE_VERSION=0.18.1`), which waits.

**Its files** (`kept.rs`). One that cannot be read is set aside as `<name>.bad`, said once
(`file.unreadable`), and made again when it can be: `accounts.toml` from the vault's folders (each
keeps its address in `.claude.json`, else the last state has it; an account removed on purpose has no
folder), in the order last shown; `config.toml` from the last state, `snapshot.json`, when that state
says there was a file: without one the defaults of this version count, and stay unwritten. A running
service leaves a file that is empty alone for ten seconds, since `cat new > config.toml` empties it
first. A `config.toml` that cannot be read changes nothing: the settings stay as they were, the
person is told at which line it stops, and the next change made in the window writes a whole file
again (the one before stays as `config.toml.bad`). At its start the service also takes from
`snapshot.json` the quotas read before, and removes the temporary files a killed write left (each can
hold a sign-in).

**A clock set back** (a computer that keeps local time in its hardware clock, put right by the
network some seconds after the start) would hold every « at least an hour since » for as long, and
have a limit taken for one of before the last switch: the loop compares the clock with the time that
goes by, and brings those times back by the same step (`clock.set`).

**At rest** it leaves the computer alone: Claude Code's config and the account list are read when
their file changed, `snapshot.json` is written when something changed, every 30 s at most (new
settings at once), without a flush. `crates/bascule/tests/idle.rs` holds it to that.

## Local endpoint

The service answers the app, the CLI and the Claude Code mod's `bascule mod` processes on
`<state>/bascule.sock` (Unix) or, on Windows, on a 127.0.0.1 port written with a random key in
`<state>/control.json`; one JSON request per line, 16 MB at most (8 MB for a browser's socket), sent
within 30 s. At most 400 clients at once, 32 on a browser's socket: the next ones are closed at once.
`ping` is answered without waiting for anything (`{version, pid, ending, busy_ms, step}`): only what
answers it is a service, since a port written in `control.json` can belong to another program by the
next start.

What a person asks (a switch, a resume, a re-read, a renewal) is given up when the loop does not come
to it within 45 s: the answer says that nothing was done, and nothing is (`request.dropped`). A limit
or a new sign-in is taken in whoever still waits for the answer.

## Folders

| | Linux | macOS | Windows |
| --- | --- | --- | --- |
| State (vault, log) | `~/.local/state/bascule` | `~/Library/Application Support/ClaudeBascule` | `%LOCALAPPDATA%\ClaudeBascule` |
| Settings, accounts | `~/.config/bascule` | same as state | `%APPDATA%\ClaudeBascule` |
| Programs | `~/.local/bin` | `~/Applications/Claude Bascule.app` | `%LOCALAPPDATA%\Programs\ClaudeBascule` |
| The version before, while the new one is on trial | `~/.local/share/claude-bascule/previous` | `~/Applications/.claude-bascule/previous` | `previous` in the programs' folder |
| Service | systemd user unit `claude-bascule` | LaunchAgent `io.github.moukrea.claudebascule` | `HKCU\…\Run\ClaudeBascule`: `bascule-app --service` |

On Linux, `XDG_STATE_HOME` and `XDG_CONFIG_HOME` name the parents of these folders. A shell that sets
them is not the environment systemd starts the service with: when only the usual folders hold an
account list or a service, those are used.
