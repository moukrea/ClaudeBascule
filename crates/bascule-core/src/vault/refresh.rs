//! A token renewed by Claude Code, in the folder that holds it.
//!
//! A refresh token serves once: from the moment Claude Code sends it, the only good one is in the
//! answer, until it is saved. So nothing here ends a Claude Code between the two, asks twice for one
//! renewal, or asks where the answer could not be saved; and the process outlives the service.

use super::whose::usable;
use crate::claude_locks::{is_held, Held};
use crate::store::{access_token, Slot};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Claude Code renews a token from five minutes before it ends (2.1.337 to 2.1.352); asked earlier,
/// it does nothing.
const EARLY_MS: i64 = 270_000;

/// Asked about an MCP server nobody has, Claude Code first looks at the account's claude.ai
/// connectors: it renews the token for that, saves it, says there is no such server and ends, in a
/// second (2.1.341 to 2.1.355). It waits half a minute for a slow answer, and starts none of the
/// user's MCP servers.
const ASK: [&str; 3] = ["mcp", "get", "claude-bascule-none"];
/// Does it too, but waits for every connector, and starts the user's servers: for a vault entry only,
/// once `ASK` changed nothing there (a Claude Code to come).
const LIST: [&str; 2] = ["mcp", "list"];
/// The entries where `ASK` changed nothing the last time: `LIST` is next there, once.
static TRY_LIST: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// How long it may take, and how long when it is in the middle of a renewal (it holds its lock from
/// the request to the save).
const LIMIT: Duration = Duration::from_secs(120);
const LONGEST: Duration = Duration::from_secs(600);

/// How long the access token is still good (ms; negative once it ended).
fn left(oauth: &Value) -> i64 {
    let ends = oauth.get("expiresAt").and_then(Value::as_i64).unwrap_or(0);
    ends - chrono::Utc::now().timestamp_millis()
}

/// Whether the slot's access token ends within `margin_ms`, so that `refresh` would have Claude Code
/// renew it. Not without a usable sign-in: only a new one helps.
pub fn due(slot: &Slot, margin_ms: i64) -> Result<bool> {
    let oauth = slot.oauth()?.filter(usable);
    Ok(oauth.is_some_and(|o| ends_within(&o, margin_ms)))
}

fn ends_within(oauth: &Value, margin_ms: i64) -> bool {
    left(oauth) < margin_ms.min(EARLY_MS)
}

/// Have Claude Code renew the slot's access token when it ends within `margin_ms`, and check that it
/// did (docs/internals.md). An error starts with `refresh:` when the token stayed as it was, with
/// `disk:` when it was not sent because the new one could not be saved.
pub fn refresh(slot: &Slot, is_main: bool, margin_ms: i64) -> Result<()> {
    refresh_within(slot, is_main, margin_ms, LIMIT)
}

/// `refresh`, with how long a command that renews nothing may take.
pub fn refresh_within(slot: &Slot, is_main: bool, margin_ms: i64, limit: Duration) -> Result<()> {
    if !due(slot, margin_ms)? {
        return Ok(());
    }
    renew(slot, is_main, limit, |s| {
        // A token good for another minute can still be used as it is.
        Ok(!due(s, margin_ms)? || s.oauth()?.is_some_and(|o| left(&o) > 60_000))
    })
}

/// Have Claude Code renew a token Anthropic refuses, whatever its date says (once for one token). Ok
/// when another one is there, or when the sign-in turned out to have ended.
pub fn renew_refused(slot: &Slot, is_main: bool) -> Result<()> {
    let token = |s: &Slot| -> Result<Option<String>> {
        let oauth = s.oauth()?.filter(usable);
        Ok(oauth.as_ref().and_then(access_token).map(crate::store::fp))
    };
    let Some(refused) = token(slot)? else {
        return Ok(());
    };
    renew(slot, is_main, LIMIT, |s| {
        Ok(token(s)?.as_ref() != Some(&refused))
    })
}

/// One run of Claude Code there, where the answer can be saved; `done` says whether it helped.
fn renew(
    slot: &Slot,
    is_main: bool,
    limit: Duration,
    done: impl Fn(&Slot) -> Result<bool>,
) -> Result<()> {
    crate::credman::refuse_run(slot).context("refresh: it was not asked for")?;
    if crate::stop::asked() {
        bail!("refresh: the service is ending");
    }
    if renewing(slot) {
        bail!("refresh: Claude Code is already renewing this token");
    }
    let _saved = crate::stop::hold();
    slot.can_save()
        .context("disk: a new token was not asked for")?;
    // Those a Claude Code that was killed left: this one would wait for a minute, then give up.
    let locks = slot.renewal_locks();
    if locks.iter().any(|(l, _)| l.exists()) {
        drop(Held::take(&locks, Duration::ZERO));
    }
    let failed = || TRY_LIST.lock().unwrap_or_else(|e| e.into_inner());
    let list = !is_main && failed().remove(&slot.dir);
    let args: &[&str] = if list { &LIST } else { &ASK };
    let ran = run_claude(slot, args, limit);
    slot.settle();
    // Even one that had to be ended may have saved it.
    if done(slot)? {
        return Ok(());
    }
    ran?;
    if !is_main && !list {
        failed().insert(slot.dir.clone());
    }
    bail!("refresh: Claude Code did not refresh the token")
}

/// The slot's access token, renewed first when it ends within `margin_ms`; None without a usable
/// sign-in.
pub fn fresh_access(slot: &Slot, is_main: bool, margin_ms: i64) -> Result<Option<String>> {
    let read = || Ok::<_, anyhow::Error>(slot.oauth()?.filter(usable));
    let mut oauth = read()?;
    if oauth.as_ref().is_some_and(|o| ends_within(o, margin_ms)) {
        refresh(slot, is_main, margin_ms)?;
        oauth = read()?;
    }
    Ok(oauth.as_ref().and_then(access_token).map(str::to_string))
}

/// Whether a Claude Code is renewing the token there now.
fn renewing(slot: &Slot) -> bool {
    slot.renewal_locks().iter().any(|(d, g)| is_held(d, *g))
}

/// Run `claude <args>` on the slot (its folder as `CLAUDE_CONFIG_DIR` and working directory; none is
/// set for Claude Code's default place), output discarded. It is over once a new token is there: what
/// the command goes on with holds nobody up.
fn run_claude(slot: &Slot, args: &[&str], limit: Duration) -> Result<()> {
    let token = || {
        let oauth = slot.oauth().ok().flatten();
        oauth.as_ref().and_then(access_token).map(crate::store::fp)
    };
    let before = token();
    let mut cmd = crate::platform::claude_apart();
    cmd.args(args)
        .env("DISABLE_AUTOUPDATER", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // With one of these in the service's environment, Claude Code uses another sign-in or another
    // folder than this one, and renews nothing here.
    for k in [
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
        "CLAUDE_CODE_SIMPLE",
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    ] {
        cmd.env_remove(k);
    }
    if slot.told {
        cmd.env("CLAUDE_CONFIG_DIR", &slot.dir)
            .current_dir(&slot.dir);
    } else {
        cmd.env_remove("CLAUDE_CONFIG_DIR");
    }
    let what = args.join(" ");
    let child = cmd.spawn().with_context(|| format!("run claude {what}"))?;
    let mut run = Run {
        child,
        what,
        start: Instant::now(),
        limit,
    };
    let (mut held, mut look) = (false, Duration::from_secs(1));
    while run.goes_on(slot)? {
        let (holds, waited) = (renewing(slot), run.start.elapsed());
        // Its locks were just given back, or a second went by (it may hold them for an instant only).
        if !holds && (held || waited >= look) {
            if token().is_some_and(|now| Some(now) != before) {
                let slot = slot.clone();
                std::thread::spawn(move || {
                    while matches!(run.goes_on(&slot), Ok(true)) {
                        std::thread::sleep(Duration::from_secs(1));
                    }
                });
                return Ok(());
            }
            look = waited + Duration::from_secs(1);
        }
        held = holds;
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// A `claude` at work on a slot.
struct Run {
    child: Child,
    what: String,
    start: Instant,
    limit: Duration,
}

impl Run {
    /// Whether it still runs. It is ended when it lasts too long, never between the request for a token
    /// and its save: it holds its lock all along.
    fn goes_on(&mut self, slot: &Slot) -> Result<bool> {
        if self.child.try_wait()?.is_some() {
            return Ok(false);
        }
        let waited = self.start.elapsed();
        if waited > LONGEST || (waited > self.limit && !renewing(slot)) {
            end(&mut self.child);
            let (what, s) = (&self.what, waited.as_secs());
            bail!("claude {what} did not finish in {s} s");
        }
        Ok(true)
    }
}

/// Ask it to end, and end it ten seconds later.
fn end(child: &mut Child) {
    crate::platform::ask_to_end(child.id());
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}
