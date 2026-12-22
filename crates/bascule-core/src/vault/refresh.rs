//! A token renewed by Claude Code, in the folder that holds it.
//!
//! A refresh token serves once: from the moment Claude Code sends it, the only good one is in the
//! answer, until it is saved. So nothing here ends a Claude Code between the two, asks twice for one
//! renewal, or asks where the answer could not be saved; and the process outlives the service.

use super::whose::usable;
use crate::claude_locks::is_held;
use crate::store::{access_token, Slot};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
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
/// once `ASK` changed nothing (a Claude Code to come).
const LIST: [&str; 2] = ["mcp", "list"];
static TRY_LIST: AtomicBool = AtomicBool::new(false);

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
    Ok(oauth.is_some_and(|o| left(&o) < margin_ms.min(EARLY_MS)))
}

/// Have Claude Code renew the slot's access token when it ends within `margin_ms`, and check that it
/// did (docs/internals.md). An error starts with `refresh:` when the token stayed as it was.
pub fn refresh(slot: &Slot, is_main: bool, margin_ms: i64) -> Result<()> {
    if !due(slot, margin_ms)? {
        return Ok(());
    }
    renew(slot, is_main, |s| {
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
    renew(slot, is_main, |s| Ok(token(s)?.as_ref() != Some(&refused)))
}

/// One run of Claude Code there, where the answer can be saved; `done` says whether it helped.
fn renew(slot: &Slot, is_main: bool, done: impl Fn(&Slot) -> Result<bool>) -> Result<()> {
    if crate::stop::asked() {
        bail!("refresh: the service is ending");
    }
    if renewing(slot) {
        bail!("refresh: Claude Code is already renewing this token");
    }
    slot.can_save().context("refresh: it was not asked for")?;
    let list = !is_main && TRY_LIST.load(Ordering::Relaxed);
    let args: &[&str] = if list { &LIST } else { &ASK };
    let ran = run_claude(slot, is_main, args);
    slot.settle();
    // Even one that had to be ended may have saved it.
    if done(slot)? {
        return Ok(());
    }
    ran?;
    if !is_main {
        TRY_LIST.store(!list, Ordering::Relaxed);
    }
    bail!("refresh: Claude Code did not refresh the token")
}

/// The slot's access token, renewed first when it ends within `margin_ms`; None without a usable
/// sign-in.
pub fn fresh_access(slot: &Slot, is_main: bool, margin_ms: i64) -> Result<Option<String>> {
    refresh(slot, is_main, margin_ms)?;
    let oauth = slot.oauth()?.filter(usable);
    Ok(oauth.as_ref().and_then(access_token).map(str::to_string))
}

/// Whether a Claude Code is renewing the token there now.
fn renewing(slot: &Slot) -> bool {
    slot.renewal_locks().iter().any(|(d, g)| is_held(d, *g))
}

/// Run `claude <args>` on the slot (its folder as `CLAUDE_CONFIG_DIR` and working directory; for
/// Claude Code's own place no `CLAUDE_CONFIG_DIR` is set unless it is a test's), output discarded.
fn run_claude(slot: &Slot, is_main: bool, args: &[&str]) -> Result<()> {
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
    if !is_main || std::env::var_os("BASCULE_CLAUDE_DIR").is_some() {
        cmd.env("CLAUDE_CONFIG_DIR", &slot.dir)
            .current_dir(&slot.dir);
    } else {
        cmd.env_remove("CLAUDE_CONFIG_DIR");
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("run claude {}", args.join(" ")))?;
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        let waited = start.elapsed();
        if waited > LONGEST || (waited > LIMIT && !renewing(slot)) {
            end(&mut child);
            bail!(
                "claude {} did not finish in {} s",
                args.join(" "),
                waited.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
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
