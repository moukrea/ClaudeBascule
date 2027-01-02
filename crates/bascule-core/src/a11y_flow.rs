//! The steps of a move of Claude in Chrome, and of a consent of Claude Code's, whatever reads and presses the
//! browser's pages (`Desktop`): the desktop's accessibility on Linux (`a11y_linux.py`), Windows UI
//! Automation (`a11y_win.rs`), or the macOS Accessibility API (`a11y_mac.rs`).
//!
//! A move (`web/moves.rs` runs it, with the Connector's part) takes these steps on Claude in Chrome's options
//! page, opened for it:
//!
//! 1. `shown`, then `look`: whom it is signed in with, before anything is touched. On the right account
//!    already, there is nothing to do. The account's menu, which says it, is open for that moment only (`shut`).
//! 2. claude.ai goes to the account (not here). Claude in Chrome may go after it by itself (from its version
//!    1.0.121 on, where Anthropic's servers turned that on): it is given a moment for that, since its **Log
//!    out** also removes the shortcuts and scheduled tasks saved in it.
//! 3. Else `resign` signs it out, when it may (`may`): its **Log out** button (up to 1.0.109), or the **Log out**
//!    item of the account menu at the end of its sidebar, whom it is on being read again right before. It then
//!    presses **Log in** (or **Continue**, when it asks whether to go on as the account), which opens claude.ai's
//!    consent page in a tab.
//! 4. The Connector presses that page, only when it names the account; these steps do it when it does not.
//!    claude.ai's sign-in page in its place ends the move: only the person signs in there, and nobody is waited
//!    for. A check that a person is there (a captcha) is theirs to answer: nothing is pressed there any more, and
//!    they are given time (`CHECKING`).
//! 5. It is over once the options page names the account.
//!
//! A renewal of Claude Code's sign-in (`renew.rs`) takes one step (`authorize`), on Claude Code's consent page.

use crate::pages::{
    APPROVE, CC_CLIENT, CHECK_MAKER, CIC_CLIENT, CONTINUE, LOGOUT, SIGNIN, SITE_OPEN, SITE_SIGNIN,
};

/// The controls a move presses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Button,
    /// A button that opens a menu (`aria-haspopup="menu"`).
    MenuButton,
    MenuItem,
}

pub(crate) struct Control<N> {
    pub node: N,
    pub kind: Kind,
    pub name: String,
}

/// What a page shows: its controls in document order, and its text in lower case.
pub(crate) struct Page<N> {
    pub controls: Vec<Control<N>>,
    pub text: String,
}

impl<N> Default for Page<N> {
    fn default() -> Self {
        Page {
            controls: Vec::new(),
            text: String::new(),
        }
    }
}

/// A browser's accessibility tree, as one platform reads it.
pub(crate) trait Desktop {
    type Node: Clone;
    /// Whether a browser in scope is on the accessibility tree at all.
    fn browsers(&mut self) -> bool;
    /// The pages shown (each window's current tab, extension views), with their address,
    /// without walking into any of them.
    fn documents(&mut self) -> Vec<(Self::Node, String)>;
    /// One walk of a page.
    fn page(&mut self, doc: &Self::Node) -> Page<Self::Node>;
    /// Press a control like a screen reader does (its default action).
    fn press(&mut self, node: &Self::Node) -> bool;
    /// Seconds since some fixed point (tests use a virtual clock).
    fn now(&self) -> f64 {
        use std::sync::OnceLock;
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_secs_f64()
    }
    fn sleep(&mut self, secs: f64) {
        std::thread::sleep(std::time::Duration::from_secs_f64(secs));
    }
    /// Why it cannot go on (its helper ended, the browser closed): said instead of what was not found.
    fn broken(&self) -> Option<String> {
        None
    }
}

/// Where the move's pages are: Claude in Chrome's options and claude.ai (tests point them at
/// fixture pages).
#[derive(Clone, Debug)]
pub struct Pages {
    /// The address of Claude in Chrome's options page: a move's own one has a mark (`cic_options`).
    pub options: String,
    /// claude.ai's origin.
    pub claude: String,
    /// The `state` of the Claude Code sign-in under way: another consent page left open, for another
    /// computer or another account, is not ours to press. None: any.
    pub state: Option<String>,
}

/// The value of `key` in an address's query, as it is written there.
pub(crate) fn param<'a>(u: &'a str, key: &str) -> Option<&'a str> {
    let query = u.split('#').next()?.split_once('?')?.1;
    query
        .split('&')
        .find_map(|p| p.split_once('=').filter(|(k, _)| *k == key))
        .map(|(_, v)| v)
}

/// The address of Claude in Chrome's options page for the move `id`, in the `n`th place it is opened in: the page of
/// another window, or of another profile, is not taken for it. The end is there for its first letters to be nobody
/// else's address.
pub fn cic_options(id: i64, n: usize) -> String {
    format!("{}?claude-bascule={id}-{n}.", Pages::default().options)
}

impl Default for Pages {
    fn default() -> Self {
        Pages {
            options: format!("chrome-extension://{}/options.html", crate::pages::CIC_ID),
            claude: "https://claude.ai".into(),
            state: None,
        }
    }
}

impl Pages {
    /// For the sign-in of Claude Code whose page is at `url`: that page only.
    pub(crate) fn for_sign_in(url: &str) -> Pages {
        Pages {
            state: param(url, "state").map(str::to_string),
            ..Pages::default()
        }
    }

    pub(crate) fn is_options(&self, u: &str) -> bool {
        u.starts_with(&self.options)
    }

    /// claude.ai's consent page for the client `client`: the very page, asked by that client itself (another
    /// one can name it elsewhere in its address).
    fn consents(&self, u: &str, client: &str) -> bool {
        let page = u.split(['?', '#']).next().unwrap_or("");
        page.strip_prefix(self.claude.as_str()) == Some("/oauth/authorize")
            && param(u, "client_id") == Some(client)
    }

    /// Claude in Chrome's sign-in page on claude.ai.
    pub(crate) fn is_consent(&self, u: &str) -> bool {
        self.consents(u, CIC_CLIENT)
    }

    pub(crate) fn is_login(&self, u: &str) -> bool {
        u.starts_with(&format!("{}/login", self.claude))
            || u.starts_with(&format!("{}/magic-link", self.claude))
    }

    /// claude.ai's sign-in page in the consent's place, for a session that works but comes from a
    /// sign-in Anthropic finds too old (`/login?reauth=…&from=…&email=…`, seen on 2026-12-22).
    pub(crate) fn is_reauth(&self, u: &str) -> bool {
        self.is_login(u) && (u.contains("?reauth=") || u.contains("&reauth="))
    }

    /// Claude Code's consent page on claude.ai, for the sign-in under way.
    pub(crate) fn is_code_consent(&self, u: &str) -> bool {
        self.consents(u, CC_CLIENT)
            && (self.state.as_deref()).is_none_or(|s| param(u, "state") == Some(s))
    }

    /// What claude.ai's sign-in page says when it shows in the place of the consent for `email`.
    fn asks_to_sign_in(&self, u: &str, email: &str) -> String {
        if self.is_reauth(u) {
            return crate::renew::REAUTH.into();
        }
        format!("claude.ai is signed out in this browser: {email}'s saved session has expired")
    }
}

/// Whom Claude in Chrome is signed in with, as its options page says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    /// The account it should be on.
    Target,
    Other,
    /// Somebody the page does not name.
    Unnamed,
    /// It is signed out.
    Out,
}

/// How Claude in Chrome came to the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// By itself, or once it had asked whether to go on as that account: it follows claude.ai.
    Followed,
    /// Signed out if it was in, and in again.
    SignedIn,
}

/// What is known of the consent a move waits for, beside what its page shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Word {
    Nothing,
    /// The Connector pressed it, so many seconds ago.
    Pressed(f64),
    /// claude.ai waits for the person themselves there. The Connector follows them, and says when that is over.
    Theirs,
    /// It is over, and why.
    Over(String),
}

/// The time a move leaves to others, in seconds.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    /// To Claude in Chrome, to follow claude.ai by itself before it is signed out.
    pub follow: f64,
    /// To the Connector, to press the consent page once it names the account.
    pub patience: f64,
    /// claude.ai asked last time for a check that a person is there: they press its consent themselves.
    pub person: bool,
}

/// What Claude in Chrome's options page offers.
enum Options<N> {
    /// Signed in, with its Log out in view, whom the page names, and whether it should name somebody (since
    /// 1.0.110: Log out is in the account's menu).
    In(N, Named, bool),
    /// Signed in, Log out behind a menu: the page's menu buttons, in document order.
    Menus(Vec<N>),
    /// Signed out: the button that signs in, and the account it asks about (« Continue as …? »).
    Out(N, Option<Named>),
    /// Signed out with claude.ai, or kept out by the plan of claude.ai's account: it goes on once claude.ai is signed
    /// in with another one.
    Site,
}

fn named<N: Clone>(p: &Page<N>, kinds: &[Kind], labels: &[&str]) -> Option<N> {
    p.controls
        .iter()
        .find(|c| kinds.contains(&c.kind) && labels.contains(&c.name.trim()))
        .map(|c| c.node.clone())
}

/// Whether the page asks for a check that a person is there.
fn checks<N>(p: &Page<N>) -> bool {
    let its = |c: &Control<N>| c.name.to_lowercase().contains(CHECK_MAKER);
    p.controls.iter().any(its)
}

pub(crate) struct Flow<'a, D: Desktop> {
    pub d: &'a mut D,
    pub pages: &'a Pages,
    /// Opens Claude in Chrome's options page once more, in the running browser.
    pub open: &'a mut dyn FnMut() -> bool,
    /// Has it loaded again where it is.
    pub reload: &'a mut dyn FnMut(),
    pub on_stage: &'a mut dyn FnMut(&str),
    /// Asked at each look at the consent.
    pub word: &'a dyn Fn() -> Word,
}

/// Its page is open, and in no window that shows.
pub(crate) const UNSEEN: &str = "Claude in Chrome's options are not visible";
/// Said when it did not follow claude.ai, and may not be signed out for it.
pub(crate) const LEFT: &str = "Claude in Chrome did not follow claude.ai by itself";
/// Its page names nobody where it should: it may be on the right account.
pub(crate) const UNNAMED: &str = "Claude in Chrome's options do not say whom it is signed in with";

/// Said right before Log out is pressed: from here on, only its page says where Claude in Chrome is.
pub const SIGNING_OUT: &str = "signing_out";
/// Said once Claude in Chrome is signed out, by these steps or by itself.
pub const SIGNED_OUT: &str = "signed_out";
/// Said once claude.ai waits for the person themselves, on its consent page.
pub const CHECKING: &str = "check";
/// They did not answer it.
pub(crate) const CHECK: &str = "claude.ai asks for a check that a person is there";
/// How long they are given (seconds), and how long at most the Connector follows them.
const CHECK_S: f64 = 300.0;
const FOLLOWED_S: f64 = 2000.0;
/// How long a press of the consent is given before another (seconds). claude.ai first looks whether a person is there, most
/// times by itself: that takes seconds, or tens of them on a busy computer, and each press starts it over.
const TAKEN_S: f64 = 40.0;
/// The same when the page shows nothing new since: that press may be lost.
const LOST_S: f64 = 12.0;
/// The same for the Connector's: the next one is its own too, if it makes one.
const THEIRS_S: f64 = TAKEN_S + 5.0;
const REFUSED: &str = "claude.ai's consent was not accepted";

/// The presses of one consent page.
#[derive(Default)]
struct Presses {
    made: u32,
    last: Option<f64>,
    /// What the page said before the first of them.
    before: Option<String>,
    /// The Connector has pressed it too: one more, here, is the last.
    theirs: bool,
}

impl Presses {
    /// Whether the page, which says `text`, may be pressed now. An error once the last press had its time.
    fn may(&self, now: f64, text: &str) -> Result<bool, String> {
        let Some(last) = self.last else {
            return Ok(true);
        };
        let taken = self.before.as_deref() != Some(text);
        let most = match (self.theirs, taken) {
            (true, _) => 1,
            (_, true) => 2,
            _ => 3,
        };
        let over = self.made >= most;
        let time = match (self.theirs, taken) {
            _ if over => TAKEN_S,
            (true, _) => THEIRS_S,
            (_, true) => TAKEN_S,
            _ => LOST_S,
        };
        if now - last < time {
            Ok(false)
        } else if over {
            Err(REFUSED.into())
        } else {
            Ok(true)
        }
    }

    /// Whether the last one still has its time.
    fn answering(&self, now: f64) -> bool {
        self.last.is_some_and(|t| now - t < THEIRS_S)
    }

    fn ours(&mut self, now: f64, text: String) {
        self.made += 1;
        self.last = Some(now);
        self.before.get_or_insert(text);
    }

    /// The Connector's last one was at `at`.
    fn theirs(&mut self, at: f64) {
        self.theirs = true;
        self.last = Some(self.last.map_or(at, |t| t.max(at)));
    }
}

impl<D: Desktop> Flow<'_, D> {
    fn wait<T>(&mut self, secs: f64, mut f: impl FnMut(&mut Self) -> Option<T>) -> Option<T> {
        let end = self.d.now() + secs;
        loop {
            if let Some(v) = f(self) {
                return Some(v);
            }
            if self.d.now() >= end || self.d.broken().is_some() {
                return None;
            }
            self.d.sleep(0.5);
        }
    }

    fn docs(&mut self, pred: fn(&Pages, &str) -> bool) -> Vec<D::Node> {
        let pages = self.pages;
        self.d
            .documents()
            .into_iter()
            .filter(|(_, u)| pred(pages, u))
            .map(|(d, _)| d)
            .collect()
    }

    /// A control among `labels` in a page matching `pred`.
    fn find(
        &mut self,
        pred: fn(&Pages, &str) -> bool,
        kinds: &[Kind],
        labels: &[&str],
    ) -> Option<D::Node> {
        for doc in self.docs(pred) {
            if let Some(n) = named(&self.d.page(&doc), kinds, labels) {
                return Some(n);
            }
        }
        None
    }

    /// None: not loaded, or on its way from an account to another.
    fn options(&mut self, email: &str) -> Option<Options<D::Node>> {
        for doc in self.docs(Pages::is_options) {
            let p = self.d.page(&doc);
            if let Some(b) = named(&p, &[Kind::Button], SIGNIN) {
                return Some(Options::Out(b, None));
            }
            let who = names(&p.text, email);
            if let Some(b) = named(&p, &[Kind::Button], LOGOUT) {
                return Some(Options::In(b, who, false));
            }
            if let Some(b) = named(&p, &[Kind::MenuItem], LOGOUT) {
                return Some(Options::In(b, who, true));
            }
            let menus: Vec<_> = p
                .controls
                .iter()
                .filter(|c| c.kind == Kind::MenuButton)
                .map(|c| c.node.clone())
                .collect();
            if !menus.is_empty() {
                return Some(Options::Menus(menus));
            }
            if [SITE_SIGNIN, SITE_OPEN]
                .iter()
                .any(|l| named(&p, &[Kind::Button], l).is_some())
            {
                return Some(Options::Site);
            }
            if let Some(b) = named(&p, &[Kind::Button], CONTINUE) {
                return Some(Options::Out(b, Some(who)));
            }
        }
        None
    }

    /// Whom it is signed in with. The account's menu is open for as long as it takes to read it.
    fn who(&mut self, email: &str) -> Option<Who> {
        let menu = matches!(
            self.options(email)?,
            Options::Menus(_) | Options::In(_, _, true)
        );
        let who = self.whom(email);
        if menu {
            self.shut(email);
        }
        who
    }

    /// Its page is loaded again, which closes the account's menu. The window opened for the move may have the
    /// keyboard: in that menu, or on the button that closed it, a line somebody types ends on « Log out » (seen
    /// with 1.0.121). A page that has just loaded takes nothing.
    fn shut(&mut self, email: &str) {
        (self.reload)();
        let open = |f: &mut Self| matches!(f.options(email), Some(Options::In(_, _, true)));
        self.wait(5.0, |f| (!open(f)).then_some(()));
        self.wait(10.0, |f| f.options(email).map(|_| ()));
    }

    /// Whom it is signed in with. The address shows in the account's menu only: it is opened for that, and
    /// stays open. It ends the sidebar, before the settings: the first menu that shows a Log out item. None
    /// too when no menu opens, or names nobody: nothing can be read there, nor pressed.
    fn whom(&mut self, email: &str) -> Option<Who> {
        let menus = match self.options(email)? {
            Options::Out(..) | Options::Site => return Some(Who::Out),
            Options::In(..) => return self.named(email),
            Options::Menus(menus) => menus,
        };
        for m in menus.iter().take(3) {
            for _ in 0..2 {
                self.d.press(m);
                let open =
                    |f: &mut Self| matches!(f.options(email)?, Options::In(..)).then_some(());
                if self.wait(2.5, open).is_some() {
                    return self.named(email);
                }
            }
        }
        None
    }

    /// Whom the page names beside its Log out: the address may come a moment after it.
    fn named(&mut self, email: &str) -> Option<Who> {
        let mut last = None;
        let named = self.wait(4.0, |f| {
            last = Some(match f.options(email)? {
                Options::In(_, Named::Nobody, false) => Who::Unnamed,
                Options::In(_, Named::Nobody, true) => return None,
                Options::In(_, n, _) => return Some(n.into()),
                // It moved on.
                Options::Out(..) | Options::Site => return Some(Who::Out),
                Options::Menus(_) => return None,
            });
            None
        });
        named.or(last)
    }

    /// What was not found is not what went wrong when the browser or its helper is gone.
    fn said(&self, r: Result<How, String>) -> Result<How, String> {
        r.map_err(|e| self.d.broken().unwrap_or(e))
    }

    /// Wait until Claude in Chrome's options page, opened for the move, is in view. Nothing is pressed.
    pub(crate) fn shown(&mut self) -> Result<(), String> {
        // A browser just started takes a moment to show its windows.
        if self.wait(15.0, |f| f.d.browsers().then_some(())).is_none() {
            return Err(self.d.broken().unwrap_or_else(|| NO_WINDOW.into()));
        }
        let shown = |f: &mut Self| (!f.docs(Pages::is_options).is_empty()).then_some(());
        self.wait(20.0, shown)
            .ok_or_else(|| self.d.broken().unwrap_or_else(|| UNSEEN.into()))
    }

    /// Whom Claude in Chrome is signed in with, before anything is touched.
    pub(crate) fn look(&mut self, email: &str) -> Result<Who, String> {
        let email = email.to_lowercase();
        if let Some(who) = self.wait(15.0, |f| f.who(&email)) {
            return Ok(who);
        }
        let docs = self.docs(Pages::is_options);
        let shows = docs.iter().any(|d| !self.d.page(d).controls.is_empty());
        let e = if shows {
            "Claude in Chrome's options do not show a page that is known"
        } else {
            "Claude in Chrome's options did not load"
        };
        Err(self.d.broken().unwrap_or_else(|| e.into()))
    }

    /// claude.ai has just gone to the account: Claude in Chrome goes there too, by itself or signed out and
    /// in again. `may`: whether it may be signed out, asked right before.
    pub(crate) fn resign(
        &mut self,
        email: &str,
        plan: &Plan,
        may: &dyn Fn() -> bool,
    ) -> Result<How, String> {
        let email = email.to_lowercase();
        let r = self.resigns(&email, plan, may);
        let there = self.d.broken().is_none();
        if there && matches!(self.options(&email), Some(Options::In(_, _, true))) {
            (self.reload)();
        }
        self.said(r)
    }

    fn resigns(&mut self, email: &str, plan: &Plan, may: &dyn Fn() -> bool) -> Result<How, String> {
        let start = self.d.now();
        // Its menu is read once, then each time its page has changed.
        let mut changed = true;
        loop {
            match self.options(email) {
                Some(Options::In(_, Named::Mine, _)) => return Ok(How::Followed),
                Some(Options::Menus(_)) if changed => {
                    changed = false;
                    if self.who(email) == Some(Who::Target) {
                        return Ok(How::Followed);
                    }
                }
                Some(Options::In(..) | Options::Menus(_)) => {}
                // Signed out: it moves.
                Some(Options::Out(..) | Options::Site) => break,
                // Between two accounts, or not loaded.
                None => changed = true,
            }
            if self.d.now() - start >= plan.follow || self.d.broken().is_some() {
                break;
            }
            self.d.sleep(0.5);
        }
        let end = self.d.now() + 60.0;
        let (mut out, mut presses, mut nameless) = (false, 0, None::<f64>);
        let (sign_in, asked) = loop {
            // Read again before each press: it may have followed more slowly than that, its page showing nobody
            // meanwhile.
            match self.options(email) {
                Some(Options::In(_, Named::Mine, _)) => return Ok(How::Followed),
                Some(Options::In(_, Named::Nobody, true)) => {
                    let now = self.d.now();
                    if presses == 0 && now - *nameless.get_or_insert(now) > 8.0 {
                        return Err(UNNAMED.into());
                    }
                }
                Some(Options::In(b, ..)) if presses < 3 => {
                    if !may() {
                        return Err(LEFT.into());
                    }
                    if presses == 0 {
                        (self.on_stage)(SIGNING_OUT);
                    }
                    presses += 1;
                    self.d.press(&b);
                    self.wait(8.0, |f| {
                        let now = f.options(email);
                        (!matches!(now, Some(Options::In(..) | Options::Menus(_)))).then_some(())
                    });
                    continue;
                }
                Some(Options::Menus(_)) if presses < 3 => {
                    if self.whom(email) == Some(Who::Target) {
                        return Ok(How::Followed);
                    }
                }
                Some(o @ (Options::Out(..) | Options::Site)) => {
                    if !out {
                        out = true;
                        (self.on_stage)(SIGNED_OUT);
                    }
                    // « Continue as …? » is for the account itself: it may name the former one a moment longer.
                    if let Options::Out(b, asks @ (None | Some(Named::Mine))) = o {
                        break (b, asks.is_some());
                    }
                }
                _ => {}
            }
            if self.d.now() >= end || self.d.broken().is_some() {
                return Err(if out {
                    "Claude in Chrome did not offer to sign in"
                } else {
                    "Claude in Chrome did not sign out"
                }
                .into());
            }
            self.d.sleep(0.5);
        };
        // A page left open before is not the one this opens.
        let old: Vec<String> = (self.d.documents().into_iter().map(|(_, u)| u))
            .filter(|u| self.pages.is_consent(u) || self.pages.is_login(u))
            .collect();
        self.d.press(&sign_in);
        self.approve(email, &old, plan)?;
        Ok(if asked { How::Followed } else { How::SignedIn })
    }

    /// Its sign-in opens claude.ai's consent page in a tab, for the Connector to press; pressed here once
    /// it has named the account for `patience`. Over when the options page names the account. When claude.ai wants to
    /// see a person there, nothing is pressed any more: a press would start its check over.
    fn approve(&mut self, email: &str, old: &[String], plan: &Plan) -> Result<(), String> {
        let patience = plan.patience;
        let start = self.d.now();
        let (mut check, mut follows) = (None::<f64>, false);
        let (mut mine, mut wrong, mut pressed) = (None::<f64>, None::<f64>, None::<f64>);
        let (mut seen, mut presses, mut again) = (start, Presses::default(), false);
        let (mut opened, mut reopened) = (false, false);
        // The Connector presses it behind the page in view: it may never be seen here.
        let others = patience > 1.0;
        let (lost, over) = if others { (25.0, 70.0) } else { (15.0, 40.0) };
        loop {
            let now = self.d.now();
            let followed = match (self.word)() {
                Word::Nothing => false,
                Word::Pressed(ago) => {
                    presses.theirs(now - ago);
                    // It is there, behind the page in view maybe, where it has its time too.
                    opened = true;
                    if presses.answering(now) {
                        seen = now;
                    }
                    false
                }
                Word::Theirs => {
                    check.get_or_insert(now);
                    true
                }
                Word::Over(e) => return Err(e),
            };
            // The Connector is done with it: through, its account shows in a moment.
            if std::mem::replace(&mut follows, followed) && !followed {
                (check, seen) = (Some(now), now);
            }
            let docs = self.d.documents();
            let page = |pred: &dyn Fn(&str) -> bool| {
                let new = |u: &String| !old.contains(u) && pred(u);
                docs.iter().find(|(_, u)| new(u)).cloned()
            };
            let login =
                |u: &str| self.pages.is_login(u) && (u.contains("oauth") || now - start > 8.0);
            if let Some((doc, _)) = page(&|u| self.pages.is_consent(u)) {
                (opened, seen) = (true, now);
                let p = self.d.page(&doc);
                if check.is_none() && (plan.person || checks(&p)) {
                    check = Some(now);
                    (self.on_stage)(CHECKING);
                }
                // The page names the account a moment after its button shows.
                match named(&p, &[Kind::Button], APPROVE).map(|b| (b, names(&p.text, email))) {
                    Some((b, Named::Mine)) => {
                        wrong = None;
                        // It settles before it takes a press, and the first one may only focus the button.
                        let ready =
                            check.is_none() && now - *mine.get_or_insert(now) >= patience.max(1.0);
                        if ready && presses.may(now, &p.text)? {
                            presses.ours(now, p.text);
                            pressed = Some(now);
                            self.d.press(&b);
                        }
                    }
                    Some((_, who)) => {
                        let since = now - *wrong.get_or_insert(now);
                        if who == Named::Other && since > 10.0 {
                            return Err(format!(
                                "claude.ai is not signed in with {email} in this browser"
                            ));
                        }
                        // Theirs, it may be loaded again, or its window out of view.
                        if since > 25.0 && check.is_none() && !presses.answering(now) {
                            return Err(NOBODY.into());
                        }
                    }
                    None => {}
                }
            } else if let Some((_, u)) = page(&login) {
                return Err(self.pages.asks_to_sign_in(&u, email));
            } else {
                match self.who(email) {
                    Some(Who::Target | Who::Unnamed) => return Ok(()),
                    // Its menu does not open any more, and it is signed in.
                    None if matches!(
                        self.options(email),
                        Some(Options::Menus(_) | Options::In(..))
                    ) =>
                    {
                        return Ok(())
                    }
                    // Signed out for the consent: this is the account it has just signed in with.
                    Some(Who::Other) => {
                        return Err("Claude in Chrome was signed in with another account".into())
                    }
                    Some(Who::Out) if !opened && !again && now - start > lost => {
                        // The first press was lost.
                        again = true;
                        let labels = [SIGNIN, CONTINUE].concat();
                        if let Some(b) = self.find(Pages::is_options, &[Kind::Button], &labels) {
                            self.d.press(&b);
                        }
                    }
                    // The page that follows the consent pressed here is in front of its own, and nobody closed
                    // it.
                    None if pressed.is_some_and(|t| now - t > 6.0)
                        && !reopened
                        && !docs.iter().any(|(_, u)| self.pages.is_options(u)) =>
                    {
                        reopened = true;
                        (self.open)();
                    }
                    _ => {}
                }
            }
            // They may look elsewhere for a while: the Connector knows whether their page is still there.
            let most = if presses.last.is_some() { 160.0 } else { 120.0 };
            let (over, end) = match check {
                None => (over, start + most),
                Some(since) if followed => (f64::INFINITY, since + FOLLOWED_S),
                Some(since) => (over, since + CHECK_S),
            };
            if now - seen > over || now > end || self.d.broken().is_some() {
                return Err(if check.is_some() {
                    CHECK
                } else if opened {
                    "the sign-in did not finish"
                } else {
                    "claude.ai's sign-in page did not open"
                }
                .into());
            }
            self.d.sleep(0.5);
        }
    }
}

const NO_WINDOW: &str = "no Chrome window is on the accessibility tree";

/// A system whose accessibility is not read here.
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub(crate) enum Nothing {}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
impl Desktop for Nothing {
    type Node = ();
    fn browsers(&mut self) -> bool {
        false
    }
    fn documents(&mut self) -> Vec<((), String)> {
        vec![]
    }
    fn page(&mut self, _: &()) -> Page<()> {
        Page::default()
    }
    fn press(&mut self, _: &()) -> bool {
        false
    }
}

/// Whom a page names, by the whole addresses it shows (`anne-bob@x.io` is not `bob@x.io`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Named {
    Mine,
    Other,
    /// No address: the page is not there yet, or is not kept up to date while its window is out of
    /// view. That says nothing of the account.
    Nobody,
}

impl From<Named> for Who {
    fn from(n: Named) -> Who {
        match n {
            Named::Mine => Who::Target,
            Named::Other => Who::Other,
            Named::Nobody => Who::Unnamed,
        }
    }
}

pub(crate) fn names(text: &str, email: &str) -> Named {
    let (text, email) = (text.to_lowercase(), email.to_lowercase());
    let part = |c: char| c.is_ascii_alphanumeric() || "._%+-'@".contains(c);
    if !email.chars().all(part) && text.contains(&email) {
        return Named::Mine;
    }
    let mut other = false;
    for word in text.split(|c| !part(c)) {
        let word = word.trim_matches(['.', '-', '\'']);
        if word == email {
            return Named::Mine;
        }
        other |= word
            .split_once('@')
            .is_some_and(|(who, at)| !who.is_empty() && at.contains('.'));
    }
    if other {
        Named::Other
    } else {
        Named::Nobody
    }
}

/// What is said when the page never named anyone.
pub(crate) const NOBODY: &str = "claude.ai's page did not name its account";

impl<D: Desktop> Flow<'_, D> {
    /// Claude Code's sign-in renewal: press **Authorize** on its consent page (opened by Claude
    /// Bascule) only when the page names `email`. claude.ai's sign-in page in its place means the
    /// account's saved session expired: that is reported at once, as only the user can sign in.
    pub(crate) fn authorize(&mut self, email: &str) -> Result<(), String> {
        let email = email.to_lowercase();
        if self.wait(15.0, |f| f.d.browsers().then_some(())).is_none() {
            return Err(self.d.broken().unwrap_or_else(|| NO_WINDOW.into()));
        }
        let start = self.d.now();
        let mut wrong_since: Option<f64> = None;
        loop {
            let now = self.d.now();
            if now - start >= 40.0 || self.d.broken().is_some() {
                let e = "Claude Code's sign-in page did not open";
                return Err(self.d.broken().unwrap_or_else(|| e.into()));
            }
            let docs = self.d.documents();
            let consent = docs
                .iter()
                .find(|(_, u)| self.pages.is_code_consent(u))
                .map(|(d, _)| d.clone());
            if let Some(consent) = consent {
                let p = self.d.page(&consent);
                if checks(&p) {
                    return Err(CHECK.into());
                }
                if named(&p, &[Kind::Button], APPROVE).is_some() {
                    let who = names(&p.text, &email);
                    if who == Named::Mine {
                        break;
                    }
                    let since = *wrong_since.get_or_insert(now);
                    if who == Named::Other && now - since > 10.0 {
                        return Err(format!(
                            "claude.ai is not signed in with {email} in this browser"
                        ));
                    }
                    if now - since > 25.0 {
                        return Err(NOBODY.into());
                    }
                }
            } else if let Some((_, u)) = docs.iter().find(|(_, u)| {
                self.pages.is_reauth(u)
                    || self.pages.is_login(u) && (u.contains("oauth") || now - start > 8.0)
            }) {
                return Err(self.pages.asks_to_sign_in(u, &email));
            }
            self.d.sleep(0.5);
        }
        self.d.sleep(1.0);
        let mut presses = Presses::default();
        loop {
            let mut ours = None;
            for doc in self.docs(Pages::is_code_consent) {
                let p = self.d.page(&doc);
                // It is theirs to answer: they are asked to sign in, and it shows in front of them then.
                if checks(&p) {
                    return Err(CHECK.into());
                }
                if let Some(b) = named(&p, &[Kind::Button], APPROVE) {
                    ours = Some((b, p.text));
                    break;
                }
            }
            let Some((b, text)) = ours else { return Ok(()) };
            let now = self.d.now();
            if presses.may(now, &text)? {
                // Right before each press, it names the account, whole.
                match names(&text, &email) {
                    Named::Mine => {}
                    Named::Nobody => return Err(NOBODY.into()),
                    Named::Other => {
                        return Err(format!(
                            "claude.ai is not signed in with {email} in this browser"
                        ))
                    }
                }
                presses.ours(now, text);
                self.d.press(&b);
            }
            self.d.sleep(0.5);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cic::{cause, Cause};

    /// A browser with Claude in Chrome and claude.ai, as a state machine on a virtual clock.
    #[derive(Default)]
    struct Fake {
        t: f64,
        /// Claude in Chrome's account (None: signed out), and how its options page shows it: behind the
        /// account's menu (`menu`, since 1.0.110), with its address (unless `nameless`).
        cic: Option<String>,
        menu: bool,
        menu_open: bool,
        nameless: bool,
        /// claude.ai's account in this browser (None: signed out).
        claude: Option<String>,
        /// Claude in Chrome follows claude.ai by itself: the accounts it was on before. Then: when it is
        /// there, or the account it asks about.
        follows: Option<Vec<&'static str>>,
        arrives: Option<f64>,
        asks: Option<String>,
        /// The options page is open. Its window is out of view: its address shows, nothing in it does. No
        /// press opens its menus, or it takes a second one.
        options: bool,
        blank: bool,
        shut: bool,
        stiff: bool,
        /// Signed out, it shows this button in place of its Log in.
        instead: Option<&'static str>,
        /// It does not open. The page that follows the consent stays in front of it, until it is opened again.
        stuck: bool,
        stays: bool,
        behind: bool,
        /// The consent page Log in opened, when its account shows, and what is shown in its place.
        consent: Option<f64>,
        too_old: bool,
        silent: bool,
        /// Pages left open before, each in a window of its own.
        old: Vec<String>,
        /// Every page is seen, each in a window of its own, or only the one in front.
        all: bool,
        /// The Connector presses the consent this long after the page named the account.
        connector: Option<f64>,
        /// claude.ai answers a press of a consent with a check that a person is there (since when it shows). They
        /// answer it, or press the consent themselves without one, once it has been in front of them for this long.
        captcha: bool,
        checked: Option<f64>,
        person: Option<f64>,
        /// Before it lets anybody in, claude.ai looks for this long whether a person is there, by itself: each press
        /// starts that over. Its page says so meanwhile, or not. Until when it looks.
        looks: Option<f64>,
        mute: bool,
        looking: Option<f64>,
        /// Meanwhile, its page names nobody. Until this time, it is behind Claude in Chrome's own.
        hides: bool,
        in_front: f64,
        /// The first press of Log in is lost.
        lost: bool,
        /// The helper ends at this time.
        ends: Option<f64>,
        /// Claude Code's consent page, opened for a renewal; its account shows from `consent_at` on.
        code_tab: bool,
        consent_at: f64,
        opened: std::rc::Rc<std::cell::Cell<u32>>,
        /// When the Connector presses the consent, and the time, for what it says.
        theirs: &'static [f64],
        clock: std::rc::Rc<std::cell::Cell<f64>>,
        /// The options page is loaded again, and shows once more at that time. For how long the account's menu was
        /// open.
        reload: std::rc::Rc<std::cell::Cell<bool>>,
        loads: f64,
        exposed: f64,
        approved: Vec<String>,
        code_approved: Vec<String>,
        presses: Vec<String>,
    }

    /// Claude in Chrome (1.0.110 and later) on alice, claude.ai on bob, the Connector there.
    fn alice() -> Fake {
        Fake {
            cic: Some("alice@x.io".into()),
            menu: true,
            claude: Some("bob@x.io".into()),
            connector: Some(1.0),
            ..Fake::default()
        }
    }

    const CONSENT: &str =
        "https://claude.ai/oauth/authorize?client_id=dae2cad8-15c5-43d2-9046-fcaecc135fa4";

    impl Fake {
        fn approve(&mut self) {
            self.approved.extend(self.claude.clone());
            self.cic = self.claude.clone();
            (self.consent, self.asks) = (None, None);
        }

        /// A press of the consent, by whoever is not a person.
        fn pressed(&mut self) {
            if self.captcha {
                self.checked = Some(self.t);
            } else if let Some(s) = self.looks {
                self.looking = Some(self.t + s);
            } else {
                self.let_in();
            }
        }

        fn let_in(&mut self) {
            if self.code_tab {
                self.code_approved.extend(self.claude.clone());
                self.code_tab = false;
            } else {
                self.approve();
            }
        }
    }

    impl Desktop for Fake {
        type Node = String;
        fn browsers(&mut self) -> bool {
            self.broken().is_none()
        }
        fn documents(&mut self) -> Vec<(String, String)> {
            let page = |n: &str, u: String| (n.to_string(), u);
            let mut out: Vec<_> = (self.old.iter().enumerate())
                .map(|(i, u)| page(&format!("old{i}"), u.clone()))
                .collect();
            let options = self.options && !(self.behind && self.opened.get() == 0);
            let consent = self.consent.is_some() && self.t >= self.in_front;
            if options && (self.all || !consent) {
                out.push(page(
                    "options",
                    Pages::default().options + "?claude-bascule=1",
                ));
            }
            if consent {
                out.push(match (&self.claude, self.too_old) {
                    (Some(_), false) => page("consent", format!("{CONSENT}&state=new")),
                    (_, old) => page("login", format!("https://claude.ai/login?{}returnTo=%2Foauth%2Fauthorize%3Fclient_id%3D{CIC_CLIENT}", if old { "reauth=1&" } else { "" })),
                });
            }
            if self.code_tab {
                out.push(match (&self.claude, self.too_old) {
                    (Some(_), false) => page("code", format!("https://claude.ai/oauth/authorize?code=true&client_id={CC_CLIENT}&state=s")),
                    (_, old) => page("login", format!("https://claude.ai/login?{}returnTo=%2Foauth%2Fauthorize", if old { "reauth=1&" } else { "" })),
                });
            }
            out
        }
        fn page(&mut self, doc: &String) -> Page<String> {
            let c = |n: &str, kind, name: &str| Control {
                node: n.to_string(),
                kind,
                name: name.to_string(),
            };
            let show = |controls, text: &str| Page {
                controls,
                text: text.to_lowercase(),
            };
            let button = |n: &str, name: &str| vec![c(n, Kind::Button, name)];
            let who = |from: f64| {
                let silent = self.silent || self.hides && self.looking.is_some();
                let named = self.claude.clone().filter(|_| self.t >= from && !silent);
                format!("Logged in as {}", named.unwrap_or_default())
            };
            match doc.as_str() {
                "options" if self.blank || self.arrives.is_some() || self.t < self.loads => {
                    Page::default()
                }
                "options" => match (&self.asks, &self.cic) {
                    (Some(a), _) => {
                        show(button("continue", "Continue"), &format!("Continue as {a}?"))
                    }
                    (_, None) => show(button("login", self.instead.unwrap_or("Log in")), ""),
                    (_, Some(e)) if !self.menu => {
                        let text = if self.nameless { "" } else { e };
                        show(button("logout", "Log out"), text)
                    }
                    (_, Some(e)) => {
                        let mut controls = vec![
                            c("nav", Kind::Button, "Permissions"),
                            c("account", Kind::MenuButton, "Sam Example"),
                            c("site-menu", Kind::MenuButton, "More"),
                        ];
                        let mut text = "Sam Example".to_string();
                        if self.menu_open {
                            controls.push(c("logout-item", Kind::MenuItem, "Log out"));
                            if !self.nameless {
                                text = format!("{text}\n{e}");
                            }
                        }
                        show(controls, &text)
                    }
                },
                "consent" | "code" => {
                    let code = doc == "code";
                    let mut controls = button(
                        if code { "code-authorize" } else { "authorize" },
                        "Authorize",
                    );
                    if self.checked.is_some() {
                        controls.push(c("skip", Kind::Button, "Skip Challenge"));
                        let more = "About hCaptcha & Accessibility Options";
                        controls.push(c("more", Kind::MenuButton, more));
                    }
                    let from = if code {
                        self.consent_at
                    } else {
                        self.consent.unwrap_or(0.0)
                    };
                    let looks = self.looking.is_some() && !self.mute;
                    let says = if looks { "\nAuthorizing…" } else { "" };
                    show(controls, &(who(from) + says))
                }
                d if d.starts_with("old") => {
                    show(button(d, "Authorize"), "Logged in as carol@x.io")
                }
                _ => Page::default(),
            }
        }
        fn press(&mut self, node: &String) -> bool {
            self.presses.push(node.clone());
            match node.as_str() {
                "logout" | "logout-item" => (self.cic, self.menu_open) = (None, false),
                "account" if self.shut || std::mem::take(&mut self.stiff) => {}
                "account" => self.menu_open = !self.menu_open,
                "login" if std::mem::take(&mut self.lost) => {}
                "login" | "continue" => self.consent = Some(self.t + 1.0),
                "authorize" => {
                    self.pressed();
                    self.behind = self.stays;
                }
                "code-authorize" => self.pressed(),
                _ => {}
            }
            true
        }
        fn now(&self) -> f64 {
            self.t
        }
        fn sleep(&mut self, secs: f64) {
            self.t += secs;
            self.clock.set(self.t);
            if self.theirs.first().is_some_and(|t| self.t >= *t) {
                self.theirs = &self.theirs[1..];
                self.pressed();
            }
            if self.menu_open {
                self.exposed += secs;
            }
            if self.reload.take() {
                (self.menu_open, self.loads) = (false, self.t + 0.8);
            }
            if self.arrives.is_some_and(|at| self.t >= at) {
                (self.arrives, self.cic) = (None, self.claude.clone());
            }
            if self.looking.is_some_and(|at| self.t >= at) {
                self.looking = None;
                self.let_in();
            }
            if let (Some(known), true) = (&self.follows, self.cic != self.claude && self.t > 1.0) {
                let who = self.claude.clone().unwrap_or_default();
                if self.arrives.is_none() && self.asks.is_none() {
                    self.menu_open = false;
                    if known.contains(&who.as_str()) {
                        self.arrives = Some(self.t + 2.0);
                    } else {
                        self.asks = Some(who);
                    }
                }
            }
            if let (Some(shown), Some(after)) = (self.consent, self.connector) {
                let right = self.claude.as_deref() == Some("bob@x.io") && !self.too_old;
                let first = self.checked.is_none();
                if self.t >= shown + after && right && !self.silent && first {
                    self.pressed();
                }
            }
            let since = self.checked.or(self.consent.filter(|_| !self.captcha));
            if let (Some(at), Some(after)) = (since, self.person) {
                if self.t >= at + after {
                    self.checked = None;
                    self.approve();
                }
            }
        }
        fn broken(&self) -> Option<String> {
            let gone = self.ends.is_some_and(|t| self.t >= t);
            gone.then(|| "no answer from the accessibility helper".into())
        }
    }

    const PLAN: Plan = Plan {
        follow: 6.0,
        patience: 8.0,
        person: false,
    };

    /// The steps of a flow on `f`, and the stages it said.
    fn steps<T>(f: &mut Fake, run: impl FnOnce(&mut Flow<Fake>) -> T) -> (T, Vec<String>) {
        told(f, &|| Word::Nothing, run)
    }

    fn told<T>(
        f: &mut Fake,
        word: &dyn Fn() -> Word,
        run: impl FnOnce(&mut Flow<Fake>) -> T,
    ) -> (T, Vec<String>) {
        let pages = Pages {
            options: Pages::default().options + "?claude-bascule=1",
            ..Pages::default()
        };
        let mut stages = vec![];
        let (opened, reload) = (f.opened.clone(), f.reload.clone());
        f.options |= !f.stuck;
        let r = run(&mut Flow {
            d: f,
            pages: &pages,
            open: &mut || {
                opened.set(opened.get() + 1);
                true
            },
            reload: &mut || reload.set(true),
            on_stage: &mut |s: &str| stages.push(s.to_string()),
            word,
        });
        (r, stages)
    }

    fn moved(f: &mut Fake) -> (Result<How, String>, Vec<String>) {
        steps(f, |s| s.resign("Bob@x.io", &PLAN, &|| true))
    }

    fn look(f: &mut Fake) -> Result<Who, String> {
        steps(f, |s| s.shown().and_then(|_| s.look("bob@x.io"))).0
    }

    #[test]
    fn moves_through_the_account_menu() {
        let mut f = alice();
        assert_eq!(look(&mut f), Ok(Who::Other));
        let said = vec![SIGNING_OUT.into(), SIGNED_OUT.into()];
        assert_eq!(moved(&mut f), (Ok(How::SignedIn), said));
        assert_eq!(f.cic.as_deref(), Some("bob@x.io"));
        assert_eq!(f.approved, ["bob@x.io"]);
        // The account's menu and not the other one; the consent was the Connector's to press.
        let read = ["account"; 2].map(String::from).to_vec();
        let pressed = ["account", "logout-item", "login", "account"].map(String::from);
        assert_eq!(f.presses, [read, pressed.to_vec()].concat());
    }

    /// The window opened for the move may have the keyboard, and « Log out » is in that menu.
    #[test]
    fn the_account_s_menu_is_open_only_while_it_is_read() {
        let mut f = alice();
        look(&mut f).unwrap();
        f.sleep(1.0);
        assert!(!f.menu_open && f.exposed <= 1.0, "{}", f.exposed);
        // Read twice more, then once to press Log out.
        moved(&mut f).0.unwrap();
        f.sleep(1.0);
        assert!(!f.menu_open && f.exposed <= 4.0, "{}", f.exposed);
        // It may not be signed out, or names nobody.
        let left = |f: &mut Fake| steps(f, |s| s.resign("bob@x.io", &PLAN, &|| false)).0;
        let mut f = alice();
        assert_eq!(left(&mut f), Err(LEFT.into()));
        f.sleep(1.0);
        assert!(!f.menu_open && f.exposed <= 3.0, "{}", f.exposed);
        let mut f = Fake {
            nameless: true,
            ..alice()
        };
        assert_eq!(left(&mut f), Err(UNNAMED.into()));
        f.sleep(1.0);
        assert!(!f.menu_open && f.exposed < 20.0, "{}", f.exposed);
    }

    #[test]
    fn moves_with_a_log_out_button_and_presses_the_consent_nobody_else_does() {
        let mut f = Fake {
            menu: false,
            connector: None,
            ..alice()
        };
        assert_eq!(look(&mut f), Ok(Who::Other));
        assert_eq!(moved(&mut f).0, Ok(How::SignedIn));
        assert_eq!(f.presses, ["logout", "login", "authorize"]);
        assert!(
            f.t > PLAN.follow + PLAN.patience,
            "it was left to the Connector first"
        );
    }

    #[test]
    fn whom_it_is_signed_in_with_is_read_and_not_guessed() {
        let on = |cic: Option<&str>, menu: bool| {
            let mut f = Fake {
                cic: cic.map(str::to_string),
                menu,
                ..alice()
            };
            let who = look(&mut f);
            assert!(
                !f.presses.iter().any(|p| p.starts_with("log")),
                "{:?}",
                f.presses
            );
            who
        };
        for menu in [true, false] {
            assert_eq!(on(Some("bob@x.io"), menu), Ok(Who::Target));
            assert_eq!(on(Some("alice@x.io"), menu), Ok(Who::Other));
            // An address that ends like it is another account.
            assert_eq!(on(Some("anne-bob@x.io"), menu), Ok(Who::Other));
        }
        assert_eq!(on(None, true), Ok(Who::Out));
        // Up to 1.0.109 its page names nobody, which is no reason to leave it. Since, one that names nobody may be
        // on the right account: nothing is pressed.
        let nameless = |menu: bool| Fake {
            nameless: true,
            menu,
            ..alice()
        };
        assert_eq!(look(&mut nameless(false)), Ok(Who::Unnamed));
        assert_eq!(moved(&mut nameless(false)).0, Ok(How::SignedIn));
        assert!(look(&mut nameless(true)).is_err());
        let mut f = nameless(true);
        assert_eq!(moved(&mut f).0, Err(UNNAMED.into()));
        assert!(!f.presses.iter().any(|p| p.starts_with("log")));
        // Its menu needs a second press; one that never opens says nothing, and lets nothing be pressed.
        let mut f = Fake {
            stiff: true,
            ..alice()
        };
        assert_eq!(look(&mut f), Ok(Who::Other));
        let mut f = Fake {
            shut: true,
            ..alice()
        };
        let e = look(&mut f).unwrap_err();
        assert!(e.ends_with("a page that is known"), "{e}");
    }

    #[test]
    fn it_follows_claude_ai_by_itself_and_is_not_signed_out() {
        let mut f = Fake {
            follows: Some(vec!["alice@x.io", "bob@x.io"]),
            ..alice()
        };
        assert_eq!(moved(&mut f), (Ok(How::Followed), vec![]));
        assert_eq!(f.cic.as_deref(), Some("bob@x.io"));
        assert!(
            !f.presses.contains(&"logout-item".into()),
            "{:?}",
            f.presses
        );
        assert!(f.approved.is_empty());
    }

    #[test]
    fn it_asks_whether_to_go_on_as_an_account_it_was_never_on() {
        let mut f = Fake {
            follows: Some(vec!["alice@x.io"]),
            ..alice()
        };
        let (r, stages) = moved(&mut f);
        assert_eq!((r, stages), (Ok(How::Followed), vec![SIGNED_OUT.into()]));
        assert!(
            f.presses.contains(&"continue".into()) && !f.presses.contains(&"logout-item".into())
        );
        // It asks about another account: that is not ours to answer.
        let mut f = Fake {
            asks: Some("carol@x.io".into()),
            ..alice()
        };
        let e = moved(&mut f).0.unwrap_err();
        assert_eq!(e, "Claude in Chrome did not offer to sign in");
        assert!(f.presses.is_empty() && f.approved.is_empty());
    }

    #[test]
    fn another_account_is_never_approved() {
        // The page names carol, or an address that ends like the target's.
        for who in ["carol@x.io", "anne-bob@x.io"] {
            for connector in [None, Some(1.0)] {
                let mut f = Fake {
                    claude: Some(who.into()),
                    connector,
                    ..alice()
                };
                let e = moved(&mut f).0.unwrap_err();
                assert!(e.contains("not signed in with bob@x.io"), "{e}");
                assert!(f.approved.is_empty() && !f.presses.contains(&"authorize".into()));
            }
        }
    }

    #[test]
    fn a_consent_that_names_nobody_does_not_ask_the_user_to_sign_in() {
        // Its window is out of view: the button shows, the address never does.
        let mut f = Fake {
            silent: true,
            ..alice()
        };
        let e = moved(&mut f).0.unwrap_err();
        assert_eq!(e, NOBODY);
        assert!(!cause(&e).needs_user());
        let mut f = Fake {
            silent: true,
            code_tab: true,
            ..alice()
        };
        let e = authorize(&mut f, "bob@x.io").unwrap_err();
        assert_eq!(e, NOBODY);
        assert!(f.presses.is_empty());
    }

    /// A captcha, once its consent was pressed by the Connector or here.
    #[test]
    fn a_check_that_a_person_is_there_is_left_to_them() {
        let ours = |f: &Fake| f.presses.iter().filter(|p| *p == "authorize").count();
        let said = [SIGNING_OUT, SIGNED_OUT, CHECKING];
        for (connector, presses) in [(Some(1.0), 0), (None, 1)] {
            let met = || Fake {
                captcha: true,
                connector,
                ..alice()
            };
            // They answer it minutes later: it goes on from there.
            let mut f = Fake {
                person: Some(200.0),
                ..met()
            };
            let (r, stages) = moved(&mut f);
            assert_eq!(
                (r, &stages[..]),
                (Ok(How::SignedIn), &said.map(String::from)[..])
            );
            assert_eq!(f.cic.as_deref(), Some("bob@x.io"));
            assert_eq!(ours(&f), presses, "a press would start it over");
            // Nobody is there.
            let mut f = met();
            let (r, stages) = moved(&mut f);
            let e = r.unwrap_err();
            assert_eq!((e.as_str(), stages.len()), (CHECK, 3));
            assert!(cause(&e) == Cause::Check && cause(&e).needs_user());
            assert_eq!(ours(&f), presses);
            assert!((300.0..340.0).contains(&f.t), "{}", f.t);
        }
    }

    /// claude.ai looks whether a person is there, and each press starts that over: one press has the time it takes.
    #[test]
    fn a_press_has_the_time_claude_ai_takes() {
        let ours = |f: &Fake| {
            (f.presses.iter())
                .filter(|p| p.ends_with("authorize"))
                .count()
        };
        // (how long it looks, whether its page is silent about it, the presses it then takes)
        for (looks, mute, presses) in [
            (9.0, false, 1),
            (9.0, true, 1),
            (35.0, false, 1),
            (35.0, true, 3),
        ] {
            let slow = || Fake {
                connector: None,
                looks: Some(looks),
                mute,
                ..alice()
            };
            let mut f = slow();
            assert_eq!(moved(&mut f).0, Ok(How::SignedIn), "{looks} {mute}");
            assert_eq!((ours(&f), f.approved.len()), (presses, 1));
            let mut f = Fake {
                code_tab: true,
                ..slow()
            };
            assert_eq!(authorize(&mut f, "bob@x.io"), Ok(()), "{looks} {mute}");
            assert_eq!((ours(&f), f.code_approved.len()), (presses, 1));
        }
        // It never answers: that is said once the last press had its time.
        for (mute, presses, over) in [(false, 2, 90.0..105.0), (true, 3, 75.0..90.0)] {
            let never = || Fake {
                connector: None,
                looks: Some(f64::INFINITY),
                mute,
                ..alice()
            };
            let mut f = never();
            assert_eq!(moved(&mut f).0, Err(REFUSED.into()));
            assert_eq!(ours(&f), presses);
            assert!(over.contains(&f.t), "{}", f.t);
            let mut f = Fake {
                code_tab: true,
                ..never()
            };
            assert_eq!(authorize(&mut f, "bob@x.io"), Err(REFUSED.into()));
            assert_eq!(ours(&f), presses);
        }
    }

    /// Its page names nobody while it answers: that is nobody else's account, and nothing to give up for.
    #[test]
    fn a_page_that_names_nobody_while_it_answers_is_waited_for() {
        let slow = |looks: f64| Fake {
            connector: None,
            looks: Some(looks),
            hides: true,
            ..alice()
        };
        assert_eq!(moved(&mut slow(35.0)).0, Ok(How::SignedIn));
        let code = |looks: f64| {
            let mut f = Fake {
                code_tab: true,
                ..slow(looks)
            };
            let r = authorize(&mut f, "bob@x.io");
            (r, f.presses.len())
        };
        assert_eq!(code(35.0), (Ok(()), 1));
        // Nothing says that they are signed out: they are not asked to sign in.
        for e in [moved(&mut slow(f64::INFINITY)).0.unwrap_err(), {
            let (r, presses) = code(f64::INFINITY);
            assert_eq!(presses, 1);
            r.unwrap_err()
        }] {
            assert_eq!(e, NOBODY);
            assert!(!cause(&e).needs_user());
        }
    }

    /// The Connector's press has its time as well, and so has the next one it makes: then it is pressed here.
    #[test]
    fn nothing_is_pressed_here_while_claude_ai_answers_the_connector() {
        // It presses at these times; claude.ai answers after so long, or never.
        let run = |at: &'static [f64], looks: f64, in_front: f64| {
            let clock = std::rc::Rc::new(std::cell::Cell::new(0.0));
            let now = clock.clone();
            let mut f = Fake {
                connector: None,
                looks: Some(looks),
                theirs: at,
                clock,
                in_front,
                ..alice()
            };
            let word = move || {
                let last = at.iter().rev().find(|t| now.get() >= **t);
                last.map_or(Word::Nothing, |t| Word::Pressed(now.get() - t))
            };
            let r = told(&mut f, &word, |w| w.resign("bob@x.io", &PLAN, &|| true)).0;
            let made = |what: &str| f.presses.iter().filter(|p| *p == what).count();
            assert_eq!(made("login"), 1, "the page it opened is there");
            (r, made("authorize"), f.t)
        };
        // In view from the start, in front fifteen seconds after the press, or never. Pressed late (it took long to
        // load), it is still behind when Log in would be pressed again.
        let (soon, twice, late) = (&[12.0][..], &[12.0, 54.0][..], &[20.0][..]);
        for (at, looks, in_front) in [
            (soon, 43.0, 0.0),
            (twice, 43.0, 0.0),
            (twice, 43.0, 27.0),
            (soon, 43.0, f64::INFINITY),
            (late, 39.0, 35.0),
            (late, 39.0, f64::INFINITY),
        ] {
            let (r, ours, t) = run(at, looks, in_front);
            assert_eq!((r, ours), (Ok(How::SignedIn), 0), "{at:?} {in_front}");
            assert!(t < at[at.len() - 1] + 46.0, "{t}");
        }
        // It gave up: one press here, which has its own time.
        let (r, ours, t) = run(&[12.0, 54.0], f64::INFINITY, 27.0);
        assert_eq!((r, ours), (Err(REFUSED.into()), 1));
        assert!((138.0..145.0).contains(&t), "{t}");
    }

    /// The Connector sees the check where nothing is read here, and follows the page wherever it is: what it says counts.
    #[test]
    fn what_is_known_of_the_consent_elsewhere_counts() {
        let bob = |f: &mut Fake, word: &dyn Fn() -> Word| {
            told(f, word, |w| w.resign("bob@x.io", &PLAN, &|| true)).0
        };
        let mut f = Fake {
            connector: None,
            person: Some(900.0),
            ..alice()
        };
        assert_eq!(bob(&mut f, &|| Word::Theirs), Ok(How::SignedIn));
        assert!(f.t > 900.0 && !f.presses.contains(&"authorize".into()));
        // It is through, long after: its account shows a moment later.
        let asked = std::cell::Cell::new(0);
        let word = || {
            asked.set(asked.get() + 1);
            if asked.get() < 800 {
                Word::Theirs
            } else {
                Word::Nothing
            }
        };
        let mut f = Fake {
            connector: None,
            person: Some(430.0),
            ..alice()
        };
        assert_eq!(bob(&mut f, &word), Ok(How::SignedIn));
        assert!(asked.get() > 800 && !f.presses.contains(&"authorize".into()));
        let mut f = Fake {
            captcha: true,
            ..alice()
        };
        let over = || Word::Over("it is closed".into());
        assert_eq!(bob(&mut f, &over), Err("it is closed".into()));
        assert!(f.t < 15.0, "{}", f.t);
    }

    /// claude.ai asked the last time: they have the page opened again, and press it themselves.
    #[test]
    fn after_such_a_check_the_consent_is_theirs_to_press() {
        let plan = Plan {
            person: true,
            ..PLAN
        };
        let run = |f: &mut Fake| steps(f, |w| w.resign("bob@x.io", &plan, &|| true));
        let mut f = Fake {
            connector: None,
            person: Some(40.0),
            ..alice()
        };
        let (r, stages) = run(&mut f);
        assert_eq!(r, Ok(How::SignedIn));
        assert_eq!(stages, [SIGNING_OUT, SIGNED_OUT, CHECKING]);
        assert!(!f.presses.contains(&"authorize".into()));
        // They had it loaded again, say: it names nobody for a while.
        let mut f = Fake {
            silent: true,
            connector: None,
            person: Some(60.0),
            ..alice()
        };
        assert_eq!(run(&mut f).0, Ok(How::SignedIn));
        // The page names another account: said at once all the same.
        let mut f = Fake {
            claude: Some("carol@x.io".into()),
            connector: None,
            ..alice()
        };
        let e = run(&mut f).0.unwrap_err();
        assert!(
            e.contains("not signed in with bob@x.io") && f.t < 40.0,
            "{e}"
        );
    }

    #[test]
    fn a_renewal_ends_at_such_a_check() {
        // Already there, or after the press.
        for (checked, presses) in [(Some(0.0), 0), (None, 1)] {
            let mut f = Fake {
                code_tab: true,
                captcha: true,
                checked,
                ..alice()
            };
            let e = authorize(&mut f, "bob@x.io").unwrap_err();
            assert_eq!((e.as_str(), f.presses.len()), (CHECK, presses));
            assert!(f.t < 10.0);
        }
    }

    #[test]
    fn a_page_left_open_before_is_not_the_one_of_this_move() {
        for all in [true, false] {
            let mut f = Fake {
                old: vec![
                    format!("{CONSENT}&state=old"),
                    "https://claude.ai/login?returnTo=%2Foauth%2Fauthorize".into(),
                ],
                all,
                ..alice()
            };
            assert_eq!(moved(&mut f).0, Ok(How::SignedIn));
            assert_eq!(f.approved, ["bob@x.io"]);
            assert!(!f.presses.iter().any(|p| p.starts_with("old")));
        }
    }

    #[test]
    fn claude_ai_s_sign_in_page_ends_it_at_once() {
        for (claude, too_old, why) in [
            (None, false, Cause::SignIn),
            (Some("bob@x.io".to_string()), true, Cause::Reauth),
        ] {
            let mut f = Fake {
                claude,
                too_old,
                ..alice()
            };
            let (r, stages) = moved(&mut f);
            let e = r.unwrap_err();
            assert_eq!(cause(&e), why, "{e}");
            assert_eq!(stages, [SIGNING_OUT, SIGNED_OUT]);
            assert!(f.t < 20.0, "nobody is waited for");
        }
    }

    #[test]
    fn nothing_is_pressed_in_a_page_that_cannot_be_read() {
        // The options page did not open, or its window is out of view.
        for (stuck, blank, e) in [
            (true, false, "Claude in Chrome's options are not visible"),
            (false, true, "Claude in Chrome's options did not load"),
        ] {
            let mut f = Fake {
                stuck,
                blank,
                ..alice()
            };
            assert_eq!(look(&mut f), Err(e.into()));
            assert!(f.presses.is_empty() && f.cic.is_some());
        }
        // It shows something nobody has seen before: that is no window out of view.
        let shows = |button| Fake {
            cic: None,
            instead: Some(button),
            ..alice()
        };
        let mut f = shows("Use same as claude.ai");
        let e = look(&mut f).unwrap_err();
        assert_eq!(
            e,
            "Claude in Chrome's options do not show a page that is known"
        );
        assert_eq!(cause(&e), Cause::Other);
        assert!(f.presses.is_empty());
        // Kept out by the plan of claude.ai's account: it is out, and waits for claude.ai.
        let mut f = shows("Open claude.ai");
        assert_eq!(look(&mut f), Ok(Who::Out));
        assert!(f.presses.is_empty());
    }

    #[test]
    fn a_lost_press_is_made_again_and_a_lost_helper_is_said() {
        let mut f = Fake {
            lost: true,
            ..alice()
        };
        assert_eq!(moved(&mut f).0, Ok(How::SignedIn));
        assert_eq!(f.presses.iter().filter(|p| *p == "login").count(), 2);
        let mut f = Fake {
            ends: Some(9.0),
            connector: None,
            ..alice()
        };
        let e = moved(&mut f).0.unwrap_err();
        assert_eq!(e, "no answer from the accessibility helper");
        assert!(f.t < 12.0);
    }

    #[test]
    fn its_page_is_opened_again_only_when_another_one_stays_in_front_of_it() {
        for stays in [false, true] {
            let mut f = Fake {
                connector: None,
                stays,
                ..alice()
            };
            assert_eq!(moved(&mut f).0, Ok(How::SignedIn));
            assert_eq!(f.opened.get(), u32::from(stays));
        }
    }

    fn authorize(f: &mut Fake, email: &str) -> Result<(), String> {
        let pages = Pages::default();
        Flow {
            d: f,
            pages: &pages,
            open: &mut || true,
            reload: &mut || {},
            on_stage: &mut |_: &str| {},
            word: &|| Word::Nothing,
        }
        .authorize(email)
    }

    #[test]
    fn an_account_is_named_by_its_whole_address() {
        let who = |text: &str| names(text, "Bob@Example.com");
        for text in [
            "Logged in as bob@example.com.",
            "(bob@example.com)",
            "Account:bob@example.com, Pro",
            "anne@example.com or bob@example.com",
        ] {
            assert_eq!(who(text), Named::Mine, "{text}");
        }
        for text in [
            "anne-bob@example.com",
            "bob@example.com.br",
            "carol@example.com",
        ] {
            assert_eq!(who(text), Named::Other, "{text}");
        }
        for text in ["", "Authorize", "@claude", "a @ b.c"] {
            assert_eq!(who(text), Named::Nobody, "{text}");
        }
    }

    #[test]
    fn a_renewal_authorizes_claude_code_for_the_account_only() {
        let mut f = Fake {
            code_tab: true,
            consent_at: 1.0,
            ..alice()
        };
        assert_eq!(authorize(&mut f, "BOB@x.io"), Ok(()));
        assert_eq!(f.code_approved, ["bob@x.io"]);
        assert_eq!(f.presses, ["code-authorize"]);
        // Claude in Chrome is left alone.
        assert!(f.approved.is_empty() && f.cic.as_deref() == Some("alice@x.io"));
        // claude.ai on another account: nothing is pressed.
        let mut f = Fake {
            claude: Some("carol@x.io".into()),
            code_tab: true,
            ..alice()
        };
        let e = authorize(&mut f, "bob@x.io").unwrap_err();
        assert!(e.contains("not signed in with bob@x.io"), "{e}");
        assert!(f.presses.is_empty());
    }

    #[test]
    fn a_renewal_meeting_claude_ai_s_sign_in_page_says_which_one() {
        for (claude, too_old, why) in [
            (None, false, Cause::SignIn),
            (Some("bob@x.io".to_string()), true, Cause::Reauth),
        ] {
            let mut f = Fake {
                claude,
                too_old,
                code_tab: true,
                ..alice()
            };
            let e = authorize(&mut f, "bob@x.io").unwrap_err();
            assert_eq!(cause(&e), why, "{e}");
            // At once: nobody is waited for.
            assert!(f.t < 5.0 && f.presses.is_empty());
        }
        // No page at all.
        let e = authorize(&mut alice(), "bob@x.io").unwrap_err();
        assert_eq!(e, "Claude Code's sign-in page did not open");
    }

    #[test]
    fn recognises_the_pages() {
        let p = Pages::default();
        assert!(p.is_options(
            "chrome-extension://fcoeoabgfenejglbffodgkkbkcdhcgfn/options.html#permissions"
        ));
        // A move's own page has its mark.
        let ours = Pages {
            options: cic_options(7, 1),
            ..Pages::default()
        };
        assert!(ours.is_options(&(cic_options(7, 1) + "#permissions")));
        for other in [
            p.options.clone(),
            cic_options(8, 1),
            cic_options(7, 0),
            cic_options(7, 11),
        ] {
            assert!(!ours.is_options(&other), "{other}");
        }
        assert!(p.is_consent(&format!("{CONSENT}&response_type=code")));
        for other in [
            // Claude Code's with a code to paste, another client's that names it, another site's.
            "https://claude.ai/oauth/authorize?z-1&login_hint=bob%40x.io".to_string(),
            format!("https://claude.ai/oauth/authorize?client_id=other&state={CIC_CLIENT}"),
            format!("https://claude.ai.evil.example/oauth/authorize?client_id={CIC_CLIENT}"),
            format!("https://evil.example/oauth/authorize?client_id={CIC_CLIENT}"),
            format!("https://claude.ai/oauth/authorize/x?client_id={CIC_CLIENT}"),
        ] {
            assert!(!p.is_consent(&other), "{other}");
        }
        let code = format!("https://claude.ai/oauth/authorize?code=true&client_id={CC_CLIENT}");
        assert!(p.is_code_consent(&code) && !p.is_consent(&code));
        assert!(!p.is_code_consent(CONSENT));
        assert!(p.is_login("https://claude.ai/login?returnTo=x"));
        assert!(!p.is_login("https://claude.ai.evil.example/login"));
    }

    /// Several pages shown at once (one per window): (address, whom it names).
    struct Many {
        t: f64,
        pages: Vec<(String, String, bool)>,
        pressed: Vec<String>,
    }

    impl Desktop for Many {
        type Node = usize;
        fn browsers(&mut self) -> bool {
            true
        }
        fn documents(&mut self) -> Vec<(usize, String)> {
            let shown = self.pages.iter().enumerate().filter(|(_, p)| p.2);
            shown.map(|(i, p)| (i, p.0.clone())).collect()
        }
        fn page(&mut self, doc: &usize) -> Page<usize> {
            Page {
                controls: vec![Control {
                    node: *doc,
                    kind: Kind::Button,
                    name: "Authorize".into(),
                }],
                text: self.pages[*doc].1.to_lowercase(),
            }
        }
        fn press(&mut self, node: &usize) -> bool {
            self.pressed.push(self.pages[*node].0.clone());
            self.pages[*node].2 = false;
            true
        }
        fn now(&self) -> f64 {
            self.t
        }
        fn sleep(&mut self, secs: f64) {
            self.t += secs;
        }
    }

    #[test]
    fn only_the_page_of_the_sign_in_under_way_is_pressed() {
        let page = |state: &str| {
            format!(
                "https://claude.ai/oauth/authorize?code=true&client_id={CC_CLIENT}&state={state}"
            )
        };
        let (ours, theirs) = (page("ours"), page("theirs"));
        let other =
            format!("https://claude.ai/oauth/authorize?client_id=another&state={CC_CLIENT}");
        let bob = "logged in as bob@x.io";
        let run = |pages: &[(&String, &str)], state: Option<&str>| {
            let page = |(u, who): &(&String, &str)| (u.to_string(), who.to_string(), true);
            let mut d = Many {
                t: 0.0,
                pages: pages.iter().map(page).collect(),
                pressed: vec![],
            };
            let p = Pages {
                state: state.map(str::to_string),
                ..Pages::default()
            };
            let r = Flow {
                d: &mut d,
                pages: &p,
                open: &mut || true,
                reload: &mut || {},
                on_stage: &mut |_: &str| {},
                word: &|| Word::Nothing,
            }
            .authorize("bob@x.io");
            (r, d.pressed)
        };
        // Another client's page, with Claude Code's id elsewhere in its address.
        assert_eq!(run(&[(&other, bob)], None).1, Vec::<String>::new());
        // One left open for another computer, before ours.
        let both = run(&[(&theirs, bob), (&ours, bob)], Some("ours"));
        assert_eq!(both, (Ok(()), vec![ours.clone()]));
        // Another account's, whose address ends like this one, in another window.
        let anne = "logged in as anne-bob@x.io";
        let both = run(&[(&ours, bob), (&theirs, anne)], Some("ours"));
        assert_eq!(both, (Ok(()), vec![ours.clone()]));
        // Without a `state` to go by, the address still keeps it from being pressed.
        let (r, pressed) = run(&[(&ours, bob), (&theirs, anne)], None);
        assert!(r.unwrap_err().contains("not signed in with bob@x.io"));
        assert_eq!(pressed, vec![ours]);
    }
}
