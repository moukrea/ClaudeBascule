//! The moves of sign-ins between Claude Code's place and the vault's folders.
//!
//! A sign-in is in one place, or on its way with a trace on the disk. Each move is made under Claude
//! Code's own locks (no session renews or saves anything meanwhile) in this order: the files it
//! writes are made ready, the trace says what is about to change, the outgoing sign-in is kept in
//! its vault entry, the incoming one is written, looked at again, and only then leaves the folder it
//! came from. Whatever stops it (an error, a kill, a full disk), `Desk::recover` finds the trace and
//! what each place holds, and finishes the move or undoes it.

use super::whose::{self, by_ids, mark, named_right, owner, usable, Mark};
use crate::claude_locks::{busy, free_left, Guards, Held};
use crate::config::{is_email, Account, AccountList};
use crate::credman;
use crate::paths::Paths;
use crate::store::{atomic_write, pause, sign_in_ended, sweep, unreadable, Ready, Slot, TokenInfo};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// How long a move waits for Claude Code to finish what it does (a renewal of the token takes a
/// second, more on a slow network), or for a lock left by a program that died. Past it,
/// `claude_locks::Busy`: to be tried again.
pub const PATIENCE: Duration = Duration::from_secs(8);

/// `<state>/switch.json`: the trace of a move, and what Claude Code's place was last given. Names
/// and fingerprints, never a token.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Book {
    /// A move under way, or cut short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    moving: Option<Move>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last: Option<Last>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Move {
    at_ms: i64,
    /// Whose sign-in moves, and the vault folder it leaves.
    account: String,
    from: String,
    /// The vault folder it goes to; None: Claude Code's place.
    to: Option<String>,
    incoming: Mark,
    /// The sign-in it replaces, whose that one is, and whether that account's vault entry gets it.
    outgoing: Option<Mark>,
    owner: Option<String>,
    kept: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Last {
    at_ms: i64,
    account: String,
    sign_in: Mark,
    /// Whether another account's sign-in ends at the very same time, which then tells nothing.
    #[serde(default)]
    twin: bool,
}

fn file(paths: &Paths) -> PathBuf {
    paths.state.join("switch.json")
}

/// Whether a sign-in was ever seen in Claude Code's place.
pub fn was_in_place(paths: &Paths) -> bool {
    read(paths).last.is_some()
}

fn read(paths: &Paths) -> Book {
    std::fs::read(file(paths))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write(paths: &Paths, book: &Book) -> Result<()> {
    crate::store::private_dir(&paths.state)?;
    atomic_write(&file(paths), &serde_json::to_value(book)?)
}

/// The account whose sign-in `m` is, when Claude Bascule put it in Claude Code's place: the same
/// tokens, or the same sign-in refreshed since.
pub(super) fn put_there(paths: &Paths, m: &Mark) -> Option<String> {
    let last = read(paths).last?;
    let same = if last.twin {
        m.live() && m.refresh == last.sign_in.refresh
    } else {
        m.same_sign_in(&last.sign_in) == Some(true)
    };
    same.then_some(last.account)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The sign-in a folder holds; none in a file that is no JSON, as Claude Code sees it.
fn held(slot: &Slot) -> Result<Option<Value>> {
    match slot.oauth() {
        Err(e) if slot.keychain.is_none() && unreadable(&e) => Ok(None),
        r => r,
    }
}

/// The places a move touches, held (Claude Code's locks) while it lasts.
struct Desk<'a> {
    paths: &'a Paths,
    list: &'a AccountList,
    locks: Vec<Held>,
    taken: Vec<PathBuf>,
    wait: Duration,
    book: Book,
    /// The service does not end halfway (`stop`).
    _whole: crate::stop::Hold,
}

impl<'a> Desk<'a> {
    /// Hold Claude Code's place and these folders, and finish or undo a move that was cut short.
    /// Returns what became of it.
    fn open(
        paths: &'a Paths,
        list: &'a AccountList,
        folders: &[&Slot],
        wait: Duration,
    ) -> Result<(Desk<'a>, Option<Cut>)> {
        let mut desk = Desk {
            paths,
            list,
            locks: vec![],
            taken: vec![],
            wait,
            book: Book::default(),
            _whole: crate::stop::hold(),
        };
        let mut all = vec![&paths.main];
        all.extend(folders);
        desk.hold(&all)?;
        desk.book = read(paths);
        let cut = desk.recover()?;
        Ok((desk, cut))
    }

    /// Hold these folders as well.
    fn hold(&mut self, folders: &[&Slot]) -> Result<()> {
        let mut wanted: Vec<(PathBuf, Guards)> = vec![];
        let new = |dir: &PathBuf, wanted: &[(PathBuf, Guards)]| {
            !self.taken.contains(dir) && !wanted.iter().any(|(d, _)| d == dir)
        };
        for s in folders {
            if !s.dir.is_dir() {
                crate::store::private_dir(&s.dir)?;
            }
            for (dir, guards) in s.renewal_locks().into_iter().chain([s.creds_lock()]) {
                if new(&dir, &wanted) {
                    wanted.push((dir, guards));
                }
            }
        }
        if !wanted.is_empty() {
            self.locks.push(Held::take(&wanted, self.wait)?);
            self.taken.extend(wanted.into_iter().map(|(dir, _)| dir));
        }
        Ok(())
    }

    fn still_held(&self) -> Result<()> {
        self.locks.iter().try_for_each(Held::check)
    }

    fn entry(&self, name: &str) -> Slot {
        self.paths.account_slot(name)
    }

    fn write_book(&self) -> Result<()> {
        write(self.paths, &self.book)
    }

    /// Note whose sign-in Claude Code's place holds now, and that no move is under way.
    fn settled(&mut self, account: Option<&str>, sign_in: Option<Mark>) {
        self.book.moving = None;
        self.book.last = account.zip(sign_in).map(|(account, sign_in)| Last {
            at_ms: now_ms(),
            account: account.to_string(),
            // Only asked of tokens that do not say whose they are.
            twin: sign_in.who.is_none()
                && self.list.accounts.iter().any(|a| {
                    let there = || mark(&self.entry(&a.name)).ok().flatten();
                    a.name != account && there().is_some_and(|k| k.ends_with(&sign_in))
                }),
            sign_in,
        });
        whose::look_again();
        // Without it the trace stays: the next one looks again and finds nothing left to do.
        let _ = self.write_book();
    }

    /// Finish or undo the move the trace tells of, from what each place holds now. A copy that cannot
    /// be removed yet leaves the trace, and does not hold what comes next.
    fn recover(&mut self) -> Result<Option<Cut>> {
        let Some(m) = self.book.moving.clone() else {
            return Ok(None);
        };
        let from = self.entry(&m.from);
        let keeper = m.owner.as_ref().filter(|_| m.kept).map(|n| self.entry(n));
        let to = match &m.to {
            Some(folder) => self.entry(folder),
            None => self.paths.main.clone(),
        };
        let mut folders = vec![&to, &from];
        folders.extend(&keeper);
        self.hold(&folders)?;
        let there = held(&to)?.as_ref().map(Mark::of);
        let (new, old) = (Some(&m.incoming), m.outgoing.as_ref());
        let exactly = |other: Option<&Mark>| {
            let both = there.as_ref().zip(other);
            both.is_some_and(|(a, b)| a.live() && a.refresh == b.refresh)
        };
        // Sessions may have renewed the token since: the sign-in is the same then.
        let is = |other: Option<&Mark>| {
            let both = there.as_ref().zip(other);
            both.and_then(|(a, b)| a.same_sign_in(b)) == Some(true)
        };
        let arrived = exactly(new) || (!exactly(old) && is(new) && !is(old));
        let stayed = exactly(old) || (!exactly(new) && is(old) && !is(new));
        let (cut, account, copy) = if arrived {
            let copy = from.drop_oauth(&m.incoming.refresh);
            (Cut::Finished(m.account.clone()), Some(&m.account), copy)
        } else if stayed {
            let copy = match keeper.as_ref().zip(old) {
                Some((entry, out)) => entry.drop_oauth(&out.refresh),
                None => Ok(false),
            };
            (Cut::Undone(m.account.clone()), m.owner.as_ref(), copy)
        } else {
            // Somebody signed in to Claude Code since, or signed it out: every folder of the vault
            // still has its own.
            (Cut::Undone(m.account.clone()), None, Ok(false))
        };
        if copy.is_ok() {
            if m.to.is_none() {
                self.settled(account.map(String::as_str), there);
            } else {
                self.book.moving = None;
                let _ = self.write_book();
            }
        }
        Ok(Some(cut))
    }

    /// Write `value` in `to`, look at it again, then empty `from` of it. `kept` is written first: the
    /// outgoing sign-in, in its own vault entry. An error leaves everything as it was.
    fn carry(
        &mut self,
        m: Move,
        value: &Value,
        to: &Slot,
        kept: Option<(Slot, Ready)>,
    ) -> Result<()> {
        let ready = to.ready_oauth(Some(value))?;
        let (from, account) = (self.entry(&m.from), m.account.clone());
        let (incoming, outgoing) = (m.incoming.clone(), m.outgoing.clone());
        self.book.moving = Some(m);
        self.write_book()
            .context("the move could not be noted first: nothing was changed")?;
        let moved = (|| -> Result<Mark> {
            if let Some((entry, ready)) = kept {
                ready.put()?;
                let there = held(&entry)?.as_ref().map(Mark::of);
                if there.map(|t| t.refresh) != outgoing.as_ref().map(|o| o.refresh.clone()) {
                    bail!("the outgoing sign-in could not be kept in its vault entry");
                }
            }
            self.still_held()?;
            ready.put()?;
            self.stays(value, &incoming, outgoing.as_ref(), to)
        })();
        let there = match moved {
            Ok(there) => there,
            Err(e) => {
                // Back to what it was, or on to the end when the new one is in place after all.
                return match self.recover() {
                    Ok(Some(Cut::Finished(_))) => Ok(()),
                    Ok(_) => Err(e.context("nothing was changed")),
                    Err(_) => Err(e.context("what was begun is undone at the next try")),
                };
            }
        };
        // The trace stays while the folder it came from still has a copy: `recover` removes it.
        if from.drop_oauth(&incoming.refresh).is_ok() {
            if to.dir == self.paths.main.dir {
                self.settled(Some(&account), Some(there));
            } else {
                self.book.moving = None;
                let _ = self.write_book();
            }
        }
        whose::look_again();
        Ok(())
    }

    /// Whether what was written stays: a program that knows nothing of the locks may have written
    /// what it read before.
    fn stays(&self, value: &Value, new: &Mark, old: Option<&Mark>, to: &Slot) -> Result<Mark> {
        for again in 0..3 {
            if again > 0 {
                pause(Duration::from_millis(100));
                self.still_held()?;
                to.put_oauth(Some(value))?;
            }
            let there = held(to)?.as_ref().map(Mark::of);
            match there {
                Some(t) if t.live() && t.refresh == new.refresh => return Ok(t),
                Some(t) if t.live() && old.is_none_or(|o| o.refresh != t.refresh) => {
                    // A session renewed it already; or somebody signed in at this very moment.
                    let theirs = t.who.is_some() && t.same_sign_in(new) == Some(true);
                    if theirs {
                        return Ok(t);
                    }
                    bail!("Claude Code signed in meanwhile");
                }
                // The old one again, or nothing.
                _ => {}
            }
        }
        bail!("verification failed: Claude Code keeps writing the sign-in it had");
    }
}

/// What became of a move that was cut short, for the account it was for.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cut {
    Finished(String),
    Undone(String),
}

// ---- the switch ------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct SwitchReport {
    pub from: Option<String>,
    pub to: String,
    pub checked_in: Option<String>,
    pub now_live: String,
    /// Whether `.claude.json` names the new account. Not yet: why is in `name_error`, and `heal`
    /// writes it as soon as it can (the sessions go by the tokens).
    pub account_written: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_error: Option<String>,
}

struct Plan {
    from: Option<String>,
    outgoing: Option<Value>,
    incoming: Value,
}

/// What a switch to `target` would move, or why it cannot be done.
fn plan(paths: &Paths, list: &AccountList, target: &Account) -> Result<Plan> {
    credman::refuse_write(&paths.main)?;
    let to = &target.name;
    let outgoing = held(&paths.main)?;
    let from = owner(paths, list, outgoing.as_ref().map(Mark::of).as_ref()).map(|a| a.name.clone());
    if from.is_none() && outgoing.as_ref().is_some_and(usable) {
        let email = paths.main.email();
        // The address of a listed account, in another organization: to add it is of no use.
        let named = email.as_deref().and_then(|e| list.by_email(e));
        if let Some(a) = named.filter(|a| whose::not_theirs(paths, a, &paths.main).is_some()) {
            bail!(
                "Claude Code is signed in to another organization than the one {} uses here: run /login there and choose that one, or remove the account here and add it again",
                a.email
            );
        }
        bail!(
            "the account signed in to Claude Code ({}) is not in accounts.toml: add it before switching, or its tokens would be lost",
            email.unwrap_or_else(|| "unknown".into())
        );
    }
    if from.as_deref() == Some(to) {
        bail!("{to} is already the active account");
    }
    let slot = paths.account_slot(to);
    let incoming = slot.oauth()?.with_context(|| {
        format!("{to} has no tokens in the vault: sign in first (bascule login {to})")
    })?;
    // A block Claude Code emptied would sign Claude Code out.
    if let Some(why) = sign_in_ended(&incoming, now_ms()) {
        bail!("{to}'s Claude Code sign-in ended ({why}): sign in again first (bascule login {to})");
    }
    if let Some(other) = by_ids(paths, list, &Mark::of(&incoming)).filter(|a| a.name != *to) {
        bail!(
            "the vault entry '{to}' holds the sign-in of '{}'",
            other.name
        );
    }
    if let Some(email) = slot.email() {
        if !email.eq_ignore_ascii_case(&target.email) {
            bail!(
                "the vault entry '{to}' is signed in as {email}, not {}",
                target.email
            );
        }
    }
    Ok(Plan {
        from,
        outgoing,
        incoming,
    })
}

/// Switch Claude Code to the account `to`: its sign-in goes in Claude Code's place, the one that was
/// there in its own vault entry. An error leaves everything as it was.
pub fn switch(paths: &Paths, list: &AccountList, to: &str) -> Result<SwitchReport> {
    switch_within(paths, list, to, PATIENCE)
}

/// `switch`, waiting at most `wait` for what Claude Code has under way.
pub fn switch_within(
    paths: &Paths,
    list: &AccountList,
    to: &str,
    wait: Duration,
) -> Result<SwitchReport> {
    let target = list
        .by_name(to)
        .with_context(|| format!("unknown account '{to}' (accounts.toml)"))?;
    // What refuses it is said at once, even while Claude Code holds a lock.
    if read(paths).moving.is_none() {
        plan(paths, list, target)?;
    }
    let entry = paths.account_slot(to);
    let (mut desk, _) = Desk::open(paths, list, &[&entry], wait)?;
    let plan = plan(paths, list, target)?;
    let mut kept = None;
    let mut checked_in = None;
    if let (Some(name), Some(out)) = (&plan.from, &plan.outgoing) {
        let slot = paths.account_slot(name);
        desk.hold(&[&slot])?;
        desk.refile(name)?;
        // A new sign-in that landed in the vault entry and was not yet moved into Claude Code's
        // place (a renewal, `place`) stays there: an ended block, an older sign-in (it ends first),
        // or the same one with a token that has served, never replaces it.
        let there = held(&slot)?.filter(usable);
        let stays = there
            .as_ref()
            .is_some_and(|k| !usable(out) || Mark::of(k).outlives(&Mark::of(out)));
        if stays {
            checked_in = there.as_ref().map(|k| TokenInfo::of(k).refresh);
        } else {
            kept = Some((slot.clone(), slot.ready_oauth(Some(out))?));
            checked_in = Some(TokenInfo::of(out).refresh);
        }
        // Its account object too: its own, whatever `.claude.json` names now.
        if let Some(from) = list.by_name(name) {
            let theirs = Some(whose::account_object(paths, from, out));
            if theirs != slot.account().ok().flatten() {
                let _ = slot.set_account_within(theirs.as_ref(), Duration::from_secs(1));
            }
        }
    }
    desk.carry(
        Move {
            at_ms: now_ms(),
            account: to.to_string(),
            from: to.to_string(),
            to: None,
            incoming: Mark::of(&plan.incoming),
            outgoing: plan.outgoing.as_ref().map(Mark::of),
            owner: plan.from.clone(),
            kept: kept.is_some(),
        },
        &plan.incoming,
        &paths.main,
        kept,
    )?;
    // The name comes after, on its own: who is active is read from the tokens, and a file that cannot
    // be written now (held, no room, a link) does not keep the sessions on an account at its limit.
    drop(desk);
    let named = name(paths, target, &plan.incoming, Duration::from_secs(3));
    Ok(SwitchReport {
        from: plan.from,
        to: to.to_string(),
        checked_in,
        now_live: TokenInfo::of(&plan.incoming).refresh,
        account_written: matches!(named, Ok(true)),
        name_error: named.err().map(|e| format!("{e:#}")),
    })
}

/// Have `.claude.json` name the account whose tokens are in Claude Code's place. Returns false, with
/// nothing written, when somebody else signed in meanwhile.
fn name(paths: &Paths, account: &Account, tokens: &Value, wait: Duration) -> Result<bool> {
    let object = whose::account_object(paths, account, tokens);
    if paths.main.account()?.as_ref() == Some(&object) {
        return Ok(true);
    }
    write_name(paths, &object, tokens, wait)
}

/// Write this account object there if `tokens` are still in place, looked at under the lock a `/login`
/// needs for its own name.
fn write_name(paths: &Paths, object: &Value, tokens: &Value, wait: Duration) -> Result<bool> {
    let theirs = Mark::of(tokens);
    paths.main.set_account_if(Some(object), wait, &|| {
        let there = held(&paths.main)?.as_ref().map(Mark::of);
        Ok(there.is_some_and(|m| m.same_sign_in(&theirs) == Some(true)))
    })
}

/// After a switch, sessions rewrite `.claude.json` often: put the account's name back if it was
/// reverted. Only while its tokens are the ones in place: the name of `to` never goes over another
/// account's.
pub fn recheck_account(paths: &Paths, list: &AccountList, to: &str) -> Result<bool> {
    let target = list.by_name(to).context("unknown account")?;
    let tokens = held(&paths.main)?;
    let active = owner(paths, list, tokens.as_ref().map(Mark::of).as_ref());
    let (Some(tokens), Some(true)) = (&tokens, active.map(|a| a.name == to)) else {
        return Ok(false);
    };
    if named_right(paths, target, &Mark::of(tokens)) {
        return Ok(false);
    }
    name(paths, target, tokens, Duration::from_secs(3))
}

// ---- a new sign-in ----------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct Placed {
    /// It went in Claude Code's place (the account is the active one), not in its vault entry.
    pub active: bool,
    /// The fingerprint of its refresh token.
    pub now_live: String,
    /// The account's address, when the list had another one: it changed at Anthropic (`readdress`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

/// Put the new sign-in of `name` found in `from` (the vault folder it was made in) where that
/// account's tokens belong now: Claude Code's place for the active account, else its vault entry.
/// Then `from` holds it no more. Refused, with nothing changed, when it is not the account's or when
/// another account's sign-in is in the way. `claude_locks::busy` errors: try again in a moment.
///
/// `works`: Anthropic has just accepted it (`login::prove`). It then takes the place of one that ends
/// later too, which may be revoked without a sign of it here, and gives way only to this very sign-in,
/// used there since, or to one made a moment after it (a `/login` in a session).
pub fn place(
    paths: &Paths,
    list: &AccountList,
    name: &str,
    from: &Slot,
    wait: Duration,
    works: bool,
) -> Result<Placed> {
    let account = list
        .by_name(name)
        .with_context(|| format!("unknown account '{name}'"))?;
    let entry = paths.account_slot(name);
    let folder = from
        .dir
        .strip_prefix(&paths.vault)
        .ok()
        .and_then(|f| f.to_str())
        .context("a new sign-in is made in a folder of the vault")?
        .to_string();
    let (mut desk, _) = Desk::open(paths, list, &[from, &entry], wait)?;
    let new = from
        .oauth()?
        .filter(usable)
        .context("there is no new sign-in to move in")?;
    if let Some(why) = whose::not_theirs(paths, account, from) {
        bail!("{why}: nothing was changed");
    }
    let incoming = Mark::of(&new);
    let in_place = held(&paths.main)?;
    let active = owner(paths, list, in_place.as_ref().map(Mark::of).as_ref())
        .is_some_and(|a| a.name == name);
    let named = |o: &Value| crate::store::email_of(o).filter(|e| is_email(e));
    let object = from.account().ok().flatten().filter(|o| named(o).is_some());
    let address = object.as_ref().and_then(named);
    let address = address.filter(|e| !e.eq_ignore_ascii_case(&account.email));
    let done = |refresh: &str| Placed {
        active,
        now_live: refresh.to_string(),
        address: address.clone(),
    };
    if !active && from.dir == entry.dir {
        return Ok(done(&incoming.refresh));
    }
    let to = if active { &paths.main } else { &entry };
    if !active {
        desk.refile(name)?;
    }
    let there = if active { in_place } else { held(&entry)? };
    let outgoing = there.as_ref().map(Mark::of);
    let good = there.as_ref().is_some_and(usable);
    let theirs = outgoing.as_ref().and_then(|o| o.who.as_ref());
    if good
        && theirs
            .zip(incoming.who.as_ref())
            .is_some_and(|(a, b)| !a.same_person(b))
    {
        bail!("another account's sign-in is there: nothing was changed");
    }
    // Before the tokens: an entry under an address the list does not have is nobody's.
    let listed = match (&address, &object) {
        (Some(_), Some(object)) => Some(whose::readdress(paths, name, object)?),
        _ => None,
    };
    let account = listed
        .as_ref()
        .and_then(|l| l.by_name(name))
        .unwrap_or(account);
    if let Some(o) = &outgoing {
        // A later sign-in was made there; or this very one, by a try that was cut short, and Claude
        // Code has used it since.
        let same = o.same_sign_in(&incoming) == Some(true);
        let after = o.ends.zip(incoming.ends);
        let after = after.is_some_and(|(o, new)| o - new < 86_400_000);
        let later = o.outlives(&incoming) && (!works || same || after);
        if good && (o.refresh == incoming.refresh || later) {
            from.drop_oauth(&incoming.refresh)?;
            return Ok(done(&o.refresh));
        }
    }
    let object = object.or_else(|| Some(whose::account_object(paths, account, &new)));
    desk.carry(
        Move {
            at_ms: now_ms(),
            account: name.to_string(),
            from: folder,
            to: (!active).then(|| name.to_string()),
            incoming: incoming.clone(),
            owner: outgoing.is_some().then(|| name.to_string()),
            outgoing,
            kept: false,
        },
        &new,
        to,
        None,
    )?;
    drop(desk);
    // The entry keeps the account object of the active one too: who it is is known from it.
    let _ = entry.set_account_within(object.as_ref(), Duration::from_secs(3));
    if let (true, Some(object)) = (active, &object) {
        let _ = write_name(paths, object, &new, Duration::from_secs(3));
    }
    Ok(done(&incoming.refresh))
}

/// The active account when a new sign-in of its own waits in its vault entry (`bascule login`, a
/// service stopped before it moved it): it ends later than the one Claude Code has, or that one
/// ended. None while it cannot go there (`credman.rs`).
pub fn waiting(paths: &Paths, list: &AccountList) -> Option<String> {
    if credman::took(&paths.main).is_some() {
        return None;
    }
    let there = held(&paths.main).ok()?;
    let active = owner(paths, list, there.as_ref().map(Mark::of).as_ref())?;
    let entry = paths.account_slot(&active.name);
    let new = held(&entry).ok()?.filter(usable)?;
    let (m, old) = (Mark::of(&new), there.filter(usable).as_ref().map(Mark::of));
    let better = old.is_none_or(|o| m.refresh != o.refresh && m.outlives(&o));
    let theirs = whose::not_theirs(paths, active, &entry).is_none();
    (better && theirs).then(|| active.name.clone())
}

// ---- repairs ----------------------------------------------------------------------------------

/// What `heal` put right.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Healed {
    /// A move that was cut short.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut: Option<Cut>,
    /// The vault entries whose second copy of a live sign-in was removed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub removed_copies: Vec<String>,
    /// Sign-ins found in another account's entry, put back in their own: (found in, whose).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refiled: Vec<(String, String)>,
    /// `.claude.json` named another account than the one whose tokens are there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renamed: Option<String>,
    /// It still does, and why it could not be put right.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub misnamed: Option<String>,
}

impl Healed {
    pub fn is_empty(&self) -> bool {
        *self == Healed::default()
    }
}

enum Wrong {
    /// A second copy of the sign-in in Claude Code's place, or one retired since.
    Copy(Mark),
    /// The sign-in of this other account.
    Of(String, Mark),
}

/// What is wrong with the sign-in in the vault entry of `name`.
fn wrong(paths: &Paths, list: &AccountList, name: &str, main: Option<&Mark>) -> Option<Wrong> {
    let there = mark(&paths.account_slot(name)).ok().flatten()?;
    if !there.live() {
        return None;
    }
    let whose = by_ids(paths, list, &there).map_or(name, |a| a.name.as_str());
    if let Some(m) = main.filter(|m| m.live()) {
        let active = owner(paths, list, main).is_some_and(|a| a.name == whose);
        let same = there.refresh == m.refresh || (active && there.same_sign_in(m) == Some(true));
        // Retired by a refresh made in the other place since.
        if same && there.expires <= m.expires {
            return Some(Wrong::Copy(there));
        }
    }
    (whose != name).then(|| Wrong::Of(whose.to_string(), there))
}

impl Desk<'_> {
    /// Put the sign-in found in the entry of `name` where it belongs, when it is not there.
    fn refile(&mut self, name: &str) -> Result<Healed> {
        let mut healed = Healed::default();
        let main = held(&self.paths.main)?.as_ref().map(Mark::of);
        match wrong(self.paths, self.list, name, main.as_ref()) {
            None => {}
            Some(Wrong::Copy(there)) => {
                // The copy may be all that says whose the other one is.
                let whose = owner(self.paths, self.list, main.as_ref()).map(|a| a.name.clone());
                self.settled(whose.as_deref(), main);
                if self.entry(name).drop_oauth(&there.refresh)? {
                    healed.removed_copies.push(name.to_string());
                }
            }
            Some(Wrong::Of(whose, there)) => {
                let (found, own) = (self.entry(name), self.entry(&whose));
                self.hold(&[&found, &own])?;
                let better = held(&own)?
                    .filter(usable)
                    .is_some_and(|k| Mark::of(&k).outlives(&there));
                if !better {
                    let value = held(&found)?.context("it is gone")?;
                    self.still_held()?;
                    own.put_oauth(Some(&value))?;
                }
                found.drop_oauth(&there.refresh)?;
                healed.refiled.push((name.to_string(), whose));
            }
        }
        Ok(healed)
    }
}

/// Finish or undo a move that was cut short, remove second copies, put each sign-in back in its own
/// account's place, and have `.claude.json` name the account whose tokens are there (`misnamed` when it
/// cannot). Looks first, and takes Claude Code's locks only when there is something to do; a `Busy`
/// error is tried again later.
pub fn heal(paths: &Paths, list: &AccountList) -> Result<Healed> {
    let mut healed = Healed::default();
    let main = held(&paths.main)?.as_ref().map(Mark::of);
    let bad: Vec<String> = list
        .accounts
        .iter()
        .filter(|a| wrong(paths, list, &a.name, main.as_ref()).is_some())
        .map(|a| a.name.clone())
        .collect();
    if read(paths).moving.is_some() || !bad.is_empty() || !noted(paths, list, main.as_ref()) {
        let (mut desk, cut) = Desk::open(paths, list, &[], PATIENCE)?;
        healed.cut = cut;
        for a in &list.accounts {
            // One entry that cannot be mended leaves the others.
            let slot = paths.account_slot(&a.name);
            if !bad.contains(&a.name) || desk.hold(&[&slot]).is_err() {
                continue;
            }
            if let Ok(h) = desk.refile(&a.name) {
                healed.removed_copies.extend(h.removed_copies);
                healed.refiled.extend(h.refiled);
            }
        }
        let main = held(&paths.main)?.as_ref().map(Mark::of);
        if desk.book.moving.is_none() && !noted(paths, list, main.as_ref()) {
            let first = desk.book.last.is_none();
            let older = main.as_ref().filter(|_| first);
            let whose = older
                .and_then(|m| put_by_an_older_version(paths, list, m))
                .or_else(|| owner(paths, list, main.as_ref()))
                .map(|a| a.name.clone());
            desk.settled(whose.as_deref(), main);
        }
    }
    if let Some(tokens) = held(&paths.main)? {
        let m = Mark::of(&tokens);
        if let Some(a) = owner(paths, list, Some(&m)) {
            remember(paths, a, &tokens);
            if !named_right(paths, a, &m) {
                match name(paths, a, &tokens, Duration::from_secs(2)) {
                    Ok(true) => healed.renamed = Some(a.name.clone()),
                    Ok(false) => {}
                    Err(e) if busy(&e) => return Err(e),
                    Err(e) => healed.misnamed = Some(format!("{e:#}")),
                }
            }
        }
    }
    Ok(healed)
}

/// A sign-in lasts 30 days, whatever the refreshes.
const SIGN_IN_MS: i64 = 30 * 86_400_000;

/// Whose the sign-in in Claude Code's place is, at the first look of a version that notes it, when its
/// tokens do not say (made before December 2026): the older version only had `.claude.json`, where a
/// session may have put an older name back since, or where a switch cut halfway left the former one.
/// Its journal tells which account it put there last. None when that says nothing.
fn put_by_an_older_version<'a>(
    paths: &Paths,
    list: &'a AccountList,
    m: &Mark,
) -> Option<&'a Account> {
    if m.who.is_some() || !m.live() {
        return None;
    }
    let made = |m: &Mark| m.ends.map(|e| e - SIGN_IN_MS);
    // The usable sign-in in an account's entry, when it is another one than that.
    let own = |a: &Account| {
        let there = held(&paths.account_slot(&a.name)).ok().flatten();
        let there = there.filter(usable).as_ref().map(Mark::of);
        there.filter(|k| k.same_sign_in(m) != Some(true))
    };
    // The only account whose sign-in left its entry, which still says who it is: nothing at all is there,
    // where one that ended leaves a block.
    let out = || {
        let gone = |a: &&Account| {
            let there = held(&paths.account_slot(&a.name));
            there.is_ok_and(|o| o.is_none()) && whose::kept_account(paths, a).is_some()
        };
        let mut all = list.accounts.iter().filter(gone);
        all.next().filter(|_| all.next().is_none())
    };
    let Some((to, at)) = crate::observe::last_switch(paths) else {
        // Its first switch ever, cut halfway: the account `.claude.json` still names has its own back.
        let named = paths.main.email().and_then(|e| list.by_email(&e))?;
        return own(named).and_then(|_| out());
    };
    let to = list.by_name(&to)?;
    // The one it put there is back in its own entry: a later switch began, which its journal does not
    // have.
    if own(to).is_some_and(|k| made(&k).is_some_and(|made| made < at)) {
        return out();
    }
    // Made before that switch: it is the one it brought. A later one is a `/login`'s.
    made(m).is_some_and(|made| made < at).then_some(to)
}

/// Whether what Claude Bascule noted last says whose sign-in is in Claude Code's place.
fn noted(paths: &Paths, list: &AccountList, main: Option<&Mark>) -> bool {
    let Some(m) = main.filter(|m| m.live()) else {
        return true;
    };
    owner(paths, list, main).is_none_or(|a| put_there(paths, m).as_ref() == Some(&a.name))
}

/// At the service's start: remove what a program of ours that was killed left behind, its locks (each
/// blocks Claude Code for up to a minute) and its half-written files. Returns false while one of
/// its locks is too recent to tell (it may be another program at work): to be asked again.
pub fn clean(paths: &Paths) -> bool {
    let mut slots = vec![paths.main.clone()];
    // The folders of the vault, listed accounts' or not; the lock next to one ends in `.lock`.
    for e in std::fs::read_dir(&paths.vault)
        .into_iter()
        .flatten()
        .flatten()
    {
        let other = |n: &&str| !n.ends_with(".lock") && !n.contains(".bascule.");
        if let Some(name) = e.file_name().to_str().filter(other) {
            slots.push(paths.account_slot(name));
        }
    }
    sweep(&paths.vault);
    sweep(&paths.state);
    sweep(&paths.config_dir);
    let mut done = true;
    for s in slots {
        sweep(&s.dir);
        if let Some(dir) = s.conf.parent().filter(|d| *d != s.dir) {
            sweep(dir);
        }
        let locks = s.renewal_locks().into_iter();
        for (dir, _) in locks.chain([s.creds_lock(), s.conf_lock()]) {
            done &= free_left(&dir);
        }
    }
    done
}

/// The vault entry of the active account keeps its account object: who it is is known from it,
/// whatever `.claude.json` says later, and whoever signs in there next.
fn remember(paths: &Paths, a: &Account, tokens: &Value) {
    let slot = paths.account_slot(&a.name);
    let object = whose::account_object(paths, a, tokens);
    let known = whose::known(paths, a);
    let done = match whose::Who::of(tokens) {
        Some(theirs) => known.is_some_and(|k| k.is(&theirs)),
        // An older sign-in does not say who it is for: the object Claude Code has for its address does.
        None => known.is_some() || whose::Who::of(&object).is_none(),
    };
    // A sign-in that waits there came with its own.
    if !done && held(&slot).is_ok_and(|o| o.is_none()) {
        let _ = slot.set_account_within(Some(&object), Duration::from_secs(1));
    }
}
