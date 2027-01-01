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
- An older version's `<dir>/.config.json` is read before `.claude.json` when it is there and not empty,
  with or without `CLAUDE_CONFIG_DIR` (2.1.337): it is the global config then (`Slot::with_its_config`).
- Claude Bascule works in one of these folders: the setting `claude_config_dir`, else the default one. The
  service does not see the terminals' variable. A command typed in a terminal compares the two
  (`Paths::here`). It sets the setting where nobody was ever signed in to the default folder (signed out for
  a moment, it is still the one: `switch.json`); otherwise it says that the terminal's Claude Code is
  another one, and prints the line that would change it. `CLAUDE_CONFIG_DIR=~/.claude` is not the default
  either: its config is `~/.claude/.claude.json`, and on macOS its keychain item another one; with the same
  sign-in and a config of its own, that folder is taken. Claude Bascule's own folders, laid out the same
  way, are never taken for Claude Code's.
- When the setting changes, the service starts again there. The account in use in the former folder stays
  signed in there, the only place its sign-in is: a notification names it (`claude.folder`), and the mod
  leaves that Claude Code. With a settings file nobody can read, the service and the command line stay in the
  folder of the last state.
- `.credentials.json` holds other keys (MCP logins under `mcpOAuth`): only `claudeAiOauth` is ever
  written, every other key is kept.
- A running Claude Code re-reads its credentials when the file's modification time changes, before
  its next request. A switch therefore reaches every running session at its next request. On macOS
  it keeps the keychain's answer for 30 s (2.1.337): until then a limit is still the account left's,
  and no session is resumed (`Slot::keeps_ms`).
- A refresh token serves once: each refresh returns a new one, which retires it. It must have **one**
  live copy: copying it makes two holders, and the first refresh invalidates the other. Claude Code
  saves the answer only if the token it sent is still in place, and drops it otherwise.

### What a switch costs a conversation

Two things of a conversation stay with the account it was held on:

- What Anthropic keeps of it to read it fast (the prompt cache, one hour): caches are apart between organizations.
  Each session's first request on another account has the whole conversation read, and written to that account's
  cache. Measured on 25 December 2026, on ten long sessions: 120,000 to 330,000 tokens each, a million for a switch.
  Over two days and a half with eight switches, that was a tenth of all they wrote there, and half of what their own
  compactions had them write.
- Claude's thinking, for the later models: a block of Claude Fable 5.2, Mythos 5.2, Opus 5.6, Sonnet 5.6, Sonnet 5.5
  or Haiku 5.5 is read on the account that produced it alone. Elsewhere the API leaves it out, without an error nor a
  charge; back on that account, it is read again
  ([Preserved thinking](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking#account-bound-thinking)).
  Nothing can take it along: the blocks are sealed. A compaction has the same effect on the account itself.

Claude Code notes it in the transcript: an attachment `credential_org` names the organization (at a start, after a
compaction, and when it is another one), a notice (« Claude can't use thinking from another organization ») comes before
the request when the model's thinking stays behind, then `thinking_drop` with how many blocks were left out.

The mod says what it was about once Claude has answered there (`movedTo`, `readAgain`, `sayRead`). The service tells each
session of a switch (the command `account`), but for one with a token of its own. What the session says, and the journal
(`session.reread`), is the first answer of the main loop on the other account that had 40,000 tokens or more read anew
(the first request of a new session has some 25,000: Claude Code's instructions and tools), and more than were kept.
Nothing is said when that is not sure, or there is nothing to say:

- this process saw no answer of that conversation on the account before: it has just begun, or was opened since;
- Claude Code is back on that account before it made any request, or nobody was signed in before the switch;
- the session has a key in its shell: it is told of no usage window;
- the conversation is shorter than at its last answer there: compacted, or taken back, it is another one;
- on macOS, for as long as Claude Code may keep the sign-in it had (`Slot::keeps_ms`), an answer that read little.

So a switch is made when it has to be, and Claude Code never goes back to an account for its own sake
(`engine.rs`).

### Whose tokens they are

Since December 2026 a sign-in writes who it is for next to the tokens: `claudeAiOauth.accountUuid` and
`organizationUuid`, the same as in `oauthAccount`; a refresh keeps them and does not add them to an
older block. `.claude.json` names an account too, but every session rewrites that whole file, at times
from an older copy: seen a few hundred milliseconds after a switch, the old account's name was back
over the new account's tokens. So the account in use is the one whose tokens are in place
(`vault::active_account`): their own ids first, then what Claude Bascule itself put there last
(`switch.json`, below), then `.claude.json`. Its name is put right 3 and 10 seconds after a switch, and
whenever it stays wrong for five seconds (a `/login` writes the tokens and the name one after the other:
2.1.357 reads the account's profile first, then removes what was there and writes both within 50 ms).

An account whose address changed at Anthropic is the same one, since its ids are: it goes by the new
address from then on, in `accounts.toml` too (`accounts.email_changed` in the journal, one
notification). The list is written first, then the account's vault entry, then the tokens of a new
sign-in: cut short in between, the next try ends it. It does not go back to an address it left less than a
day ago, which a session can write from an older copy, and a new address another account of the list has
is refused. The same address in another organization is another account: another plan, and other
people who may read what its sessions send.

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
it until it is touched, some five seconds later. It holds the first two for as long as the server takes
to answer, 30 s at most for each request (2.1.337).

Who holds the first two is noted in `<dir>/.oauth_refresh.lock.owner` (2.1.332 to 2.1.357): the process
(`pid`, and `procStart`, its start: the 22nd field of `/proc/<pid>/stat` on Linux), the computer and its
view of the processes (`pidDomain`: `linux:<machine-id>:<link of /proc/self/ns/pid>`, `darwin` or
`win32:<name>`; `pidSpace`: the computer's name, with `#` and the same link on Linux), and when each
folder was made (`lockBirthtimeMs`, `legacyLockBirthtimeMs`). The note goes with the lock, and stays when
the process is killed. Claude Code can take over a lock whose process is no more without waiting for its
minute, by that note and behind a flag. Its rule: the folder has not moved for 7.5 s (a live holder touches
it every five), the note is about this very folder, this computer and this view of its processes (16 of them
at least on Linux), and no such process is left. A start noted in another way than by a plain number says
nothing: the process is then taken for alive.

Claude Bascule takes the same locks for each change it makes (`claude_locks.rs`), for the time of the
move only, and never around a run of Claude Code or a request. Its own carry a mark in their time, from
the first instant (made aside, then renamed to the lock's name if nobody has it): left by a program of
ours that was killed, they are removed at the service's next start instead of blocking the sessions.
Any other is Claude Code's, whatever its time, with Claude Code's own delays. The lock of a session that
was killed in a renewal is taken over by Claude Code's rule above, once it has not moved for 7.5 s: a switch
waited more than a minute for it.
Any other that looks abandoned is watched for up to six seconds first: when a computer wakes up every
lock looks old, and its holder goes on.

Without these locks, a switch during a refresh lost the outgoing account's sign-in (the answer was
dropped), and a credentials save under way put the old account back over the new one.

**The macOS keychain** (`keychain.rs`). Claude Code reads and writes its item with the system's
`security` program (2.1.337 for macOS), and macOS lets that program alone read it: any other has macOS
ask the person for their password. An item another program writes (through the system's framework)
becomes that program's: `security`, so Claude Code, can then no longer read it without the person (tried
on macOS 26). So Claude Bascule goes through `security` both ways, and never where it knows that macOS
would ask the person something:

- While the keychain that holds the item is locked, which macOS says without a question. The default
  keychain only counts to make a new item: it may be another one, or be locked and empty on a Mac used
  over SSH, where Claude Code keeps its sign-in in the file.
- After `security` had no answer for ten seconds (macOS asks whether it may use an item another program
  wrote): that item is tried again once it was written, or after 1, 5, 15, 60 minutes, then every 6 hours.

The person is told once that a keychain is in the way (`keychain` in the journal). What cannot be read
just now says nothing of the sign-in: its account stays where it was, with the error on its card, and
nobody is asked to sign it in. It is read again as soon as the keychain opens.

A sign-in goes to `security` on its standard input (`security -i`), as Claude Code gives it: a command
line shows to every user of the computer, and stays in the logs of some companies' tools. `security -i`
reads 4095 bytes of a line, then takes the rest for another command and leaves half the text in the
item: Claude Code keeps to 4032, in hexadecimal; Claude Bascule keeps to 4032 too, and gives the text
itself with its quotes escaped, so that nearly twice as much fits. An item longer than that (a sign-in
kept with the logins of several MCP servers) goes on the command line, by Claude Code at each token
refresh (unless the servers' flag `tengu_sorted_hippo` has it keep the rest sealed in a second item) and
by Claude Bascule at each switch: nothing else writes it so that Claude Code can read it.

Reading an item runs a program each time (about 50 ms), and the service asks who is active every second.
macOS tells any program when an item was written, in a tenth of a millisecond: Claude Code's item is read
again once that changed. A quota read looks at that account's item only, not at the others'.

**Windows' Credential Manager** (`credman.rs`). Claude Code for Windows has a second place for its
sign-in. Tried with 2.1.352 on Windows Server 2025, with made-up accounts and a stand-in for
Anthropic's servers:

- It is turned on by the servers' flag `tengu_windows_credman`, which a session learns as it starts and
  keeps in `.claude.json` (`cachedGrowthBookFeatures`; `cachedFeatureFlags` in older versions), and
  which counts from the next start of Claude Code; or by the person, with
  `CLAUDE_CODE_FORCE_WINDOWS_CREDMAN=1` in the environment or in the `env` of its settings.
- Claude Code then reads the Credential Manager first, the file only when nothing is there. As long as
  nothing is, another account written to `.credentials.json` is taken, by a new run and by a session that
  stays (within half a minute).
- Its next token refresh writes the Credential Manager and removes `.credentials.json`: a session's, and
  that of the command Claude Bascule runs to renew a token (`claude mcp get`) alike.
- From then on another account written to `.credentials.json` changes nothing: sessions go on with the
  first one.
- The item is `Claude Code-credentials/claude-code-user` (`Claude Code-credentials-<8 hex>/…` with
  `CLAUDE_CONFIG_DIR`), a generic one; a long sign-in is cut in parts (`…#0`, `…#1`, counted in `…#m`:
  2.1.337's code).
- Neither `claude mcp get` nor `claude mcp list` learns the flag: an account's vault entry, where nothing
  else runs, keeps its file.

Two states are not seen: a sign-in left in the Credential Manager while the file holds one too (0.18.1
could write one there after the move), and a company's managed settings that turn it on.

No sign of it in use for ordinary accounts: the public reports that name the flag say it is off (August
and September 2026), and one person who turned it on by hand lost a sign-in to it (October 2026). So
Claude Bascule does not write there. Once it is turned on:

- While the sign-in is still in the file, Claude Code reads it there and switches go on. Claude Bascule only
  runs no Claude Code in that folder: its refresh would be the one that moves the sign-in.
- Once Claude Code moved it (the file is gone), nothing is switched any more, no new sign-in of that
  account is started (Claude Code would not read it), and the person is told once (`credential_manager` in
  the journal). The account stays the active one, and Claude Code goes on with it: it is neither signed
  out nor ended (`AccountState::credential_manager`, `credential_manager` in the state), and nobody is
  asked to sign it in.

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
switch is tried again each second, for 100 seconds (`switch.waits` in the journal); the window and the
command line say what it waits for (`switching` in the state), and get their answer once it is done. The
sessions a limit stopped do not wait for one account when another can take them: every ten seconds, while
it is the folder it goes to that is held, another one is looked for, on numbers of now and with room for
their models, and taken. Until it is, the first one is not given up: it has room, so no offered reset is
used and nobody hears that no account is left; a notification says what is waited for. After 100 seconds
everything is looked at again; only a switch made before a limit leaves that account out for a minute.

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
  Never used for that; it is asked what Claude Code works with (`claude_auth.rs`) only while the token
  is good for 15 minutes more, when it sends none.
- `claude plugin …` does the same behind any of its commands, in Claude Code's own place, at each start
  of the service. Claude Bascule runs them with `CLAUDE_CODE_SIMPLE=1` (`claude_mod.rs`): Claude Code
  then never reads the sign-in, and the commands give the same answers.

A refresh is not asked for when the result could not be saved (a full disk: Claude Code does not look
first; the error starts with `disk:`), nor a second time right after one that changed nothing; the service
does not ask for one either while Anthropic does not answer. It is over once the new token is in place and
its locks are given back, whatever the command goes on with. The process is in a group and a systemd scope of its own (one that a
logout lets finish): neither a restart of the service nor a deadline ends it between the answer and the
save.

Claude Bascule checks that the expiry moved and never reads quotas with an expired token: Anthropic
answers those with 429s (`Retry-After: 3600`) on every later try, which is how quota reads stalled for
days in December 2026. Signing in runs `claude auth login --email <email>` in a folder of its own
(« Where a new sign-in lands », below).

### A disk that takes nothing more

After a write that failed, and before a renewal, the service tries to write a small file in the folders of
the sign-ins and of their trace (`vault/obstacle.rs`). When one refuses it (no room, a quota, the folder's
rights, a disk mounted read-only), no account is at fault: none is left out for it, one notification says
which folder it is, and the window, the popup and `bascule status` do for as long as it lasts (`obstacle` in
the state, with its words). Nothing is switched, refreshed or signed in meanwhile: a token that is not sent
stays good. It is looked at again every five seconds, and what failed is tried again once it is over.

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
  run /login" and stops there. After a switch it goes on with the other account at its next message, which
  takes the unanswered one along.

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

A folder a stopped service or a terminal left is looked for once a minute, and taken when it is a minute
old; an unfinished one is cleared after an hour, that of a renewal that failed at once, and that of an
account no longer listed within a minute. A sign-in an older version left in the active account's vault entry (`vault::waiting`) takes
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
computer (looked at again right before it starts), or claude.ai is on that account already.

- **fresh**: the user has just signed the account in to claude.ai, for whatever reason (a session the
  Connector had not seen, after one of claude.ai's sign-in pages was open), and its Claude Code sign-in is
  more than a day old, or ended. claude.ai is on it then: at once and without a word, 30 more days for
  nothing.
- **quiet**: once for each claude.ai sign-in, half way between the ages known to be accepted and refused
  (13.5 days at first). Accepted, it moves the end, and teaches how old a sign-in may be.
- **due**: in its last days, or ended by its time (never one the user signed out of).

`reauth` is a cause of its own (`cic::Cause::Reauth`): the saved session is kept, and nothing is tried
again before a new claude.ai sign-in of that account. Any other failure is tried again after 1, 5, 15, 60
minutes, then every 6 hours, and at once when the Connector connects or Chrome comes back on the
accessibility bus. The setting `auto_renew` turns all of this off.

What a renewal does (`renew::start`), never during a Claude in Chrome move or a sign-in by hand:

1. claude.ai in the browser is put on the account's saved session (`web-session.json`), by the Connector
   (`renew_put`). What claude.ai was on is noted first (`renew_back`, written in `renewals.json`).
2. `claude auth login --email <email>` runs in the account's sign-in folder with `BROWSER` set to
   Claude Bascule's own program and `BASCULE_LOGIN_URL_TO` to a private file in the state folder: started
   that way, the program writes the address there and exits (`login::take_url`), so nothing opens. An
   address without Claude Code's client id is refused.
3. The Connector opens the page in a tab behind the user's and presses **Authorize** itself
   (`renew_consent`, `chrome.scripting` in the claude.ai page), only when the page names the account's whole
   address at that moment. A page that takes real presses only is left to the system's accessibility
   (`a11y_flow.rs`, `a11y_linux.py`), which presses the page of the sign-in under way only (its `state`). It
   brings the page in view: by itself, only when nobody is at the computer. It stays as long as it costs
   nothing to keep true: when a month of journals shows that it never serves for a sign-in (`way` in
   `renew.done`), it goes, and so do the quiet tries if none was ever accepted.
4. Claude Code finishes by itself; its new sign-in takes its place as any other (above).
5. Once nothing else is to renew, claude.ai goes back to what it was, or to where the user put it meanwhile (a sign-in
   on a page of their own, « Switch claude.ai here », a switch that claude.ai follows), and the pages opened for it
   close (`renew_end`). A session that could not be saved keeps its place: it would be the only copy of a sign-in just
   made; the way back is asked for again. It is kept until the Connector says it did it, nothing else starts in the
   browser before, and a service that restarts in the middle does it first. One done as the browser closes is done
   again when it is back: Chrome writes its cookies every 30 s, and those changed while it ends can be lost (seen with
   Chrome 158). The user's own claude.ai pages are not loaded again, unless the account changed or the browser was
   closed meanwhile. An account outside the list has no copy in the vault: the Connector keeps its session in the
   browser's own storage until it is back.

**One browser at a time** (`WebHub::heard`). A claude.ai session is refused in another browser than the one
that signed in, so each Connector has a random id of its own in its browser, sent with what it says; the
native messaging host adds it to its polls. The first one that comes is in charge (right after a start, the one that
was has fifteen seconds to come first: an update does not hand the work over to another profile); the others get no
command and change nothing, until it leaves, or until the user signs in to claude.ai over there while nothing is under
way. A saved session notes its browser and only serves there. What a browser that closed in the middle is owed (its
way back) waits until it comes again, and holds nothing in the one in charge (`WebHub::owed`). Settings → Browser says
so when there are several.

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
  service gives up a sign-in by hand nobody touched for a quarter of an hour. « Sign in » pressed again (the
  window was closed on it) ends it and starts over.
- It also prints `Opening browser to sign in…`, `If the browser didn't open, visit:`, a shorter
  `https://claude.ai/oauth/authorize?z-…&login_hint=…` address whose page ends on a code to paste,
  and `Paste code here if prompted > ` (without a newline).

#### Signing in with the user (`daemon/sitting.rs`)

What is left is asked once (`renew::asks`, `Daemon::ask_to_sign_in`): one notification for all the accounts, when the
first one has `refresh_days_before` days left, again on its last day, and when it ended; while somebody is at the
computer (`presence.rs`), or later on when nobody comes. Accounts signed in one after the other end one after
the other: the first question covers the others for 20 hours (`renew::Asked`). A claude.ai sign-in made less
than an hour ago is about to do it by itself, and is not asked about; one that did not get through (the
browser closed too soon) is. The setting `notify` does not silence it: only the user can do it. An account
kept out of the rotation is asked for on its own card only. `renewals.json` keeps what was asked, so that an
update does not ask again.

On Linux the notification has a button. A program of its own puts it and waits for the click
(`question.rs`), in a systemd unit of its own: the service restarts at each update, and systemd ends all that
runs in its unit; the button would be dead from then on. A desktop that is not there yet is tried again
every minute, for an hour. Where no browser can do it, the click opens the window, which has the other way.

GNOME keeps such a question on the screen until somebody answers. It leaves it by itself ten seconds after it
stopped standing (`daemon/questions.rs`): its accounts are signed in again, or they signed the one it asked for in to
claude.ai; its offered reset was used, was lost, or would help nobody any more since an account has room; the Chrome it
would restart has closed, or can be reached. A newer one on the same subject takes its place at once. The
file it was put with (`question-<ms>.json`) stays in the state folder meanwhile and says what it is about, so that
the service an update starts looks after those of the one before; one of an older version, whose file did not stay,
goes when there is nothing left to ask. `notify-send --wait` closes its own notification when it is interrupted
(SIGINT; libnotify 0.8.0 and later, read in its sources, seen with 0.8.9), and Claude Bascule's program behind it ends as
when the user closes it. One that would not is left alone: ended in any other way, it leaves a dead button there.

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

Closing the window ends the sitting, without a complaint; so does a quarter of an hour without a step. One
started from a card or the banner counts as asked: the question does not come on top of it.
Signed in with another account of the list: that one is renewed, then the right one is asked for once more.
Any other failure gets a second try. A browser that takes more than 90 seconds to answer is said once, with
what to look at; the sitting goes on when it comes, for 10 minutes. When the browser cannot do it (no
Connector, or turned off), the window starts the sign-in by hand for that account (`login.start`), and the
terminal names `bascule login`; nothing else drives the browser meanwhile.

Whether somebody is there: the time since the last input, and a locked session (`presence.rs`). GNOME 50
on Wayland (December 2026) answers `org.gnome.Mutter.IdleMonitor.GetIdletime`; `org.freedesktop.ScreenSaver.GetSessionIdleTime`
is not supported there, and logind kept `IdleHint=no` after three hours without input with the screen blanking
off. KDE and others answer the second one. What the system does not say counts as somebody. The lock is logind's
`LockedHint` on Linux, `WTSSessionInfoEx` on Windows, and `CGSSessionScreenIsLocked` on macOS, whose dictionary has
that key while it is locked only.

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
- With the browser already open (in another profile, say), the same command adds the window to it: this second start
  hands its arguments over and ends. When the first one does not answer within 20 seconds (a computer out of memory, a
  disk that stalls), the second one ends it and takes its place, all its windows lost. On Windows it does not wait for
  one that seems stuck: it asks the user whether to end it, or ends it when it has no window
  (`process_singleton_posix.cc` and `_win.cc`). So **no second start of ours lasts that long** (`opener::hand_over`):
  it is ended after 12 seconds, with all it started, and on Windows none is made before the browser has answered at
  the window by which that start finds it. The sign-in waits for the browser; what it was asked in time is there once
  it answers. A second start goes on when the browser it was for closed at that very moment: it is the browser from
  then on.
- Whether the Connector runs at the next start is read in the profile's `Preferences`
  (`extensions.settings.<id>`): `location` 4 for one loaded from a folder; `disable_reasons` empty when on, 4 for
  a reload under way (over at the next start), 16777216 while Developer mode is off (below, « Updating the
  Connector »).
- Adding a permission without a warning (`scripting`) to the folder's manifest loads with no question.
- Chrome writes over its own command line: `/proc/<pid>/cmdline` becomes one text, its words separated by spaces
  (`a11y::words` reads both).

On Linux, a browser that starts runs in a systemd unit of its own (`systemd-run --user --collect`): an update restarts
the service, and systemd ends everything in the service's own unit. `KillMode=process`: with `mixed` or the default,
systemd ends all that is in the unit once its first process has, which is the next Chrome when somebody presses
Chrome's own « Relaunch », and any Chrome that a launcher starts before it ends itself (seen with systemd 259 and
Chrome 159).

Windows lets a program come to the front only when the one that is there allows it. The window does, right before it
asks the service for a sign-in or a move they clicked (`platform::others_may_come_in_front`): the browser's window
opened behind it.

#### How it is tested

- The decisions are functions of what is known (`renew.rs`), applied by the daemon
  (`daemon/tests/renewal.rs`), on the three systems.
- `tools/cic-e2e-linux.sh --renew` runs the real service, the real Connector and a real Chrome, with a
  throwaway profile and stand-ins for claude.ai, Claude Code and Anthropic (`tools/renew-e2e.py`; its
  `SCENARIOS` say what each one plays): the sitting with the browser closed, open, or open in another
  profile; what a person does in it (sign in elsewhere, by mail, too soon, skip, close, switch); a service
  or a browser that stops in the middle; two browsers; no network; a refused sign-in.
- No unit test starts Claude Code: `login::Program` names the program that signs in, and without a name
  nothing starts under `cargo test`. None reaches the desktop either: a unit test finds no browser, and each way
  out (a page, a notification, the window, the accessibility and its switch, the launchers) refuses
  (`platform::not_in_a_test`). One had opened Claude in Chrome's options in the browser of whoever ran it.
- `tests/cic_e2e.rs` (`renews_`) drives a fixture of the consent page (`fixtures/cic/code-authorize.html`)
  through the accessibility.
- `tools/winmac-e2e.py` (below) presses « Sign in again » in the real window (Windows), and signs in with a browser that
  was stuck when asked (Windows and macOS).
- Not checked: how Claude Code reads `BROWSER` on Windows and macOS (on Windows the address may come
  quoted, which `login::url_from_args` accepts).

## Quotas

`GET https://api.anthropic.com/api/oauth/usage?cedar_ember=1` with the account's access token,
`anthropic-beta: oauth-2025-04-20` and a `claude-cli/<version>` user agent. It returns the 5-hour and
weekly windows (`five_hour`, `seven_day`…, null while a window is not running), one row per limit in
`limits[]`, told by its `kind` (`session`, `weekly_all`, `weekly_scoped` with the model it concerns;
Claude Code's own words for it: "Classify a row on this, never on a label"), and, with `cedar_ember=1`,
the resets Anthropic offers (« Using an offered reset », below). A row of a kind this version does not
know becomes the window `limit:<kind>` and counts for every model when the answer says it is the limit
that applies, or once it has stopped a session. An answer with none of these fields is no answer: it
never replaces good numbers.

Between two reads, a window whose reset time has passed shows 0; when a read fails, the card says
when the numbers shown were read.

**When an account is read** (`daemon/reads.rs`). Each read runs in a thread of its own: a dead
network or a slow token never holds the service. The account in use is read every five minutes
(`active_poll_seconds`), and sooner as one of its windows fills up (`engine::next_read_in`): half
the time the fastest one needs to reach its threshold at its present speed, a minute at least, and
only while another account could take the sessions. Five hours of a small plan were seen used up in
82 minutes, which is more than the five points between the threshold and the limit from one read to
the next. The other accounts are read every fifteen minutes (`reread_resting_minutes`), every five
while nobody has room. A service that starts has the last numbers in `snapshot.json`. Whatever it is at,
the service does not read an account twice within twenty seconds, but for a switch, a new sign-in, the
person's « Re-read quotas » and a limit, once in ten seconds (a test counts the requests of an hour of
each strange state that once asked without end), and for a request refused in a turn nobody knows why (« The
Claude Code mod »): once in ten seconds too, less and less often as long as that tells nothing.

A session's own rate limits (`$.session.usage()`) are what its last answer said: behind the account
whenever another session works, and the previous account's after a switch until the new one answers.
They are never shown. They only count when they are higher than the last read, name the same reset
as the account's own window and came after the last switch: the mod tells each point more, from ten
points under the threshold, and the account is then left, or read, without waiting for the next
read.

What a read that fails means:

| Answer | Then |
| --- | --- |
| 429 | nothing for that long, an hour at most (Anthropic answers an expired token with 429s and `Retry-After: 3600` on every later try). The pause is the token's: another one is read at once |
| 401 or 403 in Anthropic's own words (`authentication_error`, `permission_error`) | its sign-in is refused. At the next refusal, Claude Code renews the token, once (`vault::renew_refused`), if Anthropic took another account's meanwhile: else the fault may be an incident, and a renewal could only lose a good sign-in. It comes back good, or the sign-in is known to be over. Still refused, the account is left and stays out until a new sign-in, and the person is told |
| 403 « OAuth authentication is currently not allowed for this organization » | its plan is refused (« Switching rules »): neither a new token nor a sign-in helps. Its profile is asked, and says |
| 401 or 403 with any other page | the network's (a filter, a proxy, a VPN exit): tried again, and the sign-in is not in doubt |
| no connection, a 5xx | tried again after 30 s, then later and later, up to 5 minutes |
| Claude Code did not renew the token | at the next regular read |

The last good numbers stay meanwhile, and count less once they are old (below). The journal says when
an account's numbers stop and why (`usage.unreadable`), and when they are back; the person is told
when it matters: a sign-in refused, `claude` not found, the account in use unread for an hour while
sessions work, every resting account for six.

### Using an offered reset

**What Claude Code does.** Observed in the lab with 2.1.352, and the request and its life with 2.1.355 too.
`/limit-reset` exists when the servers' flag `tengu_cedar_ember` is `{"enabled": true}`. Claude Code reads
the offers with the quotas: `?at_wall=1&skip_spend=1` as a session meets a limit, `?cedar_ember=1&skip_spend=1`
each time the command runs otherwise. Their block, `cedar_ember`, lists `grants`:

- `id`, `label`, `type`, `resets_total`, `resets_left`, `ends_at`, `paused`;
- `clears`: the windows it refills, `seven_day_overage_included` standing for the models' weeks;
- `use_requires_limit`: it serves once a limit is reached only; `usable_now`: Anthropic's word on it. Claude
  Code goes by that one: at a limit it offers one with `usable_now` whatever `eligible` and `cooldown_until`
  say, and none without it.

A grant that does not refill the limit that was met is not offered. With several, it asks « Which reset do you
want to use? », one line per kind, then it confirms (« You haven't reached a limit yet — use your weekly reset
anyway? » before a limit) and sends:

```
POST https://api.anthropic.com/api/organizations/<organization>/reset_rate_limits
{"program": "cedar_ember", "grant_id": "<the grant's id>", "request_id": "<a random UUID>"}
```

with the headers of a quota read. It waits 25 s for `{"result": …}`:

| `result` | Claude Code says | The next request's id |
| --- | --- | --- |
| `reset` | « Weekly limits reset », and has the stopped session go on | a new one |
| `already_used` | « That reset was already used »; after a request without an answer: « Your earlier reset went through after all » | a new one |
| `not_limited`, `ineligible`, `cooldown` | nothing was used, and why | a new one |
| anything else (`unavailable`, `rate_limited`, `auth_error`, `error`), an HTTP error, no answer | « Couldn't confirm the reset went through »; the second time « Still couldn't confirm your reset · nothing more was used » | **the same** |

So the request's id is what keeps a second try from using a second reset. Claude Code has it in memory only:
opened again, it asks with a new one. A session open elsewhere does not notice that its account was refilled
(330 s watched).

**Why Claude Bascule sends that request itself** (`resets.rs`), with the account's own sign-in, for accounts at
rest and in use alike. A headless run has no such command (« /limit-reset isn't available in this
environment »). An interactive one would have to be driven through its dialogs, whose words change with the
versions, and its request's id would be lost with it: a service killed at the wrong moment could use a second
reset. The lab's `offered-reset` compares the two requests, with each new version of Claude Code.

**The life of a claim** (`resets::Claim`, in `resets.json`; `daemon/resets.rs` applies it). One at a time.

1. What is asked is written on the disk, with its id. Then the account's quotas are read, unless they were in
   the last five seconds (read twice in a row, Anthropic may refuse the account for minutes).
2. On those numbers only, it goes, noted first on the disk. It does not when the offer is gone,
   paused, over, cooling down or not usable now, nor when what it refills is emptier than when it was asked for
   (ten points): the window began again by itself, and the reset would be wasted. Nor at a limit it does not
   refill, as in Claude Code, unless it is about to be lost. Numbers that do not come within
   three minutes end it; nothing was used.
3. `reset`: the account has room at once, its marks go, the stopped sessions go on. For two minutes, a read
   that does not show it yet is of before, and is made again ten seconds later.
4. Refused (`already_used`, `cooldown`…): the quotas are read again at once, then after 15 s. One reset less of
   that offer says that the account was refilled at the same moment by another computer signed in with it: the
   sessions go on there. Else nothing was used, and why is told.
5. No clear answer: the quotas are read again, and one reset less of that offer says that it went through.
   Otherwise the same request goes again after 15 s, 1 and 5 minutes, each time on numbers of then. A refusal
   of a request sent again proves nothing (« Another reset was just started » can be this very one): the numbers
   decide there too.
6. After four tries the person is told that nobody knows, and nothing more is asked. The claim is kept: the same
   offer asked for once more goes with the id it had, and a read that shows it used ends the doubt.

A service that starts finds the claim on the disk: one that may have gone goes on at 5, one that had not goes on
at 2 within ten minutes. The service does not end between a request and its answer, and an update waits for a claim
to be over.

**By itself** (`engine::decide`, the setting `use_resets`; never with the automatic switch off). `ask`, the
default: never. `none_left`: when nobody has room for sessions that work or wait, the offer that ends first, then
the one they can go on with for longest; it refills every window that is full there, so a weekly reset waits while
the five hours are out too. An account nobody could read is tried first. `at_limit`: as `none_left`, and the
account in use is not left at its threshold when an offer of its own refills it: that one is used at 98 %, or at
the limit when it only serves there, before anybody else takes over, once a session of this computer needs it (the
others that have the same accounts see the same numbers). Not used when what is full starts again within half an
hour. An offer about to end is used rather than lost, in both, on any account of the rotation:

| Ends within | Used once the fullest window it refills is at |
| --- | --- |
| 24 hours | 98 %: nothing is left to use there anyway |
| 12 hours | 80 % |

An offer that says nothing of what it refills is for the person only. One that came to nothing is left out for
five minutes, or six hours when Anthropic does not have it any more.

**The same accounts on several computers.** Their sessions stop at the same moment, and each may use a reset by
itself. Before one is used because nobody has room, every account is read, all together, a few seconds at most
(`read_together`): one that another computer refilled has room, and the sessions go there. With the same numbers
both choose the same offer; whoever comes second is told `already_used`, and goes on at 4. What is left are the
seconds between that look and the request, when two computers that chose two accounts each use a reset; Anthropic
allows no second one on the same account right after a first (`cooldown_until`).

The sessions wait for a reset under way, a minute at most, rather than go elsewhere; the limit's answer to
their mod says so (`switching`, with `reset`). Each use by itself is told (`reset.used`: which account, what
it refilled, how many are left). Claude Code 2.1.352 knows another kind of reset too, of the five hours and once a
week (`juniper_tide` in its texts, behind the flag `tengu_nifty_lemur`): Claude Bascule does not know it.

## Switching rules

The decisions are functions of `engine.rs` (`decide`), and its tests are tables of situations, real
mornings among them. `daemon/rules.rs` gives them what is known, whenever something changes (a read,
a limit, a sign-in, a setting) and once a minute, and applies the answer.

- **What an account can do** is worked out from its windows each time: the 5 hours and the week
  always, a model's window only for the sessions that use that model (the ones at work, and the ones
  a limit stopped). A limit that was met is a mark on the full windows alone (`exhausted`), each until
  its own reset, or for ten minutes when the account cannot be read; a read made a minute later or
  more that shows room removes it (an offered reset, a new plan). A model's limit leaves the account
  to the other models.
- **Anticipation**: when one of these windows reaches its threshold (95 % by default, per-window
  thresholds possible), Claude Code goes to an account where every one of them is under its own, on
  numbers read within the hour, at least three points better off, and where the sessions can go on for
  three hours, or longer than here (three points of a large plan's week are hours of work, of a small
  one's five hours minutes). From 98 % on, it goes where it would go at the limit, before the sessions
  stop: to any account with three points more to its wall. An account the person chose over its
  threshold is kept until then, also across an update; one they chose full, until a session meets the
  limit there or a stopped one waits (its offered reset is used on it).
- **At a limit**, Claude Code goes at once: to an account with every window under its threshold; else
  to one with any room at all; else, when nobody is known to have some, to one whose numbers are not
  known (the session says so if it has none).
- **For whom**: the need is looked at from the most to the least: every model of the sessions at work
  and of the stopped ones, the sessions at work, what every model needs. When only a model is out
  everywhere, the sessions that use it wait and the others go on; they are not moved for an account
  with less than three points of room, or half an hour of work. Until its own limit is near, an account
  never gives way to one that does less at a level above: each switch climbs, and the same numbers
  never send Claude Code back and forth (a test tries thousands of situations). A model that worked
  within the hour is no reason to leave an account, but one that has room for it comes first. The model
  an agent was refused on is at work for an hour: nothing tells of the agents that are answered.
- **Which account**: numbers read lately come before older ones. Among equals, the one the sessions
  can go on with for longest, at the pace of a few sessions: the room of each window, its next reset,
  the plan's size (`rateLimitTier`), the end of the sign-in. What is left of a week that ends within
  three days goes first when it is worth a switch (three hours of work): its reset would lose it. Or
  the rotation's order (`next_account_rule`). An account chosen on numbers more than two minutes old
  is read first (four seconds at most); one that cannot be taken is left out for a minute, then five,
  then half an hour, the next one is tried, and the person is told once.
- **Nobody has room**: the first account that will is announced, the account in use included, from
  the numbers and the marks alike, with its day; the margin (`reset_margin_seconds`) comes after the
  reset. One with too little of a model to be worth a switch is back when the window that fills up
  first there starts again. Everything is looked at again at each read, sign-in or setting: an account added, signed in
  again or reset early is taken at once, and at the announced time the choice is made anew, on a read
  of now.
- **Claude Code signed out** (its sign-in ended): it goes to any account that has room, else to the
  first one back, where its sessions wait for the reset instead of asking for a sign-in.
- **A plan Claude Code cannot use** (`daemon/plans.rs`): it ended, a payment is late, or the account has no
  seat any more. Every request is refused then (403), no new sign-in helps, and the account is left like one
  that is signed out. Seen for real on 1 December 2026, a minute after a switch to an account that had all its
  quotas, and again on the 8th: every session refused until its person came back.
  - **What says so.** A refusal does not say whose it is: a session can have a token of its own in its shell
    (`Daemon::on_its_own`: the usage windows it is told of end when no account's do), and a paying account is
    refused once at times (anthropics/claude-code#90875). The account's profile does (`/api/oauth/profile`,
    `organization.subscription_status`: its biller's word). It is asked at once, which takes a second, then
    every five minutes. On another word than `active` or `trialing`, the account is left.
  - **Without that word** (`active`, or a profile that cannot be read), an account is left only when it refuses
    a session again 45 s later or more, and serves nobody meanwhile (a turn answered, or one that runs): for a
    quarter of an hour, then an hour, six, a day. Never two accounts within the hour: what is refused everywhere
    is the session itself, or an incident, and three healthy accounts would be left one after the other. A script
    (`claude -p`) can have a token of its own that nothing tells, and the neighbours of an agent may be answered:
    what refuses these has the profile asked, no more.
  - **It is over** when the profile says `active` after another word, when Claude answers there in a turn begun
    since, or when the person chooses that account. A new sign-in has the profile asked again. The last word
    holds for a day once the profile has none; the computer was off for longer, it is asked before anybody goes
    there (an hour at most).
  - **Meanwhile** nobody is asked to sign that account in, no reset is spent on it, and the sessions that wait
    are tried again only once it is over. The card and the Log say it (`plan.refused`, `plan.works`), and one
    notification what there is to do: a payment is late (`past_due`, `unpaid`, `incomplete`), or the plan is
    over (any other word).

**Who is in use.** An account signed in from Claude Code itself (`/login`) joins the list
(`accounts.adopted`; in a rotation the person made, it stays out of it and they are told), and one of
the list takes the waiting sessions as a switch would. Claude Code writes that sign-in over the one of the
account that was in use, which was nowhere else: once a look at every place has not found it
(`vault::heal`), the journal says so (`claude.replaced`), `renewals.json` keeps it, and the account is
renewed or asked for like one that ended, with that reason on its card. The same is looked at when the
service starts (`in_use` in `state.json`). When nobody is signed in to Claude Code, the
first account signed in or imported in Claude Bascule takes the place. After a `/logout`, nobody
takes it by itself: the person may have meant it, and is asked. Claude Code can also hold a sign-in
that is of no listed account under the name of one (the same address in another organization, a name an
older session wrote back): after a minute, that is said once, with what ends it. A switch would lose that
sign-in, and is refused.

**Sessions nobody sees.** The transcripts written to in the last ten minutes that no connected
session shows, or showed a quarter of an hour ago (`daemon/unseen.rs`, their dates every five minutes,
the end of the ones that count) are Claude Code at work without the mod. Their models count in the
choice; after an hour the journal and one notification a week say that a limit would stop them for good.
A conversation that a synchronized folder brought (Syncthing keeps `~/.claude/projects` the same on two
computers, say) is at work on the other one: its file is dated from before it came
(`transcript::written_here`). Counted, it made a computer where nobody works tell of sessions nobody sees,
of each switch, and count as one where an offered reset is worth using.

**What is told** (`daemon/notices.rs`), once per situation, restarts included (`state.json`): a switch,
why, and what becomes of the stopped sessions; nobody left, who comes back and when, what would help; a
limit that nears with nowhere to go, with the accounts that only need a sign-in and the resets offered,
with a button that uses the first one on Linux; an account that has room and could not be taken, and who
comes back first when nobody else can take over. No notice for what the person asked for, nor, on a
computer where no session is at work or waits, nor worked within the hour, for the switches its
accounts' numbers cause (other computers use the same accounts): the Log has them.

**What Claude Code works with** (`claude_auth.rs`). `claude auth status`, asked at the start and when
Claude Code's settings change (never with a token about to end), says whether it uses the sign-in at
all: with an API key, a helper or another provider in its settings, a switch changes nothing, and the
window says so. On a computer whose company accepts some organizations only (`forceLoginOrgUUID` in its
managed settings), the accounts of another one are left out, and their cards say it: Claude Code 2.1.352
stops every new session with "This machine requires organization …".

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
JavaScript module). Observed with Claude Code 2.1.337 and 2.1.352; the mod needs 2.1.333 or later
(2.1.332 has no `session.state` event, and refuses the whole module).

**Install.** The mod's files are embedded in the binary. The service writes them as a local
marketplace in `<state>/claude-mod` (`.claude-plugin/marketplace.json` and the plugin `bascule/`,
with a `hooks/where.js` naming this machine's `bascule` and the app's version), then runs Claude
Code's own CLI: `claude plugin marketplace add <state>/claude-mod --scope user` and `claude plugin
install bascule@bascule --scope user` (`claude plugin uninstall` and `claude plugin marketplace
remove bascule` to remove it). Each command has a minute to answer, and runs with
`CLAUDE_CODE_SIMPLE=1`: without it (Claude Code 2.1.352), one that started up to half a second before
a switch writes the previous account's name back into `.claude.json`.

The service does it by itself (`claude_mod::look_after`): it looks at `claude plugin list --json`
at its start, when the file behind `claude` changes (looked at every minute) and once a day, and
installs the mod when Claude Code can run it. It says so in one notification. Off with the setting
`offer_claude_mod` (« Install the mod by itself »), which « Remove » turns off as it is pressed. That
is the only removal there is: a list without the mod may have been lost, or the Claude Code folder
made anew, and the mod is installed again. (« Remove » in a version up to 0.18.1 is read once from
the journal.) A refusal (an organization's policy) is said once, and tried again when Claude Code's
or the app's version changes (`<state>/mod-refused.json`). An entry of the list with `errors` runs in
no new session, although it reads `enabled` and has its version (seen with its folder deleted: the
files are then written again). `claude plugin validate` says whether Claude Code would load the
module: one event name it does not know, and it loads none of it, which otherwise only a session's
debug log says.

**Updates.** Claude Code loads a local marketplace's plugin in place, from the folder. When the app
updates, the service rewrites the files at its start and runs `claude plugin update`. An open
session goes on with the mod it loaded until `/reload-plugins`: the service asks its mod to run it
(`{"type": "reload"}`, `$.command.run`) when the mod's code changed (`claude_mod::code`, in
`where.js` and in every report: most releases do not touch it), once the session has been idle for a
minute with nothing to resume, and only when Claude Code would load the files. A session opened with
a mod up to 0.18.1 ignores that request: the app shows « older mod » on it until it is started again.

**Transport.** The mod reaches the service through the `bascule` command, never over the network
and without reading the endpoint's key: `$.process.spawn` keeps one `bascule mod link` child per
session, which long-polls `mod.next` on the local endpoint (Unix socket, or the Windows port and
key it reads itself) and prints each command as a JSON line; `$.process.run` of `bascule mod
report` sends a report (JSON on stdin) to `mod.report`. Both start in `/`: a child starts in the
session's folder otherwise, and fails to once that folder is deleted (a worktree). The link ends
with its Claude Code process (its parent, or `CLAUDE_PID`); a session whose link stops polling for
a minute is dropped, a sleep of the computer aside. The children inherit the session's environment,
where a shell can name other folders (`XDG_STATE_HOME`): the service writes its own state folder into
`where.js`, and the mod passes it on (`BASCULE_STATE`).

**What the mod reports** (`mod.report`, one JSON object). Every report since protocol 2 (`protocol`,
after 0.18.1) says where the session stands, so that none depends on one that was lost: `session`
(its own name: the conversation it started with and its process), `conversation` (the one it shows
now: `/clear` and `/resume` change it with no `session.start`), title (the first prompt's first line,
else the folder), folder, `interactive` (a `claude -p` run is not offered for resume), status,
`busy_at_ms`, `turn_at_ms` and `turn_end` (the last turn of the main loop, and how it ended), Claude
Code's and the mod's versions, `stop` (the limit that stopped it, until a turn starts), `request`
(what became of the last resume request), and `limits` with `limits_at_ms` (what its last answer said
of the account's usage windows, and since when: "Quotas" above). `kind` says why it reports: `hello`
(at `session.start`, and when the service asks: it restarted), `state`, `title`, `turn` (a turn the
service waits for started or ended, or one ended in an error), `limit`, `resume`, `usage` (while a turn runs, looked at every
20 s: a point more of a window past `watch` percent, which the answers to its reports give), `browser`
(it is about to use Claude in Chrome) and `step` (a request was refused). These two go apart from the others,
which do not wait for their answers. A
report the service does not hear is followed by a `hello` until it does. A report up to 0.18.1 says what
its kind names only, and no turn.

- `limit`: a turn stopped by a usage limit, once per turn. Where settings hooks run,
  `classic.StopFailure` with `error: "rate_limit"`. Where they do not (an organization's built-in
  guard skips `classic.*` hooks in a person's mods), a main-loop `turn.complete` with `reason:
  "error"` while one of `$.session.usage().rateLimits` is at 100 % and not reset yet, unless
  `StopFailure` named another error: those numbers are the last answer's that carried them, so
  after a switch they are the previous account's until the new one answers. `claim` is the full
  window (`five_hour`, `seven_day`), `resets_at_ms` its reset: Claude Code fills the session's rate
  limits from the response's `anthropic-ratelimit-unified-5h-*` and `-7d-*` headers
  (`-utilization`, `-reset`, `-status`), on a subscription only (an API key leaves them empty).
  Model-scoped weekly windows are not in a session's rate limits: without a claim, the service
  reads the active account and takes the windows at their wall.
- `StopFailure` comes for a subagent too (`agent_id`): the report says `agent`, with Claude Code's words
  and the agent's model (`message`, `model`; not up to 0.18.1), which can be another one than its
  session's. The account is handled, and the session is left alone, since its main loop works on: what it
  is told promises nothing of its going on. The account's plan refused to an agent is told the same way
  (`plan`). Claude Code starts the next agent some 60 ms later, whatever the hook waits for: those started
  before it changed account are refused too. (That is what is left when a request could not be made again,
  below.)
- A process that comes to show a stopped conversation (`claude --resume`, `/resume`, the agents view,
  which moves it to a new process under a new id, a reload of the mod) knows it from
  `$.session.messages()`: the last answer is « You've hit your … limit ». Its stop says
  `how: "start"`, and the service reads the rest in the transcript.

**A refused request is made again in its turn** (`daemon/steps.rs`). Claude Code raises `turn.step` around
each request of a turn, the main loop's or an agent's, and a hook there can make it more than once. One that
Anthropic refuses streams a single chunk, what Claude Code says of the refusal, and has a result with no
`stopReason` (2.1.358; a request it tries again by itself streams a chunk for each try). The mod holds the last
chunk of a request for half a second, or until the next one, and asks the service about a request that ends there
(`mod.report`, kind `step`: `agent`, `model`, when it went and was refused in `sent_ms` and `at_ms`, `tries`;
`claim` and `resets_at_ms` as for a limit, `stale` when that window was full before the request went already,
`retried` when Claude Code tried it again by itself).
Told `again`, it sends the request once more, with the sign-in Claude Code has by then: nothing of the refusal is
shown or written, no menu opens, no message is sent, and an agent is not lost, which Claude Code gives up when its
request is refused (a workflow gets null for it).

- The service answers once Claude Code can use an account that has room: after a switch, one that Claude Code
  holds up included, and on macOS once it no longer goes on with the sign-in it had. Two minutes at most: an
  agent that shows nothing for ten is given up (2.1.358). Those that went before a switch only wait for that.
- **What refused it.** A window that this refusal filled in the session's figures: it is handled as any limit.
  Else nothing says: a model's week, a sign-in or a plan that ended, an outage, a request that is wrong. (After a
  switch, the figures are the former account's until the new one answers: what they say then is of no account.)
  The account in use is read, and its profile asked when the refusal came at once, together for those refused
  together. What these say decides: its model's week counts as a limit. Nothing against the account, or no
  answer: the refusal goes its way.
- An agent refused at once by an account that has room and answers goes again there after 5 seconds, then 15:
  nothing else brings it back, and Anthropic asks to slow down at times (« not your usage limit »).
- The refusal also goes its way when nobody has room, when the automatic switch or `switch_on_limit` is off, for a
  session's own when `auto_send` is (the person wants to be asked before it goes on), for a session with a key
  or a token of its own, without the service, and after eight tries. All the rest of this
  chapter is then what follows. `BASCULE_NO_AGAIN` in the service's environment has every refusal go its way:
  most of the lab's scenarios are about that.
- Escape ends the wait at once. An update waits for the requests that are held. A session whose request waits for
  more than eight seconds says so in a toast (`request_held`).
- Claude Code raises no `turn.step` for a compaction or `/btw`: these are refused as before.

The answer to a limit comes at once, whatever the service's loop is at (`control::take_limit`: a quota read
can hold it for minutes): what the loop did when it is quick, else what stands. It carries a message the mod
shows as a toast, and `menu`, the text it answers Claude Code's usage-limit menu with (below), when Claude
Bascule takes the session on. With no account left, both say what would get the session going now: a sign-in
only the person can make, a reset Anthropic offers. `menu` is null for a `claude -p` run, for a session that
is only shown, and when automatic switching or `switch_on_limit` is off: the menu is then Claude Code's as
usual. A mod that hears nothing (the service restarts) asks again every second, for as long as the menu can
wait. Every answer has the same as `standing`, for a limit that comes while the service restarts; when it
stays away for two minutes the link says so (`{"type": "service", "up": false}`) and the mod drops that
promise, with a toast in a stopped session.

**The account.** A session's word marks no account as out (`limits.rs`): a refusal can pass (« Server is
temporarily limiting requests (not your usage limit) »), be told late, or be another account's. The
account's own numbers decide: those read since the refusal, or less than a minute before when they show the
full window already, else new ones. It is out on the windows they show, until they say (from 98 % on for the
one the refusal names: they lag behind when several computers use the last points); a model's week counts
for the model the refusal names (« You've hit your Fable limit », after a `/model`), else for the one of the
session's last answer, or its agent's own (any model's that is out when the mod does not say it). When the
numbers cannot be had, the account is left for ten minutes; until the reset the refusal names when its five
hours or its week refuse again once it was taken back (a good read ends that). When it has room, the session
is tried again on it, later each time. A limit met before the last switch, or within two minutes after it
with the window and the reset of the account just left, is that account's: a session goes on for a moment
with the sign-in it had (30 seconds with macOS's keychain, 2.1.337: the message waits as long there), and a
dozen agents' reports go one at a time. Two accounts can reset at the same minute: after the switch, it is
the account in use's when its own numbers show that window full.

**The transcript** (`transcript.rs`). Claude Code writes each row in
`<claude dir>/projects/*/<conversation>.jsonl` as it happens, whatever mod the session runs. The end of
it says what became of a stop (rows of 2.1.352; the marks are in 2.1.333 to 2.1.358 too). Its agents have
theirs in `<conversation>/subagents`, which say nothing of it:

- the limit: an `assistant` row with `error: "rate_limit"` and, for a usage limit,
  `apiErrorParams.rate_limit_info` (window, reset). Its `uuid` is the same in every copy of the
  conversation;
- a prompt: a `user` row, with `origin.kind`: `human`, `plugin` (Claude Bascule's), or
  `auto-continuation` (Claude Code's own). Commands and shell lines are `rowSource: "local"`; Escape
  leaves « [Request interrupted by user] »; a message from an agent of a team has no origin, and
  `rowSource: "recorded"`;
- what a task or an agent says while a limit holds the session: a `user` row with `queueTranscriptOnly`.
  Claude Code only writes it down: no turn starts, then or later, until somebody gives a prompt. Its own
  summary of a long conversation (`isCompactSummary`) is no prompt either;
- « Automatic continue cancelled · /rate-limit-options to wait again »: a `system` row, when the person
  presses Escape on the countdown. Claude Code says the same, with other words after it, as it exits,
  starts again, or moves the conversation to the background;
- an API error: `isApiErrorMessage`, with its name in `error`;
- `continued-in`, with `continuedInSessionId`: the agents view moved the conversation there. The new
  transcript can come much later. A fork (`--fork-session`) leaves nothing in the original.

**Resume** (`resume.rs` decides, `daemon/resume.rs` applies). There is one entry per conversation,
whatever the number of sessions that show it: the one that told the stop answers for it, and once it
is closed, the oldest of the others. Its stop ends with an answer of Claude's (a text, or a tool call
that came back), and nothing less: not a turn that starts, nor one that lasts (Claude Code tries a
failing request again for about three minutes), nor `busy` (`/usage`, Claude Code's own
`/rate-limit-options`, background agents). It also ends by the person's hand, for good: a prompt of
theirs, Escape on the turn that followed, « Dismiss » (kept in the list, unseen, for as long as Claude
Code keeps a transcript). The transcript is read before anything is sent: the person may have gone on
from another session. Only what is later than the stop counts: the mod tells a limit before Claude Code
has written it, and the transcript then still ends on the prompt that was refused. A conversation the
person took back to before that prompt (Escape twice) leaves no row: the mod sees that it ended on the
refusal and does not any more. Where the refusal never showed, the message goes. Nor does a turn the
session had in the conversation it showed before (`/resume`): `Session::shown_ms`.

- With an account free, the message goes as soon as Claude Code moved to it; with none, the session
  waits for the account in use to have room, whether by a switch, its reset or a change by hand.
  When the account it stopped on comes back with no switch, Claude Code may continue the session by
  itself (below): the message then waits 5 minutes for that turn. Not when there is room before the
  time the limit was said to end: Claude Code does not know.
- With `auto_send` (on by default) it goes by itself, else when the user clicks Send. A settings
  file up to 0.18.1 has it off with nobody having chosen it: it is turned on once, with a
  notification once the mod is there, unless `auto_send_chosen`.
- In doubt, nothing is sent: the session is shown as ready, with the reason. So it is when the person
  cancelled Claude Code's own continue, for a copy whose original is open, for a conversation opened
  again more than a day after its limit, and for a mod up to 0.18.1 whose transcript cannot be read.
- The service queues `{"type": "resume", "id", "text", "at_ms", "conversation"}` for the session's
  link and gives it again every 5 seconds until the mod says something of it. The mod submits the
  text as the user's own (`$.prompt.submit({ text, asUser: true })`), one message per stop, whatever
  the number of requests. It holds the request, and says so, while a turn of the main loop runs, a
  dialog is open (`needs_you`; `limit_menu` when it is Claude Code's usage-limit menu) or someone
  types (`$.prompt.read()`: the text of the prompt box changed in the last 20 seconds; what is in
  the box stays there), and sends it 1.5 s after that is over. A background agent does not hold it.
- Then: `sent`; `busy` (a turn started by itself, nothing sent); `refused` (Claude Code's reason,
  after three tries ten seconds apart); `gone` (« no session is bound in this process »: the
  conversation went on in another one, whose mod says its stop; or the person took it back).
- A try that came to nothing (no word of the mod for a minute, a refusal, no turn within `confirm_seconds`,
  a turn the API failed, a refusal although the account has room) is made again after 15 seconds, then 1, 5,
  15, 30 and 60 minutes. Tries made with no account left do not count. Then the session is given up: the
  card, the journal and one notification say why; at once when the API refuses the conversation itself. Given up
  on refusals, it goes again after a switch, or once the reset its limit named has passed on an account with
  room. A dialog that holds a session for 30 seconds is told too.
- Dismissing a session sends its mod `{"type": "cancel", "id", "at_ms"}`: it drops the message it
  may hold, and that stop.

**A turn the API failed** (`Cut`, `daemon/cuts.rs`). Claude Code tries a failing request 11 times in about
three minutes (2.1.357: 172 s for a 529, 181 s without a network), then ends the turn on a row of its own and
waits for a message: « API Error: … », « Login reached its time limit · Please run /login ». No limit is
involved, and such a session goes on like one a limit stopped, with a message that says what happened
(`Settings::cut_text`; the person's own message serves for both). The report says that the turn ended in an
error, with no `stop`; the row says which one (`transcript::Failure`):

| the row's `error` | `apiErrorStatus`, `apiErrorType` | what it is |
| --- | --- | --- |
| `server_error`, `overloaded` | a status, or a type alone (in the middle of an answer) | an outage |
| `server_error` | neither (`apiError: "connection_failed"`) | the network |
| `unknown` | 5xx, or alone `api_error`, `overloaded_error`, `timeout_error` | an outage |
| `unknown` | neither (`unexpected_response`: a portal, a proxy) | the network |
| `authentication_failed` | a status without Anthropic's `authentication_error` or `permission_error` (a filter's page, a country) | the network |
| `authentication_failed` | the others: 401, 403, none (`apiErrorParams.login_expired`) | the sign-in |
| `oauth_org_not_allowed` | 403 `permission_error` (`apiErrorCode: "oauth_not_allowed_for_organization"`) | the account's plan (`Failure::plan`), taken as a sign-in that ended |
| `invalid_request` with `apiErrorParams.compaction_error` (« Prompt is too long · automatic compaction failed: … ») | none | what refused the compaction, by its words: the plan, or an outage (« API Error: 529… ») |
| `unknown` | 4xx, or alone `invalid_request_error` (the output filter, in the middle of an answer) | the request itself |
| `invalid_request`, `model_not_found`, `billing_error`, `max_output_tokens`… | | the request itself |

What the request itself is refused for would be again: it is left to the person, and told at once when it comes
behind an outage.

A cut is taken only when the conversation ends on that row: never after Escape (`turn_end` is `aborted`, and
there is no such row), a turn that answered, or a prompt that came since; not for a `claude -p` run, nor, in a
session open since before the service, for a row older than an hour. The person who takes the conversation
back to before that prompt (Escape twice) is respected as after a limit: the mod knows the words it ended on.
« Dismiss » while Claude Code still tries holds for the row that comes after. A session the person stopped,
whose own next turn (a command in the background that ended) fails, takes no message of a mod's: it leaves the
list. A conversation that ends on such a row and is opened again (`--resume`, `/resume`, the agents view) goes
on there, by the rules a limit has: the original rather than its copy, and shown only after a day.

- **An outage, or no network**, is tried after the delays above, then each hour, and given up a day after the
  cut, however many tries that made; the card, the journal and one notification say the end. A refusal that
  names no limit (« not your usage limit ») is an outage too.
- **What failed works again**: a good read of the account in use after failed ones, any answer of Anthropic's
  after a silence, and for a sign-in a new one. The next try is then made at once, and what was given up goes on
  too, as it does after a switch. A try brought forward so that fails all the same is followed by one that waits
  its own time: in an incident, the reads come and go. Sessions that fall due together are asked two seconds
  apart.
- **Nobody answers** (`Daemon::offline`): the row says that nobody of Anthropic's did, and neither did the
  service's reads since the last one that got an answer. Nothing is sent then: each message would stay in the
  conversation with its error. An account is read as the session is cut (another one when Anthropic paused the
  one in use), then every minute, never twice within 20 s. An error, a refusal or a 429 is an answer. The service
  is no judge when it never read an account, or when a session was answered since; and one try is made at the end
  of the day all the same.
- **The sign-in**: the service looks at it at once. When it ended, Claude Code goes to another account, and the
  session with it; with none, the session waits, without a try, for a sign-in. One that is refused though
  nothing says that it ended is tried like any failure. Only for a session that works with the account in use:
  its reports have usage windows, or that account is signed out here too. One on a key of its own, or of
  Claude Code's settings, is left alone; an outage is one for it all the same, and no account holds it back.
- **The plan**: the same, with another account (« Switching rules »). With none, the session waits for the plan
  to be paid, and goes on by itself then. What wakes it meanwhile (a command in the background that ends) starts
  turns that are refused: they are no tries. A `claude -p` run and a session with a mod up to 0.18.1 say it of
  their account too, though they are not taken on.
- A session that works for a moment and is cut again before the turn its message started ends goes on counting,
  however long that turn ran: the same step that fails each time would otherwise cost a night of quota. A turn
  that ends well, or that the person stops, starts over.

`resume.cut` in the journal has Claude Code's name for the error (`why`), what it was (`cut`: `network`,
`outage`, `sign_in`), and whether the session opened a conversation cut `before`.

The list is in `<state>/resume.json` and in the mods: a restart, an update, a crash or a sleep loses
nothing. A session whose mod is up to 0.18.1 told its stop once, to the service that was there: as it
comes, its transcript is read, so an update finds the sessions the version before left stopped. A
session silent for two minutes is closed and leaves the list; its transcript is all there is to know
when it is opened again. The journal has a line for each step (`session.limit`, `resume.asked`,
`resume.sent`, `resume.resumed` with `by`, `resume.needs_you`, `resume.retry`, `resume.moved`,
`resume.dropped` with `why`, `resume.failed`), with the session's id: its title is the first line of
what the person typed, which only the app shows, with its folder. `resume.send` and `resume.dismiss`
answer which sessions they found on the list (`sent`, `dismissed`) and which had left it (`unknown`).

**Pages.** After a switch the mod knows the links the session's artifacts have on the new account
(`{"type": "pages"}`, `hooks/pages.js`): see « Artifacts after a switch ».

**The usage-limit menu** (Claude Code 2.1.352, observed with a throwaway `CLAUDE_CONFIG_DIR` and
`HOME`, fake credentials and a local stand-in for the Messages API answering 429 with the
`anthropic-ratelimit-unified-*` headers of a reached limit, in a network namespace with loopback
only). When a turn stops on a usage limit, an interactive session shows "You've hit your 5-hour
limit" (or "weekly limit") and then either:

- with "Continue automatically at usage limit" on (`autoContinueAtUsageLimit`, the default) and a
  reset less than a day away: "set to continue automatically at <time>" and a footer with a
  countdown; the session is `idle` and a `$.prompt.submit` lands at once;
- otherwise (that setting off, or a limit that resets more than a day later, such as a weekly
  one): Claude Code runs `/rate-limit-options` by itself half a second after the turn ends (2.1.352
  and 2.1.355), at the first limit with a given reset time in a process (and at times after a
  subagent's limit, once the main loop is idle). When another turn runs by then, it waits for its end
  and looks again at the last limit status it knows: an answer brought a new one, and nothing opens;
  a turn that failed on the API (529, 500, no network, 401) brought none, and the menu opens, for the
  account Claude Bascule has left. The menu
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
session goes back to `idle`. So the mod, when `rate-limit-options` runs after a main-loop turn that
stopped on a limit, waits for the service's answer to its limit report (8 s at most: a hook has 10)
and, when it carries `menu`, answers with that text (`isTextDisplayOnly`: it goes in no request). It
does so until Claude answers a turn, whatever turn the run comes behind: the message of Claude Bascule
takes about half a second to go too, and when its turn fails, the menu was behind it 4 times in 10
(`after-…` in the lab). With no `menu`, the menu opens as usual.

A run typed by hand opens the menu, at any time. `command.run` says the same of both, but Enter empties
the prompt box, which the mod hears (`prompt.change`, origin `clear`) within a millisecond of the run;
nothing does when Claude Code runs the command itself. As long as nothing was heard of the box, only
the first run after a turn is taken for Claude Code's.

`claude --resume` of a stopped conversation runs it too, 40 ms after `session.start`: the mod waits
for its own start, which told the stop, then for the same answer. Outside the terminal (`claude -p`,
the SDK stream that IDE and desktop hosts use) no menu opens: the host gets a `rate_limit_event` and
the session is `idle`.

**Claude Code's own continue** (Claude Code 2.1.337 and 2.1.352). After a usage limit that resets
less than a day later, an interactive session shows « set to continue automatically » and continues
by itself once the window resets, after a random delay (50 to 93 s in four tries). It drops that
continue when the login changed (« your login changed or ended »), which is what a switch does, when
its menu ran, and when the person types a prompt; a mod's `$.prompt.submit({ asUser: true })` does
not cancel it. A session that goes on before that time, on the same account (an offered reset was used),
would so be told once more to go on, hours later: its mod drops that one prompt (`prompt.submit`, origin
`auto-continuation`, once and within a quarter of an hour of that time), with the words the resume request
brought (`late`). Claude Code 2.1.355 then shows them, and that its automatic continue did not run.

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
the profile), the offered resets (`offer`, one for each request however often it comes) and the server's flags. Like
the real one, it takes each refresh token once. The accounts sign in with
`claude auth login` and `bascule login`, a small program standing for the person's browser (`browser.py`): the files
are the ones this version of Claude Code writes.

**When it runs.** The CI job "Claude Code" runs it for every pull request with npm's `stable`.
`.github/workflows/claude-code.yml` runs it every six hours (GitHub starts it up to six hours late) and at each
merge on main, with `latest` and `next`, unless that version got through already with the same lab, mod and
service; while something fails, one issue says what, with the trace (`report.py`), and is closed once everything
gets through.

**Adding a scenario.** Write a function in `scenarios.py`: it gets the computer (`w`), which `w.ready()` brings to
a session at work on account `one`, with `two` (the least used) and `three` at rest. `w.one.limit("seven_day",
3 * DAY)` ends its week, `w.token_ends(…)` its access token, `w.sign_in_ends(…)` its sign-in; `s.type(…)`,
`s.ask(…)`, `s.refused(…)` and `s.goes_on("two")` drive and check a session, `each_in_its_place(w, w.two)` checks
where the sign-ins are, `w.wait(what, happened, seconds)` anything else. Check what the person or the servers see,
not the journal or the mod's messages, which change with the service. Then run it several times (`--times 5`): one
that fails now and then is worth nothing. One that takes more than a minute is marked `long`: it starts first, so
that the end does not wait for it alone. One where a refused request is made again in its turn, as for real, is
marked `again`; the others have the refusal stop the session. A fault with no fix yet is written all the same and
marked `known`, with its name; the fix removes the mark.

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
`move_reload`, `move_consent`). `web.hello` says with `can` which of them the Connector knows (`sign_in`, `move`). A command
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
- claude.ai goes to another account (`switch`) once the session in place is saved: the session cookies are replaced
  and claude.ai has to name the account. Only then are its pages loaded again, once, except those the browser put to
  sleep, those where something is typed and those that do not say (frozen, busy). Else the browser goes back to the
  session it had, and no page was touched.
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
| `elsewhere` | The profiles where another Connector saw a page of a move: not its own. |
| `guessed` | `account` is where claude.ai took it, or what an older version thought: its page is read before anything counts on it. |
| `follows_site` | It goes after claude.ai by itself (below): the two cannot be apart. |
| `used_ms` | When a session last called one of its tools. |
| `choice` | What was chosen with the last switch, or by hand since, for as long as Claude Code stays on that account. |
| `asked`, `web_asked` | The accounts the user asked them to be on, until they are. |
| `web_for` | The account claude.ai has already followed Claude Code to. |
| `sign_in_told` | The accounts the user was asked to sign in to claude.ai, and has not. |
| `was` | The account it was signed out from, until it is signed in again: a move that fails goes back there. |
| `lost` | The account it was signed out for and is not on, and how often: after three times, or once claude.ai refused it, it is not signed out for it again by itself (below). |
| `check` | The account claude.ai wanted to see a person for, and nobody was there: going there is theirs to begin (below). |
| `told` | They were told what a move costs, with the first one they had not asked for. |

- **claude.ai** follows each switch once, however long the browser was closed, and is put back on Claude Code's
  account when it is signed out. Where the user puts it after a switch, it stays until the next one. An account
  outside the list is never taken away.
- **Claude in Chrome** is moved until its page names the account. One the user puts elsewhere by hand stays there
  until the next switch.
- Nothing starts while a sign-in, a renewal or a move has the browser, nor while claude.ai is on its way to an
  account or back after one (`renew::Back`), nor while an update is installed, nor before claude.ai has said whose
  session it has (`WebHub::settled`). claude.ai on the account for one of those only has not followed there.
- **What is missing is waited for**, and shown in Settings → Browser (`web_hold`, `cic_hold`):

| | What is waited for | Looked at again |
|---|---|---|
| `unused` | A session that needs Claude in Chrome (below). | when one uses it; what sessions did is read every 5 min |
| `browser` | The browser: it is closed, or has no Connector. | when it connects |
| `chrome` | Chrome started again with its accessibility (Linux). | when it is there |
| `permission` | The Accessibility permission (macOS), asked once per version. | when it is given |
| `not_installed` | Claude in Chrome, which is not in this browser. | every 30 s |
| `sign_in` | A session of claude.ai's for the account: the user is asked once, with a button that opens the sign-in (Windows' and macOS's notifications take no click: they name the button that is in Settings → Browser). | when they have signed in |
| `check` | The user's answer to claude.ai's check that a person is there (a captcha): asked, with a button that opens its page again. | when they ask, sign Claude in Chrome in themselves, or Claude Code goes to another account |
| `in_use` | The user: one of claude.ai's pages is in front of the window they use, or was less than two minutes ago; or they are typing, when a window has to open. Looked at right before, however late the move is. | every 20 s |
| `locked` | The screen: it is locked, and no window shows. | every 20 s |
| `hidden` | Claude in Chrome's page in view: its window does not show. | every 10 min |
| `theirs` | claude.ai, on an account outside the list, where it stays. | when it changes |
| `offline` | claude.ai: it did not answer. | every 2 min |
| `later` | The next try: the last one failed. | 1, 5, 15, 60 min, then every 6 h |
| `tried` | The user's word: moves to that account signed Claude in Chrome out, failed, and signed it in again where it was, three times. Said once, as that begins (`cic_stayed_title`). A refusal of claude.ai's is not tried again before they sign in (`sign_in`). | when they ask, sign in to claude.ai with the account, or Claude Code goes to another one |

A new switch, the browser that comes back and Chrome reachable again are tried at once. What the user asked for
(« Switch Claude in Chrome », « Use on claude.ai ») does not wait for them to stop using claude.ai. A failed move
gets its cause from its error (`cic::cause`); one entry per try goes to the activity list, and a move made by itself
never opens the window nor notifies, but to say, once, what signing Claude in Chrome out removed, that it is no
longer tried (`tried`), and that claude.ai waits for them (`check`).

**When Claude Code needs it.** Moving Claude in Chrome may cost what the person saved in it (below), so it is moved for
a session that needs it: one called its tools (`mcp__claude-in-chrome__*`) in the last 24 hours, or calls one now. The
mod says so before each call (`mod.report`, kind `browser`) and the call waits for the answer, which comes once the move
is over, after 45 seconds at most, and at once when none runs or when it waits for something else
(`control::browser_ready`). A call has a move that failed tried again, five minutes after its last try at the earliest;
a pause of a second and a half in what the user types is enough for it, and after twenty seconds it does not wait for
them to leave claude.ai any more. What sessions did before, or with an older mod or none, is read in their transcripts
(`cic::last_use`: the end of each one written to here in the last day when Claude Code comes to an account, then what
was written since). Else the move waits, at the service's start as after a switch; Settings → Browser says so, what it
costs, and has a button to do it now. Where Claude in Chrome follows claude.ai by itself and claude.ai follows Claude
Code, a move costs nothing and does not wait.

#### A move of Claude in Chrome (`web/moves.rs`, `a11y_flow.rs`)

The service presses Claude in Chrome's own buttons like a screen reader, through the system's accessibility. The
Connector does what concerns claude.ai: an extension may not touch another one's pages. Nothing is touched before
everything is known to be there:

1. Claude in Chrome's options page opens in the profile it was last seen in, in a window of its own
   (`--profile-directory=… --new-window`), with the move's mark in its address
   (`options.html?claude-bascule=<id>-<n>.`, `n` being the profile's turn: the accessibility reads all the windows of
   a browser together, and a page that opened in another profile must not be taken for this one). The Connector says
   whether that page is in its own profile (`move_page`). In another one, the Connector there tells the service
   (`web.page`) and closes it, being the only one that can: that profile is not tried again (`elsewhere`), and the
   next one that has Claude in Chrome is, those that have a window first. None left: Claude in Chrome is not where the
   Connector is (`not_installed`). A page nobody asked for closes after 12 seconds. No browser is ever started for it
   (`place.rs`), nor asked anything when it is stuck: the Connector answers right before (`move_look`, with whether
   they are on claude.ai and whether it answers), and the lock of its folder of profiles says that it runs. A lock can
   outlive its browser when the computer stops at once: `SingletonLock` counts when the process it names is that
   browser's, and on Windows `lockfile` when nobody else may write in it (`tests/cic_e2e.rs` checks it with a real
   Chrome on each system). A Flatpak browser's lock has a number of its sandbox: its programs are looked for.
2. The page says whom Claude in Chrome is signed in with. On the account already: nothing is pressed. A page that
   is not known, or names nobody where it should, ends the move there, which is tried later and later: since 1.0.110
   the account's menu names it. That menu holds **Log out**, and the window may have the keyboard: the menu is open
   only while it is read, and the Connector then has the page loaded again (`move_reload`). Closing it by its button
   is not enough: the keyboard stays on that button, and in the published package a typed line with a space in it
   opens the menu again, ends on **Log out**, and Enter presses it.
3. The Connector puts claude.ai on the account (`renew_put`, as for a renewal), claude.ai's own word being needed;
   the user's pages are not loaded again. Where no page of claude.ai's is open, a small one is, in the background
   (`claude.ai/robots.txt`): Claude in Chrome learns of the change there. A session claude.ai refuses ends the move:
   it goes back, and Claude in Chrome was not touched.
4. Claude in Chrome is given six seconds to follow by itself. Else it is signed out (**Log out**, a button up to
   1.0.109, then an item of the account menu that ends its sidebar) and **Log in** (or **Continue**, when it asks
   about that very account) is pressed. Right before **Log out**, whom it is on is read again (it may arrive later,
   its page showing nobody meanwhile), and whether it may be (`Job::may_sign_out`): the user asked, or a session needs
   it, no other switch came, it was not signed out for that account in vain three times already, and Anthropic has not
   already found the account's claude.ai sign-in too old for a consent (`SignIn::old_ms`: they are asked to sign in
   first). What it lost is said as soon as it is out.
5. The Connector presses claude.ai's consent page (`move_consent`): only the page opened since then, at
   `https://claude.ai/oauth/authorize` with Claude in Chrome's own `client_id`, and only when it names the
   account's whole address. When the Connector has pressed nothing for eight seconds, the service's steps press it, on
   the same conditions. claude.ai's sign-in page in its place ends the move, with what it says: signed out, or `reauth`
   (Anthropic wants a more recent sign-in).

   **A press has the time claude.ai takes to answer it.** claude.ai first looks whether a person is there, by itself most
   times (hCaptcha, without a challenge): a second or two, or much more on a computer with a lot to do. hCaptcha drops a
   look that is under way when it is asked for another one (seen with its own test key), so a press started it over. Up to
   0.24.0 the page was pressed every five or six seconds, nine times: on a busy computer the first tries of every move
   failed (`claude.ai's consent was not accepted`, 19 December 2026 to 1 January 2027), the last of them with no challenge
   in view. So:

   - Once the page says something new since the first press (« Authorizing… »), the next press comes forty seconds after
     it, and is the last one. When nothing shows, that press may be lost: twelve seconds, three presses at most, the last
     of which has its forty seconds as well. The Connector (`TAKEN_MS`, `LOST_MS`) and the accessibility (`Presses`) count
     the same way, for Claude Code's consent too. The Connector leaves a page after a hundred seconds (`MOST_MS`), and
     makes no press that would have less than its forty.
   - The Connector says when it presses (`web.cic_pressed`): the service's steps press nothing for forty-five seconds
     from then on, and only once after that.
   - The page is pressed behind Claude in Chrome's own, where Chrome slows a page down: fifteen seconds after the first
     press, it comes in front. Claude in Chrome's own page is put back in view once it is through or gone (`closePast`):
     in its place Chrome shows the one beside it, and the accessibility only sees the page in view.
   - `cic.switched` and `cic.failed` say in the journal what came of it (`consent`): how many times the Connector pressed,
     how long after the first one it was over, and for a failure the page's buttons and what it said since, without any
     address.

   claude.ai can also answer the press with a check that a person is there: hCaptcha's challenge, in a frame of its own
   over the page (first seen on 25 December 2026, on each of four tries). It is theirs to answer, and nothing here
   answers it or tries to pass for a person:

   - It is known by the address of its frame, once that one is in view (the Connector, which says so at once:
     `web.cic_check`), or by its buttons, which name their maker in every language (the accessibility,
     `pages::CHECK_MAKER`). The first of the two to see it speaks for both (`WebHub::checks`, `a11y::Word`).
   - From then on nothing is pressed on that page: a press would start the challenge over. It is put in front of them,
     and a notification, the window and Settings → Browser say so (`stage` "check", `cic.check` in the journal), each
     with a button that brings it back to the front (`move_show`).
   - The move goes on from their answer. It ends when they close the page, when they gave no sign for five minutes (a
     click there, or on one of those buttons), and after half an hour at most. Another switch ends it at once (one that
     Claude in Chrome does not follow too), and the move that is owed then starts from there.
   - It is written down as soon as it shows (`Kept::check`). Whatever ended that move, a crash or an update included,
     nothing is tried again by itself for that account (`check` above), nor is Claude in Chrome signed in again where
     it was, which would ask the same. A question with a button, and the same places, open the page again: its consent
     is theirs to press then, once for each time they ask.
   - When they sign Claude in Chrome in without them, the Connector sees claude.ai's page that follows
     (`web.cic_done`), and its page is looked at.
   - On the way back to the former account, after another failure, nobody asked for it: that way back is given up.
   - A renewal by itself that meets one closes its page and is not tried again by itself with that claude.ai sign-in
     (`SignIn::check_ms`): they are asked to sign in when its time comes, as for any other, and in that window they
     answer it themselves.

6. Its page names the account. Else, when it was signed out for nothing, claude.ai is put back on the account Claude
   in Chrome was on and it is signed in again there (at the next try that fails, when that one could not). It is tried
   again a minute, then five minutes later: what it had saved is gone already, and most troubles pass. The consent or
   sign-in page of the first try is in front of Claude in Chrome's own: the Connector closes it first (`renew_put`).
7. The pages opened close, and claude.ai goes back to what it was, as after a renewal (`renew_end`), unless it follows
   Claude Code too. On macOS the browser is left in front when a window of its closes, even over a program in full
   screen: the one that was in front when the page opened is there again (`a11y::front`, `AXFrontmost`), unless they
   have gone to another one since. Linux and Windows do it by themselves.

Where claude.ai goes back is written before the first of these steps (`renew_back`), with whether anything was
opened or changed since (`Back::untouched`: else there is nothing to put back), and where Claude in Chrome is as soon
as it changes. When the accessibility cannot work on a computer and the user asks for a move, they press
**Log out** and **Log in** themselves on the page opened for it, and the Connector does the rest.

Up to 0.20.0 a move could also go through Chrome's DevTools, once the user had allowed the connection: Chrome asked
again each time it started, so that way is gone. A small process kept that connection (`bascule cdp-keeper`): the
service ends the one an older version left, at its start, with its `cdp.json` and `cdp.sock` (`web::end_keeper`), and
says once that Chrome's remote debugging can be turned off again.

#### What Claude in Chrome does (read in its published package 1.0.121, and seen with it in a throwaway Chrome)

- **Log in** opens claude.ai's consent page in a tab. claude.ai hands the answer to the extension with a message
  (`oauth_redirect`, `onMessageExternal`), then shows `https://claude.ai/chrome/installed`: that tab stays, and the
  Connector closes it.
- **Log out** empties the extension's storage but for a short list: the person's shortcuts (`savedPrompts`), scheduled
  tasks (`skillSchedules`) and settings are gone. Their site permissions are not: they are put away by account
  (`permissionConsentByAccount`) and come back with it. So it is pressed only when the user asked for the move, or
  when a session needs Claude in Chrome; the first time without having been asked, a notification says what that
  removed, and the journal each time (`cic.signed_out`). Claude Bascule never writes in that storage, nor gives a site
  permission back: these are the person's answers to security questions.
- Nothing else brings it to another account. Its page has no other button while it is signed in: **Switch
  organization** shows only where an administrator turned it off, or when Claude Desktop pairs with another organization. It takes
  an answer from claude.ai only for a sign-in it began. When its own sign-in is refused, it tries again silently for
  the same account, then shows **Log in**: signing in there with another account keeps the shortcuts and clears the
  scheduled tasks. Claude Bascule does not bring that about: it would have to revoke the sign-in.
- It may follow claude.ai by itself. A flag of Anthropic's servers, `cic_follow_site` (`on_change`, `always` or
  `off`), makes it go after claude.ai: a script of its own on claude.ai's pages tells it of the account there when a
  page loads or takes the focus, and when the cookies change (`lastActiveOrg`, `sessionKeyLC`). A page in the
  background that is not loaded again is enough; with none open, it learns nothing before its side panel opens. To an
  account it was on before, it goes without a word, what is saved in it being put away and brought back by account;
  for another one its page asks « Continue as …? »; with claude.ai signed out, it signs out too and offers « Sign in
  on claude.ai »; on an account whose plan or organization does not have it, it says so with « Open claude.ai », and
  goes on once claude.ai is elsewhere. It changes account by a silent sign-in that has up to 30 seconds (it takes less than one here), its
  page showing a loader meanwhile.
- Whether the flag is on cannot be read: a move sees it (`follows_site` in `claude-in-chrome.json`). From then on:
  - claude.ai stays on the account after a move: put back, it would take Claude in Chrome along.
  - A move costs nothing in it, and runs at each switch where claude.ai follows Claude Code too. Where it does not, it
    takes claude.ai along, so it waits for a session that needs it.
  - claude.ai put on another account outside a move took it along (`WebHub::went_along`): the window shows it there,
    it stays there until the next switch, and its page is read before anything counts on that (`Kept::guessed`).

Up to 0.18.1 claude.ai went back after each move, so what that version kept of where it is is a guess too.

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
| `popup.reread` | `reread`; answers which accounts could not be read, by name | reads quotas as the service would; no error text |
| `popup.resume` `{sessions}` | `resume.send` without texts | only sessions already offered, with the user's own message: the popup cannot write to a session |
| `popup.dismiss` `{sessions}` | `resume.dismiss` | forgets an offer |
| `popup.settings` `{settings}` | `settings.set` for `popup::SETTINGS` (`auto_switch`), booleans only | the automatic switch, as the window's toggle |
| `popup.sign_in` | `renew.start` for all the accounts that need it | opens claude.ai's sign-in in the browser; the user signs in there, and the answer says nothing of the accounts |
| `popup.open` | opens the app's window, or brings it forward; answers whether it could (`opened`) | nothing leaves the service |

Its strings, drawing (`dom.js`), account icons, logo and fonts are the app's: `tools/sync-extension.sh`
copies them into `extension/chrome/shared` (the extension has no build step) and CI fails when the copies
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
The service puts in `~/.var/app/<id>/data/claude-bascule/` a copy of `bascule` (the
native messaging host), a copy of the extension (the folder to load in that browser) and a
socket, and writes the host's manifest in `~/.var/app/<id>/config/<browser>/NativeMessagingHosts`:
at its start, and within ten seconds of a browser being installed, or installed again after its data
was removed. The sandbox can write in those folders and the service runs outside it, so nothing there
is followed: each folder is opened without following a link, and everything in it is done through that
open folder (`flatpak.rs`). A second service in the user's home, with a state folder of its own (`BASCULE_STATE`),
sets none of this up: the browsers belong to the first one.
The host uses the socket next to itself when there is one; that socket answers the browser's
methods only (`web.hello`, `web.next`, `web.capture`, `web.result`, `web.page`, `web.cic_check`, `web.cic_pressed`,
`web.cic_done`, and the popup's `popup.*`: `control::browser_may`). No Flatpak permission is changed: what Claude
Bascule writes in Flatpak's file about the application is a variable of its environment, which opens nothing (« How the
browser is reached on Linux », below). The browser Claude Bascule works with is the setting `browser` (`chrome`,
`chrome-flatpak`...; Chrome first when empty).

#### How the pages are read and pressed

The pages are found by their address (the document's `URI` attribute on Linux, the document's
value in UI Automation, `AXURL` on macOS); only the browser's windows are walked, down to the
pages they show (never into the tab strip), and only the two pages concerned are read. The
buttons' names are Claude in Chrome's and claude.ai's in all their languages (`pages.rs`).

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
  macOS's prompt; Settings → Browser shows its state, and its **Allow** opens the page of System
  Settings too), and grants again after each update (see
  [Updates](#what-an-update-leaves-alone-and-what-it-takes-away)). For a move, the service sets
  `AXEnhancedUserInterface` (what VoiceOver sets) on the browser's application element, which
  makes Chrome build its pages' tree without a launcher flag; AppKit answers that the attribute is
  not implemented, but Chrome acts on it. `AXManualAccessibility` (Electron's) is tried first;
  Chrome answers that it does not support it. A browser that has just started does not answer
  yet and is asked again at each walk. The attribute is set back when the move ends, unless it
  was already on. Buttons are pressed with `AXPress`.

The steps are the same for all of them (`a11y_flow.rs`, tested with a browser made of a few variables).
`crates/bascule-core/tests/fixtures/cic` holds pages that stand in for Claude in Chrome's options
page (the 1.0.110 layout, with its account menu's behaviour) and claude.ai's consent and sign-in
pages; `tests/cic_e2e.rs` drives them in a real Chrome with a throwaway profile, in English,
French and Japanese, signed in, signed out, with claude.ai on another account (never approved)
with claude.ai signed out, and following claude.ai by itself, at once or slowly. The CI job "Claude in Chrome move" runs
it on ubuntu-22.04 (through `tools/cic-e2e-linux.sh`, a session of its own that never touches the
desktop's accessibility bus), windows-latest and macos-15-intel: GitHub's macOS runners already allow the
runner's shell in Privacy & Security → Accessibility, so the test program, started from it, is
allowed too. `BASCULE_A11Y_DEBUG=1` traces what each platform sees and presses, and what the
fixture page receives.

`tools/connector-test.js` plays the Connector's side of a consent page (`approve` in `background.js`) in a browser made of
a few variables, on a clock of its own: slow answers, none, lost presses, a page that changes or goes.

`tools/moves-e2e.py` (`tools/cic-e2e-linux.sh --moves`) plays whole moves with the real service, Connector and Chrome,
a stand-in for claude.ai and one for Claude in Chrome with its real id (`tools/claude-in-chrome`): both ways it has to
change accounts, slowly or not, used by a session or not, a call that waits for it, a switch corrected seconds later,
a session that is missing or refused, a consent that does not go through, or only after a long time, claude.ai that does
not answer or is in use,
a browser that does not answer for half a minute, an account outside the list, other profiles with either extension or
both, the user pressing its buttons themselves, the service killed in the middle, the browser closed, or opened for a
sign-in; and claude.ai following beside a renewal, or with a page of theirs frozen. `tools/reach-e2e.py` (`--reach`)
does the same for the next section: Chrome started by another program, through a launcher the user wrapped, with no
word of the desktop's bus, then not coming back when it is restarted, installed after Claude Bascule, with Developer
mode turned off, under another program's window; and an update from 0.20.0 followed by an uninstall. The CI job «
Browser on today's desktop » plays it on the last Fedora (`tools/today.Containerfile`), with some of the moves:
GNOME's compositor on Wayland, where a window can be minimized or covered, and an accessibility bus whose switch works
otherwise.

`tools/flatpak-e2e.py` (`--flatpak`) does it with Chrome from Flatpak, which has to be installed: no CI job has it, and it
was last played on Fedora 43 with Chrome 159, on 24 December 2026. A whole move, its page handed over by a second
start in the same Chrome; « Restart Chrome », with its pages back; Chrome started by another program; one that is stuck
as a sign-in is asked for.

`tools/winmac-e2e.py` does it on Windows and macOS, on a GitHub runner only since it works in the computer's own
folders (CI job « Browser on Windows and macOS », the Chromium nearest to the stable version): a move while they are
in another program, which has the keyboard again at the end; the same with that program in full screen (macOS); a
sign-in begun in the real window, whose page opens in front (Windows); one asked for while the browser is stuck, which
keeps its windows; and a locked screen, under which nothing opens.

#### How the browser is reached on Linux (`launcher.rs`, `a11y::Watch`, `daemon/reach.rs`)

Whatever starts Chrome (its icon, a link, the session, another program, itself after its update), it joins the
bus, so that the next move can press in it:

- **The desktop's switch**, `org.a11y.Status.IsEnabled` on the session bus, is what Chrome goes by when its
  environment says nothing. The service turns it on while Claude in Chrome follows, the Connector was seen and
  Claude in Chrome is installed; never the screen reader's switch. Up to at-spi2-core 2.60 it is the setting
  `toolkit-accessibility` and stays on. From 2.61 on it is on only while an assistive technology listens, or
  once it was asked for, and falls back when the last of them leaves or the bus starts anew (read in the
  launcher of 2.62.2, seen with it). The desktop says so itself (`PropertiesChanged`), which the service hears on a
  connection of its own that only waits (`a11y_ear.rs`): it is on again a second or two later. It is asked for too
  when the bus's socket changes (`$XDG_RUNTIME_DIR/at-spi`), when the browser's processes change and every ten
  minutes, or every half minute while something is missing. A look asks the bus which processes are on it, never a program (a busy Chrome does not answer in time,
  and is there all the same), and runs the helper for a tenth of a second (one or two on a computer that is very
  busy); between two looks nothing runs. Without a
  desktop (no display) the bus is not started.
- Being an assistive technology ourselves was measured and left. A connection that listens to one event nobody sends
  turns the switch on from 2.61 on, and every Chrome started from then on joins, with no launcher to edit; with 2.60
  it changes nothing. But each key a GTK 3 program gets then goes through the bus: 0.2 to 0.9 ms without, 1.1 to
  2.4 ms with it, for a key pressed and released (2.60 and 2.62, a busy computer). Chrome and GTK 4 cost the same
  either way (2.62).
- **What no switch helps**: a Chrome started without `DBUS_SESSION_BUS_ADDRESS` finds no bus and never joins,
  `IsEnabled` or `ACCESSIBILITY_ENABLED=1` notwithstanding, even with the session's bus at its usual place (seen with
  Chrome 159, 2.60 and 2.62). A program that starts it from a stripped environment does that. « Restart Chrome » is
  then the way.
- **The desktop entries**, for a Chrome started before the service: a copy of the system's entry in
  `~/.local/share/applications`, which the desktop takes first, runs `env ACCESSIBILITY_ENABLED=1 <the command>`. A
  copy follows its package, goes with the browser (`TryExec` names its program: the desktop hides it even when Claude
  Bascule is gone), and is made from the entry the desktop would take, Flatpak's before the hidden one of the same
  name in Google's package. Its first line says what was written: one the user changed is theirs from then on. An
  entry of the user's, there or in `~/.config/autostart`, keeps its command, whatever wraps the browser, with the
  variable in front. A link is left alone. All this is read again only when one of these files changes.
- **A browser from Flatpak** does not go by the desktop's switch: its session bus is filtered, and `org.a11y.Bus` is not
  in it (seen with Chrome 159, Flatpak 1.16.3, at-spi2-core 2.58.5, the switch turned on before its start and
  while it ran). It has the variable from Flatpak's own file about the application,
  `~/.local/share/flatpak/overrides/<id>` (what `flatpak override --user --env=…` writes, and Flatseal shows), which
  counts whatever starts it: its icon, a web app's, a terminal, another program (`launcher::overrides`). Our lines are a
  group of their own after theirs, written by hand: the command writes the whole file again, without their
  comments. What they say of that variable themselves stands. The applications where it is ours are noted in the state
  folder (`flatpak-overrides`), since a mark in the file would not last. It goes when Claude in Chrome no longer
  follows, with the browser, and at an uninstall; the file too when nothing else is in it. The entries of that browser
  then need nothing of ours, and lose what 0.20.0 had put there. Where the file cannot serve (a link, their own value),
  they have it as before, in `flatpak run --env=…`.
- Up to 0.20.0 the launchers also had `--force-renderer-accessibility`: right after the first word of the command
  up to 0.18.1 (which broke `prime-run chrome`: such an entry is repaired), then before the address, or last. In an
  entry of the user's, where it may be their own choice, it is taken out of there at the first start only
  (`launcher::take_over`; `took_over` in `reach.json`). It has Chrome build the accessibility
  of every page all the time. Measured with Chrome 159 on a page that replaces 400 rows 120 times, in seconds
  of processor: 11 off the bus, 12 on the bus, 24 with the flag. The helper turns the pages' accessibility on
  when a move reads them, and from then on, until Chrome's next start, it costs the same as the flag (20 to 25):
  nothing turns it off from outside.

The browser looked at is the one the Connector runs in: the process that started its native messaging host,
which the socket names (`SO_PEERCRED`). A process is known by its file (`/proc/<pid>/exe`): the packages' launchers
start Chrome under their own name (`exec -a /usr/bin/google-chrome-stable`), which it puts right by itself, but not
when it was started without a D-Bus address (seen with Chrome 158). A Flatpak browser is on the bus through a
program that filters it (`xdg-dbus-proxy`).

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
  systemd unit of its own, and the move runs. `was.restarted` set to true in `Local State`, as Chrome's own restart
  does, brings back the windows of each profile that was open, those of web apps too (`opener::windows_back`). With
  options (`--profile-directory=<it> --restore-last-session`), which are left for a Chrome that writes it otherwise,
  the web apps' stay closed, and with several profiles Chrome opens its choice of one. A download under way is cut.
  The service does not end meanwhile (`stop::hold`), and none begins while an update installs. The question says which
  run of the browser it is about: a click on it later, once they have started Chrome again, does nothing. It is over once the browser runs again, which its lock says; not
  closed or not back within a minute, the user is told, with what is left to do by hand (`restart_failed`).
- something missing: its name, and the package's in the main distributions. A desktop that does not answer
  (`no_answer`) is only said after three minutes of it: the way out is to log out and in.
- Developer mode turned off (« Updating the Connector »).

Settings → Browser says it in one line (`reachable` in `app.js`): ready, or that gesture, with its button. Before
the Connector was ever there, there is only « Connect the browser »; without a browser that could have it, which
ones would do.

## Artifacts after a switch

An artifact belongs to the account that published it: once Claude Code works for another account,
the open sessions can no longer update their pages, and claude.ai in the browser (which follows
the switch) cannot open them. With `republish_artifacts` on, after each switch Claude Bascule has
those pages published again under the new account (`crates/bascule-core/src/artifacts.rs`):

1. **What the sessions published** (`artifacts/scan.rs`). It reads the transcripts of the sessions the
   mod connected (`<claude dir>/projects/*/<conversation>.jsonl`, and `<conversation>/subagents/*.jsonl`
   for their agents): the calls of the `Artifact` tool and of the claude-artifacts connector
   (`mcp__claude-artifacts__…`) that succeeded. Each page is put together from all of them, as Claude
   Code does: a publish adds to the one before (files it leaves out are kept, `null` or `remove` takes
   one out), an `edit_version` changes the text, a deletion ends it. Closed sessions are left out.
2. **What the new account lacks** (`plan`). A page belongs to the account that was active when it was
   first published (the `switch` and `account.changed` events of `events.jsonl`: the second one says
   that another account came into Claude Code's place without Claude Bascule, by a `/login`). A page is
   known by its file, whatever its links, so each account has it once: an account that lacks it gets a
   new artifact; one whose own link is older than the session's last publish gets that link updated,
   unless it was changed or deleted on claude.ai since, or others may see it there: that change is the
   person's to make, and the session, which has the link, asks them. Claude Code itself tells which, by
   what it would say before the change (`$.tool.check`: « It stays private to you until you share it »,
   « It's shared with your organization… », « Its share status couldn't be confirmed »); anything but the
   first one leaves the page as it is. A page counts from the answer to the call that made it: the person may
   have allowed it later, under another account. `artifacts.json` (state folder) holds the links
   Claude Bascule made, one per page and account.
3. **The run** (`artifacts/run.rs`), 20 s after the switch: the pages are copied into `republish/` in the
   state folder and Claude Code publishes them itself, **with no model asked**. `claude -p
   --input-format stream-json` is started with nothing on its input, so no prompt exists; it loads one
   module of ours (`mod/pages`, `--plugin-dir`), which gives each page to Claude Code's own tool with
   `$.tool.call({ tool: "Artifact", … })` as the session starts, and writes each answer to a file;
   Claude Bascule then closes the input and the run ends. It takes a second or two, costs the
   account nothing of its usage (each copy counts in its artifacts of the day), and no model reads the
   pages. Claude Bascule calls no artifact API and passes no token: Claude Code publishes as the account it
   is signed in with. A copy has the name of the page: the one its call gave, which claude.ai writes in the
   page, is written in the copy too, since Claude Code's own tool goes by the file's `<title>`.
4. **After it.** Each page is noted as soon as it is there, the ones the sessions worked on last first. A
   switch, and the service's end, stop a run under way: a file named `stop` in its folder lets the page it is
   at finish (2.5 s at most, or it would be published once more later), and no other goes. A service that has
   just started waits 45 s for all its sessions to introduce themselves. What may pass by
   itself (the network, a 429, a 5xx, a plan's daily limit of new artifacts) is tried again after 5, 15
   and 60 minutes, or after midnight UTC for that limit, by the next service too if this one ends; then it
   is given up until the next switch. A run ends at that limit, and after three such refusals in a row. The
   journal lists the links (`artifacts.republished`), what stays behind and why (`left`), a run that
   published nothing (`artifacts.failed`) and one to be tried again (`artifacts.waits`); a notification
   says how many pages moved, and once for each page and reason, that one could not follow.
5. **The sessions go on with the links of this account.** A session whose model goes on with the link of
   another account can neither open nor change its page, and publishes it once more. The service gives the
   mod of each session the links its pages have on the account in use (`{"type": "pages", "conversation",
   "pages"}`: after each run, when the session introduces itself, and none as soon as Claude Code is on
   another account; `artifacts.json` keeps them). The mod (`mod/bascule/hooks/pages.js`) adds the new ones to
   the context of the person's next prompt, once. A call of an artifact tool that names a page's link on
   another account is not made (`tool.call`, `deny`): its answer says the link to use, which is how a session
   that Claude Bascule resumed right after the switch learns it. The same call made again within five
   minutes goes through. Claude Code's own tool, given a file and no link, publishes to the link it last had
   for that file: the mod stops that one too.

A copy is a new private artifact: it has its own link, and none of the first one's comments, versions
or sharing. A page made from an Artifact type (slides, a design, a document), one that keeps data (a
database, uploads) and one whose files are gone or were never on this computer stay behind, and are
named.

What this rests on in Claude Code, checked with 2.1.347 and 2.1.352 against a stand-in for its servers
(`tools/claude-lab`, scenarios `pages` and `pages-refused`; not against claude.ai):

- The Artifact tool is off in `-p` without `CLAUDE_CODE_ARTIFACT=1`. A session that connects to
  Anthropic's claude-artifacts server (Claude Code does it by itself, in `-p` too) has that server's
  tools **in place of** it: « No such tool available: Artifact. In this session the built-in Artifact
  tools were replaced by the tools of the MCP server 'claude-artifacts' ». `--strict-mcp-config` with no
  `--mcp-config` keeps the server out and the tool in. (Until 0.18.1 the run asked a model to call the
  Artifact tool without that option: it never published anything.)
- `$.tool.call` needs a session: it is there once Claude Code read its input or while the input stays
  open, not when the input is closed at once. The tool reads only what is under the working directory,
  and nothing when `--tools` leaves `Read` out. An error comes back as `isError` with the text the model
  would read (`deploy 429: …`), a refusal as `deny`.
- An artifact the run did not publish is updated with `url`, once the run read it (`action: "read"`),
  which names the live version.
- With settings that keep add-ons from running (`disableAllHooks`, `allowManagedHooksOnly`), the module
  is not loaded; the reason is in the run's debug log, which the service reads before it goes.
- `/artifact/<22 characters>` is the uuid of `/code/artifact/<uuid>` in base 58.

`bascule artifacts` shows what the active account lacks; `--publish` publishes it now.

## What it puts in other programs

`bascule uninstall` takes all of it out (`leave.rs`), once it has stopped the service, which would put it back, and
what starts it: systemd's unit, launchd's agent, the desktop's or Windows' startup entry (`revive::end`). The window
and the questions on the screen go too: their buttons would do nothing. The README's
commands remove the programs after it, and only when it worked. The accounts and settings stay in their folder.
`tools/update-lab.py --only leaves` types those commands on the three systems.

| | Where | When |
| --- | --- | --- |
| Desktop entries (Linux) | `~/.local/share/applications`, `~/.config/autostart` | Claude in Chrome follows |
| The desktop's accessibility (Linux) | `org.a11y.Status.IsEnabled` | the same; turned off again only when it was off before, or an older version had turned it on (`accessibility-on`), and nobody listens to the bus (a screen reader) |
| Native messaging hosts | the browser's folder; on Windows the registry | a browser is installed |
| Flatpak browsers (Linux) | `~/.var/app/<id>/data/claude-bascule` and its host | one is installed |
| Flatpak's file about such a browser (Linux) | `~/.local/share/flatpak/overrides/<id>`, two lines | Claude in Chrome follows |
| The user's PATH (Windows) | `HKCU\Environment` | at the install; the rest of it stays as it is written |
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

The file holds live sign-ins: whoever has it can use these accounts. `claude_code` is the account's
`claudeAiOauth` and `oauthAccount` (Claude Code's own place for the active account, its vault entry
otherwise). A sign-in that ended is not exported. `machine` (hash of the machine id and home folder)
tells the import that it comes from another computer, and keeps the claude.ai session on the computer
that made it (claude.ai refuses a session copied into another browser).

An import adds the missing accounts, keeps the rotation membership and only fills what an existing
account lacks (sign-in, session, display name, icon); a usable sign-in already here is never replaced.
Each refresh returns a new refresh token (observed on 2026-11-21 with Claude Code 2.1.330: the
fingerprint changed, the refresh expiry stayed), so a backup's sign-in works until the original is
renewed, and two computers holding the same one end with one signed out at the first renewal. So an
import has two halves (`backup.rs`):

1. `import` writes the account list first (nothing of an account is on the disk before it is listed),
   then each account's name, icon and claude.ai session, and its sign-in **aside**, in a folder of the
   vault that is no account's (`.import-<id>`). An entry that is damaged, or whose tokens, account and
   address do not say the same account, is left out and named; the others go on. An account never takes
   an id whose folder still holds another address (`vault::folder_free`).
   One that an earlier import set aside, and that was cut before its place, is kept and tried first: Claude
   Code may have renewed it, which ended the file's.
2. `settle` **tries** each sign-in set aside, four at a time, before anything is said of it: Claude Code renews its token
   when it is over, Anthropic says whose it is (`/api/oauth/profile`, as Claude Code asks it at each
   start) and what its quotas are. One that works takes its account's place (`vault::place`), unless the
   account was given a sign-in meanwhile; one renewed since the backup, or of somebody else, is not kept.
   When nobody can say (no network), it is put back all the same, since the account has none, and the
   report says so, and that two computers hold it when it comes from another one. On the computer that made the
   backup, the token is always renewed first: nobody else holds that sign-in, and nothing else tells that
   it was renewed since. From another computer, it is only renewed when it is over: this one would take
   the sign-in from there.

When Claude Code has no sign-in at all (a new computer), it uses the best of the accounts brought, whatever
the automatic switch says (`first_sign_in` in `daemon/rules.rs`, as for a first account signed in here). An
import cut short is finished by the service ten minutes later (`imports_tick`). `bascule import` goes
through the service when it runs.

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
  it, its quota re-reads and the artifacts published again), a Claude in Chrome move, a sign-in, the
  Claude Code mod's install, or someone using the window (until it is left alone for five minutes,
  an hour at most). Something that has been under way for a day is stuck, and no longer waited for.
  A session to resume holds nothing back: the list outlives the service.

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
chance. Without a service that answers, the window does it itself. A
failure stays on screen with its reason, and Settings → About keeps it.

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
back as above. A service that is asked to end does not count, nor one that hung with the whole computer
(`alive::computer_hangs`, below), five times in a row at most (`on_hang`): seen on 30 December 2026, on a
computer out of memory, where a version that had run for five days was given up within a quarter of an hour.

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
out again each time: the windows a limit was met on and until when, the plans that were refused, what was
told of the accounts (`daemon/notices.rs`), the accounts the user was asked to sign in to claude.ai, and, on
macOS, the version the Accessibility permission was asked for. It holds no token. `resets.json` has the
offered reset being used, and those nobody knows the end of (« Using an offered reset »).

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

### What an update leaves alone, and what it takes away

- **The Accessibility permission on a Mac is lost.** macOS gives it to a program it knows by its
  signature: it keeps the app's designated requirement as it was when the person allowed it, and the app
  must still meet it. The service runs from inside the app and counts as the app
  (`io.github.moukrea.bascule` in macOS 26's own list). The requirement of an ad-hoc signature is the
  hash of that very build, so each update is another program for macOS. The old line stays ticked, gives
  nothing, and ticking it again is not enough: it has to be removed (**−**) and Claude Bascule allowed
  again, which the notification and the window say.

## For other programs

`bascule usage --json` prints each account's windows as the service last read them, numbers only:

```json
{"fetched_at": "2026-11-19T20:55:12Z", "accounts": [{"place": "active", "fetched_at": "2026-11-19T20:55:12Z",
  "windows": [{"name": "seven_day", "percent": 71.0, "resets_at": "2026-11-24T07:00:00Z"}]}]}
```

`place` is `active` or `rest`; window names are `five_hour`, `seven_day`, `seven_day_opus`,
`seven_day_sonnet`, `model:<name>` and `limit:<kind>` (a kind this version does not know); a window
whose reset time has passed shows 0. No name, address, token or fingerprint, and no network request
(it asks the local service). When the service does not run, or has just started and has not looked at
its accounts yet, it exits with a non-zero code and prints nothing on stdout.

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
  `seven_day`, `seven_day_opus`, `seven_day_sonnet`). It only counts when the account's own numbers
  show that window at 98 % or more, or cannot be had, for ten minutes; anything else is then the week.
- `resets_at`: its `anthropic-ratelimit-unified-reset` (Unix seconds; `resets_at_ms` in
  milliseconds), for the journal, and for an account whose numbers cannot be had: until when it is
  left, once its five hours or its week refused twice.
- `request_at_ms`: when the refused request left. A request sent before the last switch was the
  previous account's: the report then changes nothing (`already_switched`). Without it, so does a
  report made within the collection time after a switch (`collect_seconds`, 10 s at least).

No token, address or account name is sent: Claude Bascule knows which account is active. The
answer (one JSON line):

```json
{"switched": true, "from": "pro", "to": "max", "active": "max"}
{"switched": false, "reason": "none_available", "active": "pro", "back": {"account": "pro", "at_ms": 1796320554000}}
```

`reason` is `already_switched`, `room` (the account's own numbers show room: nothing changes, ask
again), `auto_off` (automatic switching or `switch_on_limit` is off: the account is still marked
exhausted until its reset), `none_available` (`back`: the first account to come back, and when),
`switching` (`to`: Claude Code holds the switch up, which goes on by itself; with `"reset": true`, an
offered reset of that account is being used, a few seconds) or `failed` (`tried`: the accounts that have
room and could not be moved in, with the last `error`; only the `error` when nothing can be saved on this
computer). After a switch, every Claude Code session uses the new account from its next request: the
proxy replays nothing and reads no credentials. A session that stopped on the limit is offered for
resume as usual (the Claude Code mod).

## The window

`app/src/main.rs` is a frame around the page in `app/ui`; the page asks the service for everything
(`call`, one request per connection).

**It follows the service.** `state` with `{rev, wait_ms}` is answered once the state is another one than
`rev`, or with `null` after `wait_ms` (`live.rs`: `rev` changes when something else than the time does):
each change shows at once, and at rest the window asks three times a minute. A service without `rev`
answers at once, and is asked every 1.5 s. A sign-in under way and a line of the journal move `rev` too
(`live::wake` after each change of what it is made of). After a command (`switch`, `resume.send`, `reread`…) the
service publishes its state before it answers. The page reads the fields listed in
`tools/state-fields.txt`: a test of the service publishes every one, a check of the page reads no other.

**It is drawn by change** (`dom.js`). The page is described anew from each state, then only what
differs from that description is changed in what is on screen: the focus, the caret, a text being
typed, an open menu and a button held down survive. `data-k` names an element among its siblings; a
handler takes its element from `ev.currentTarget`.

**Every action says how it ends** (`act`): its button waits, a line says that it runs when it takes
longer than a moment, an error stays until it is closed, in words (`ERRORS` in `i18n.js`: the first
pattern that matches the service's text; that text is in the tooltip).

**Without the service**, the page keeps the last numbers, greyed (they can be scrolled, not used), and
says since when. A service that takes a question and does not answer it within 10 s counts as one that is
away. One that is gone comes back by itself, or the window's program starts it (`revive`, below). After
25 s (2 minutes during an update) the banner says that it is not running and has a button: that one also
starts a service the person had stopped or turned off (`revive::asked`).

**The browser**: `web-seen.json` keeps when the Connector was last there, and in which browser. Without it,
the window says that the browser is closed or its extension is off: it cannot tell. On Linux, where the
browser's processes can be seen, one that has been open for three minutes without a word from the
Connector (`web.silent`) is something to repair: an orange lamp, and the guide. One that a test or a tool
runs (without a window, or with a profile of its own) is not the person's, and does not count.

**One window per state folder** (`window.rs`). It holds a lock on `app.lock` for as long as it lives;
whoever wants it in front (a notification, the popup, a second start of the app) touches `app.show`,
which it looks at every second. Its size and place are kept in `window.json` and used again unless no
screen shows them. `app.pid` is written for the services from before the lock. The page it shows and
the messages being typed are in its `localStorage`: the next window has them. While someone uses it (a
key, a click, an open dialog) it says so every half minute at most (`window.used`), for a service whose
updates wait for a pause.

**A page that died comes back.** WebKit and WebView2 run the page in a process of its own: when it
ends (no memory left, a crash) the window keeps its last picture, with dead buttons. The page is
loaded again when the system says that its process ended (Linux, macOS), not twice within 10 s (one that
ends as soon as it starts would end the whole program), or when it has asked for nothing for 90 s (on
Linux its process is killed first: one that hangs hears of nothing). The program starts itself again at
150 s, once. The journal has `window.reloaded`. A window older than its service (an update that could
not close it) starts again on the program that is there, once per version, when nobody has used it for a
minute. On Linux it does so in the same process (`exec`): the service and the installers open the window
in a systemd unit of its own, which ends with its process and everything that process started. That unit
has `KillMode=process`: a browser opened by a link of the window stays when the window goes.

**The Log** reads the journal's files (`journal`, newest first, `{limit, before, group}`): the state only
has the last events since the service started. The same event over and over is one line, with its count
and its first time (`first`), before which the next page starts. A filter is asked of the service, which
looks through the whole journal for it. The state has the size of the file (`journal`): another size,
another line. Kinds the Log has no words for are left out there (`journal.rs`, `LEFT_OUT`). A session is in
the file by its id: the page names it from the sessions and the events it holds, or says that it is closed.

**Notices.** News (a switch, nobody left, artifacts) can be turned off (**Settings → Advanced**).
What only the person can do (a sign-in, a permission, a session to resume) is always said, and stays
until it is closed (`Daemon::notify_you`). A notice the desktop could not show is tried again every
minute, for an hour when it waits for the person; the first failure is journaled (`notify.failed`).

**Hidden addresses** (`hide_emails`) are masked in the published state and in every answer, errors
included (`control::answered`); only the settings, which the window sends back, and what the Connector and
the mod need go as they are.

What runs without a desktop: `tools/ui-check.py` (nothing overflows, in every language and size),
`tools/ui-behaviour.py` (what the page does while the service moves, waits, fails or restarts),
`tools/strings-check.js` (the texts), `tools/window-e2e.py` (the program itself, on Linux: one window,
a page that comes back).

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
nobody answers for 20 s (5 s for the window, at once for a command a person typed): through launchd, Windows' parent, or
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
folder was removed, or put back from a copy). The time a computer sleeps does not count. A computer that
hangs itself (out of memory, a disk that does not answer) is no service that is stuck: when this very
program, started anew, has no memory to start or does not say its version within ten seconds
(`computer_hangs`, looked at once a minute), or when the watchdog itself was held up, the service is given
some twelve minutes more, since another one would hang there as well, and its three minutes once more when the
computer is well again. It waits for
nothing that may hang with the rest: fifteen seconds for its own look at the endpoint, as long for that
program, four for the journal (thirty on such a computer), and a minute at most for what must not be cut (`stop::hold`: a token being renewed, a
switch). systemd's own watchdog, fed by the loop only, covers a process that does not run at all: the
service arms it itself (half an hour, longer than all that: `WATCHDOG_USEC=` on the socket `NotifyAccess=main` gives), since a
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
