//! The steps of an unattended Claude in Chrome move, whatever reads the browser's accessibility
//! tree: Windows UI Automation (`a11y_win.rs`) and the macOS Accessibility API (`a11y_mac.rs`).
//! Linux runs `a11y_linux.py`, which takes the same steps with the same deadlines.
//!
//! 1. Wait for Claude in Chrome's options page (open it again if it went behind another tab), and read
//!    whom it is signed in with (`look`), before claude.ai is touched: on the account, nothing is pressed.
//! 2. claude.ai goes to the account (not here). Claude in Chrome has a moment to go there by itself, which it
//!    does where Anthropic turned that on (1.0.121): its **Log out** also removes the shortcuts and scheduled
//!    tasks the person has in it.
//! 3. Else sign it out, whom it is on being read again right before: its **Log out** button (Claude in Chrome up to 1.0.109), or the **Log out** item
//!    of the account menu at the bottom of its sidebar (1.0.110 and later).
//! 4. Press **Log in** (or **Continue**, when it asks whether to go on as the account), which opens claude.ai's
//!    consent page in a tab.
//! 5. Press **Authorize** only when that page names the target's email. When claude.ai turns out
//!    signed out, its sign-in page shows instead: `sign_in` is reported, the user has `login_secs`
//!    to sign in, then `approving` follows.
//!
//! A Claude Code sign-in renewal (`renew.rs`) takes step 5 alone (`Flow::authorize`), on Claude
//! Code's consent page, which Claude Bascule opened; claude.ai's sign-in page there means its
//! saved session for the account expired: nobody is waited for.

use crate::cdp::{APPROVE, CC_CLIENT, CIC_CLIENT, CONTINUE, LOGOUT, SIGNIN, SITE_SIGNIN};

/// Said when it did not, and may not be signed out for it.
pub(crate) const LEFT: &str = "Claude in Chrome did not follow claude.ai by itself";
/// Its page names nobody where it should (1.0.110 and later): it may be on the right account.
pub(crate) const UNNAMED: &str = "Claude in Chrome's options do not say whom it is signed in with";
/// How long Claude in Chrome has to go to claude.ai's account by itself, in seconds, and how long its page may
/// show nobody meanwhile: its own silent sign-in has 30 seconds (1.0.121).
pub(crate) const FOLLOW: f64 = 6.0;
pub(crate) const CHANGES: f64 = 35.0;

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

/// How Claude in Chrome came to be on the account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// It was on it: nothing was pressed.
    Already,
    /// By itself, or once it had asked whether to: it follows claude.ai, with what is saved in it.
    Followed,
    /// Signed out, which removed what was saved in it, and in again.
    SignedIn,
}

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
}

/// Where the move's pages are: Claude in Chrome's options and claude.ai (tests point them at
/// fixture pages).
#[derive(Clone, Debug)]
pub struct Pages {
    /// The address of Claude in Chrome's options page.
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

impl Default for Pages {
    fn default() -> Self {
        Pages {
            options: format!("chrome-extension://{}/options.html", crate::cdp::CIC_ID),
            claude: "https://claude.ai".into(),
            state: None,
        }
    }
}

impl Pages {
    pub(crate) fn is_options(&self, u: &str) -> bool {
        u.starts_with(&self.options)
    }

    /// Claude in Chrome's sign-in page on claude.ai (its client id is in the address).
    pub(crate) fn is_consent(&self, u: &str) -> bool {
        u.starts_with(&format!("{}/oauth/authorize", self.claude))
            && (u.contains(CIC_CLIENT) || !u.contains("client_id"))
    }

    pub(crate) fn is_login(&self, u: &str) -> bool {
        u.starts_with(&format!("{}/login", self.claude))
            || u.starts_with(&format!("{}/magic-link", self.claude))
    }

    /// claude.ai's sign-in page in Claude Code's place, for a session that works but comes from a
    /// sign-in Anthropic finds too old (`/login?reauth=…&from=…&email=…`, seen on 2026-12-22).
    pub(crate) fn is_reauth(&self, u: &str) -> bool {
        self.is_login(u) && (u.contains("?reauth=") || u.contains("&reauth="))
    }

    /// Claude Code's consent page on claude.ai, for the sign-in under way: the very page, asked by
    /// Claude Code itself (another client can name it elsewhere in its address).
    pub(crate) fn is_code_consent(&self, u: &str) -> bool {
        let page = u.split(['?', '#']).next().unwrap_or("");
        page.strip_prefix(self.claude.as_str()) == Some("/oauth/authorize")
            && param(u, "client_id") == Some(CC_CLIENT)
            && (self.state.as_deref()).is_none_or(|s| param(u, "state") == Some(s))
    }
}

/// What Claude in Chrome's options page offers.
enum Options<N> {
    SignedOut,
    LogOut(N),
    /// Signed in, Log out behind a menu: the page's menu buttons, in document order.
    Menus(Vec<N>),
}

fn named<N: Clone>(p: &Page<N>, kinds: &[Kind], labels: &[&str]) -> Option<N> {
    p.controls
        .iter()
        .find(|c| kinds.contains(&c.kind) && labels.contains(&c.name.trim()))
        .map(|c| c.node.clone())
}

pub(crate) struct Flow<'a, D: Desktop> {
    pub d: &'a mut D,
    pub pages: &'a Pages,
    /// Opens Claude in Chrome's options in a new tab of the running browser.
    pub open_options: &'a mut dyn FnMut() -> bool,
    pub on_stage: &'a mut dyn FnMut(&str),
}

impl<D: Desktop> Flow<'_, D> {
    fn wait<T>(&mut self, secs: f64, mut f: impl FnMut(&mut Self) -> Option<T>) -> Option<T> {
        let end = self.d.now() + secs;
        loop {
            if let Some(v) = f(self) {
                return Some(v);
            }
            if self.d.now() >= end {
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

    /// A control among `labels` in a page matching `pred`; with `email`, only in a page that
    /// names it.
    fn find(
        &mut self,
        pred: fn(&Pages, &str) -> bool,
        kinds: &[Kind],
        labels: &[&str],
        email: Option<&str>,
    ) -> Option<D::Node> {
        for doc in self.docs(pred) {
            let p = self.d.page(&doc);
            if email.is_some_and(|e| !p.text.contains(e)) {
                continue;
            }
            if let Some(n) = named(&p, kinds, labels) {
                return Some(n);
            }
        }
        None
    }

    fn options(&mut self) -> Option<Options<D::Node>> {
        for doc in self.docs(Pages::is_options) {
            let p = self.d.page(&doc);
            if named(&p, &[Kind::Button], SIGNIN).is_some() {
                return Some(Options::SignedOut);
            }
            if let Some(b) = named(&p, &[Kind::Button, Kind::MenuItem], LOGOUT) {
                return Some(Options::LogOut(b));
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
            // « Continue as …? », or signed out along with claude.ai.
            let out = |names| named(&p, &[Kind::Button], names).is_some();
            if out(CONTINUE) || out(SITE_SIGNIN) {
                return Some(Options::SignedOut);
            }
        }
        None
    }

    /// Whom it is signed in with; None: its page has not loaded. The address shows in the account's menu only,
    /// which is opened for that and stays open.
    fn who(&mut self, email: &str) -> Option<Who> {
        let menus = match self.options()? {
            Options::SignedOut => return Some(Who::Out),
            Options::LogOut(_) => vec![],
            Options::Menus(menus) => menus,
        };
        // It ends the sidebar, before the settings: the first menu that shows a Log out item.
        for m in menus.iter().take(3) {
            self.d.press(m);
            let open = |f: &mut Self| matches!(f.options(), Some(Options::LogOut(_))).then_some(());
            if self.wait(3.0, open).is_some() {
                break;
            }
        }
        // The address may come a moment after the menu.
        let named = self.wait(3.0, |f| {
            let docs = f.docs(Pages::is_options);
            docs.iter()
                .find_map(|d| match names(&f.d.page(d).text, email) {
                    Named::Mine => Some(Who::Target),
                    Named::Other => Some(Who::Other),
                    Named::Nobody => None,
                })
        });
        Some(named.unwrap_or(Who::Unnamed))
    }

    fn signed_out(&mut self) -> Option<()> {
        matches!(self.options(), Some(Options::SignedOut)).then_some(())
    }

    /// Signs it out (false), unless it is on the account after all (true). Whom it is on is read right before
    /// each press: it may have followed more slowly than `FOLLOW`. Its button (up to 1.0.109, whose page names
    /// nobody), or the item of its account menu.
    fn sign_out(&mut self, email: &str, may: &dyn Fn() -> bool) -> Result<bool, String> {
        for _ in 0..2 {
            let who = self.wait(CHANGES, |f| f.who(email));
            let button = self.find(Pages::is_options, &[Kind::Button], LOGOUT, None);
            match who {
                None => return Err("Claude in Chrome's options did not load".into()),
                Some(Who::Target) => return Ok(true),
                Some(Who::Out) => return Ok(false),
                Some(_) if !may() => return Err(LEFT.into()),
                Some(Who::Unnamed) if button.is_none() => return Err(UNNAMED.into()),
                Some(_) => {}
            }
            let item = self.find(Pages::is_options, &[Kind::MenuItem], LOGOUT, None);
            if let Some(b) = button.or(item) {
                self.d.press(&b);
            }
            if self.wait(8.0, |f| f.signed_out()).is_some() {
                return Ok(false);
            }
        }
        Err("Claude in Chrome did not sign out".into())
    }

    /// Claude in Chrome's options page, opened by Claude Bascule, is in view.
    fn shown(&mut self) -> Result<(), String> {
        // A browser just started takes a moment to show its windows.
        if self.wait(15.0, |f| f.d.browsers().then_some(())).is_none() {
            return Err("no Chrome window is on the accessibility tree".into());
        }
        let shown = |f: &mut Self| (!f.docs(Pages::is_options).is_empty()).then_some(());
        if self.wait(8.0, shown).is_none()
            && !((self.open_options)() && self.wait(15.0, shown).is_some())
        {
            return Err("Claude in Chrome's options are not visible".into());
        }
        Ok(())
    }

    /// Whom Claude in Chrome is signed in with, before anything changes.
    pub(crate) fn look(&mut self, email: &str) -> Result<Who, String> {
        self.shown()?;
        let email = email.to_lowercase();
        self.wait(15.0, |f| f.who(&email))
            .ok_or_else(|| "Claude in Chrome's options did not load".into())
    }

    /// claude.ai has just gone to the account: Claude in Chrome goes there too. `sign_out`: whether it may be signed
    /// out for that, asked right before.
    pub(crate) fn resign(
        &mut self,
        email: &str,
        login_secs: f64,
        sign_out: &dyn Fn() -> bool,
    ) -> Result<Moved, String> {
        let email = email.to_lowercase();
        self.shown()?;
        let end = self.d.now() + FOLLOW;
        while self.who(&email) != Some(Who::Target) {
            if self.d.now() >= end {
                return self.sign_in(&email, login_secs, sign_out);
            }
            self.d.sleep(0.5);
        }
        Ok(Moved::Followed)
    }

    /// It did not follow in time: signed out if it is in, and in again.
    fn sign_in(
        &mut self,
        email: &str,
        login_secs: f64,
        sign_out: &dyn Fn() -> bool,
    ) -> Result<Moved, String> {
        if self.sign_out(email, sign_out)? {
            return Ok(Moved::Followed);
        }
        let Some((button, how)) = self.wait(15.0, |f| f.way_in(email)) else {
            return Err("Claude in Chrome did not offer to sign in".into());
        };
        if let Some(b) = button {
            self.d.press(&b);
            self.approve(email, login_secs)?;
        }
        Ok(how)
    }

    /// What brings it in once it is out: **Log in**; **Continue**, when it asks whether to go on as this very
    /// account, which says that it follows claude.ai; nothing when it came by itself.
    fn way_in(&mut self, email: &str) -> Option<(Option<D::Node>, Moved)> {
        let button = &[Kind::Button];
        if let Some(b) = self.find(Pages::is_options, button, SIGNIN, None) {
            return Some((Some(b), Moved::SignedIn));
        }
        for doc in self.docs(Pages::is_options) {
            let p = self.d.page(&doc);
            let mine = |_: &D::Node| names(&p.text, email) == Named::Mine;
            if let Some(b) = named(&p, button, CONTINUE).filter(mine) {
                return Some((Some(b), Moved::Followed));
            }
        }
        (self.who(email) == Some(Who::Target)).then_some((None, Moved::Followed))
    }

    /// Claude in Chrome's sign-in opens claude.ai's consent page in a tab. When claude.ai is
    /// signed out there, its sign-in page shows instead: the user signs in (for up to
    /// `login_secs`), then the consent shows, or Claude in Chrome's sign-in is pressed again.
    fn approve(&mut self, email: &str, login_secs: f64) -> Result<(), String> {
        let mut end = self.d.now() + 35.0;
        let mut asked_login = false;
        let mut pressed_again: Option<f64> = None;
        let mut wrong_since: Option<f64> = None;
        loop {
            let now = self.d.now();
            if now >= end {
                return Err(if asked_login {
                    "claude.ai was not signed in to".into()
                } else {
                    "claude.ai's sign-in page did not open".into()
                });
            }
            let docs = self.d.documents();
            let consent = docs
                .iter()
                .find(|(_, u)| self.pages.is_consent(u))
                .map(|(d, _)| d.clone());
            if let Some(consent) = consent {
                let p = self.d.page(&consent);
                let button = named(&p, &[Kind::Button], APPROVE).is_some();
                if button && p.text.contains(email) {
                    break;
                }
                if button {
                    // The page names the account a moment after its button shows.
                    let since = *wrong_since.get_or_insert(now);
                    if now - since > 10.0 {
                        return Err(format!(
                            "claude.ai is not signed in with {email} in this browser"
                        ));
                    }
                }
            } else if docs.iter().any(|(_, u)| self.pages.is_login(u)) {
                if !asked_login {
                    asked_login = true;
                    (self.on_stage)("sign_in");
                    end = self.d.now() + login_secs;
                }
            } else if pressed_again.is_none_or(|t| now - t > 20.0)
                && (asked_login || now > end - 20.0)
            {
                // Signed in to claude.ai (or the first press was lost): sign Claude in Chrome
                // in again.
                pressed_again = Some(now);
                let mut again = self.find(Pages::is_options, &[Kind::Button], SIGNIN, None);
                if again.is_none() && (self.open_options)() {
                    again = self.wait(10.0, |f| {
                        f.find(Pages::is_options, &[Kind::Button], SIGNIN, None)
                    });
                }
                if let Some(b) = again {
                    self.d.press(&b);
                }
            }
            self.d.sleep(0.5);
        }
        if asked_login {
            (self.on_stage)("approving");
        }
        // The page settles before it accepts the press. The first press may only focus the
        // button: press again until the page goes. Only a consent page that names the account is
        // pressed.
        self.d.sleep(1.0);
        for _ in 0..6 {
            let Some(b) = self.find(Pages::is_consent, &[Kind::Button], APPROVE, Some(email))
            else {
                if self
                    .find(Pages::is_consent, &[Kind::Button], APPROVE, None)
                    .is_some()
                {
                    return Err(format!(
                        "claude.ai is not signed in with {email} in this browser"
                    ));
                }
                return Ok(());
            };
            self.d.press(&b);
            let gone = |f: &mut Self| {
                f.find(Pages::is_consent, &[Kind::Button], APPROVE, None)
                    .is_none()
                    .then_some(())
            };
            if self.wait(5.0, gone).is_some() {
                return Ok(());
            }
        }
        Err("claude.ai's consent was not accepted".into())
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
            return Err("no Chrome window is on the accessibility tree".into());
        }
        let start = self.d.now();
        let mut wrong_since: Option<f64> = None;
        loop {
            let now = self.d.now();
            if now - start >= 40.0 {
                return Err("Claude Code's sign-in page did not open".into());
            }
            let docs = self.d.documents();
            let consent = docs
                .iter()
                .find(|(_, u)| self.pages.is_code_consent(u))
                .map(|(d, _)| d.clone());
            if let Some(consent) = consent {
                let p = self.d.page(&consent);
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
            } else if docs.iter().any(|(_, u)| self.pages.is_reauth(u)) {
                return Err(crate::renew::REAUTH.into());
            } else if docs
                .iter()
                .any(|(_, u)| self.pages.is_login(u) && (u.contains("oauth") || now - start > 8.0))
            {
                return Err(format!(
                    "claude.ai is signed out in this browser: {email}'s saved session has expired"
                ));
            }
            self.d.sleep(0.5);
        }
        self.d.sleep(1.0);
        for _ in 0..6 {
            // Looked at again right before each press: it names the account, whole.
            let mut ours = None;
            for doc in self.docs(Pages::is_code_consent) {
                let p = self.d.page(&doc);
                if let Some(b) = named(&p, &[Kind::Button], APPROVE) {
                    ours = Some((b, names(&p.text, &email)));
                    break;
                }
            }
            let Some((b, who)) = ours else { return Ok(()) };
            if who != Named::Mine {
                return Err(format!(
                    "claude.ai is not signed in with {email} in this browser"
                ));
            }
            self.d.press(&b);
            let gone = |f: &mut Self| {
                f.find(Pages::is_code_consent, &[Kind::Button], APPROVE, None)
                    .is_none()
                    .then_some(())
            };
            if self.wait(5.0, gone).is_some() {
                return Ok(());
            }
        }
        Err("claude.ai's consent was not accepted".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A browser with Claude in Chrome and claude.ai, as a state machine on a virtual clock.
    #[derive(Default)]
    struct Fake {
        t: f64,
        /// Claude in Chrome's account (None: signed out); its options use a menu (1.0.110).
        cic: Option<String>,
        menu: bool,
        menu_open: bool,
        /// claude.ai's account in this browser (None: signed out).
        claude: Option<String>,
        options_tab: bool,
        consent_tab: bool,
        /// When the consent page names its account (it shows a moment after the button).
        consent_at: f64,
        /// The user signs in to claude.ai at this time (after the sign-in page showed).
        user_signs_in: Option<(f64, String)>,
        login_tab: bool,
        /// Claude Code's consent page, opened for a renewal (claude.ai signed out: its sign-in
        /// page instead), and the accounts Claude Code was authorized for.
        code_tab: bool,
        /// The account's sign-in is too old for Claude Code.
        too_old: bool,
        code_approved: Vec<String>,
        /// Claude in Chrome follows claude.ai by itself, a moment later; or it asks whether to go on as claude.ai's
        /// account.
        follows: bool,
        asks: bool,
        /// It takes until then to change account, its page showing nobody from the sixth second on.
        slow: f64,
        /// It was signed out along with claude.ai (« Sign in on claude.ai »).
        site_out: bool,
        /// The account's menu names nobody.
        nameless: bool,
        /// Times Claude Bascule opened the options page again.
        reopened: std::rc::Rc<std::cell::Cell<u32>>,
        approved: Vec<String>,
        presses: Vec<String>,
    }

    impl Desktop for Fake {
        type Node = String;
        fn browsers(&mut self) -> bool {
            true
        }
        fn documents(&mut self) -> Vec<(String, String)> {
            let mut out = vec![];
            if self.options_tab || self.reopened.get() > 0 {
                out.push(("options".into(), Pages::default().options));
            }
            if self.consent_tab {
                out.push((
                    "consent".into(),
                    format!("https://claude.ai/oauth/authorize?client_id={CIC_CLIENT}&x=1"),
                ));
            }
            if self.login_tab {
                out.push(("login".into(), "https://claude.ai/login?r=1".into()));
            }
            if self.code_tab && self.too_old {
                out.push((
                    "login".into(),
                    "https://claude.ai/login?reauth=1&from=%2Foauth%2Fauthorize&email=b%40x.io"
                        .into(),
                ));
            } else if self.code_tab {
                out.push(match self.claude {
                    Some(_) => (
                        "code".into(),
                        format!("https://claude.ai/oauth/authorize?code=true&client_id={CC_CLIENT}&state=s"),
                    ),
                    None => (
                        "login".into(),
                        "https://claude.ai/login?returnTo=%2Foauth%2Fauthorize".into(),
                    ),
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
            match doc.as_str() {
                "options" if self.asks => Page {
                    controls: vec![c("continue", Kind::Button, "Continue")],
                    text: format!("continue as {}?", self.claude.clone().unwrap_or_default()),
                },
                "options" if self.t <= self.slow && self.t > 5.0 => Page::default(),
                "options" => match (&self.cic, self.menu) {
                    (None, _) if self.site_out => Page {
                        controls: vec![c("site", Kind::Button, "Sign in on claude.ai")],
                        text: String::new(),
                    },
                    (None, _) => Page {
                        controls: vec![c("login", Kind::Button, "Log in")],
                        text: "log in".into(),
                    },
                    (Some(_), false) => Page {
                        controls: vec![c("logout", Kind::Button, "Log out")],
                        text: String::new(),
                    },
                    (Some(e), true) => {
                        let mut controls = vec![
                            c("nav", Kind::Button, "Permissions"),
                            c("account", Kind::MenuButton, "Alice Personal"),
                            c("site-menu", Kind::MenuButton, "More"),
                        ];
                        if self.menu_open {
                            controls.push(c("logout-item", Kind::MenuItem, "Log out"));
                        }
                        Page {
                            controls,
                            text: if self.nameless {
                                String::new()
                            } else {
                                e.clone()
                            },
                        }
                    }
                },
                "consent" | "code" => {
                    let who = self.claude.clone().unwrap_or_default();
                    Page {
                        controls: vec![c(
                            if doc == "code" {
                                "code-authorize"
                            } else {
                                "authorize"
                            },
                            Kind::Button,
                            "Authorize",
                        )],
                        text: if self.t >= self.consent_at {
                            who
                        } else {
                            String::new()
                        },
                    }
                }
                _ => Page::default(),
            }
        }
        fn press(&mut self, node: &String) -> bool {
            self.presses.push(node.clone());
            match node.as_str() {
                "logout" | "logout-item" => {
                    self.cic = None;
                    self.menu_open = false;
                }
                "account" => self.menu_open = true,
                "login" | "continue" => {
                    if self.claude.is_some() {
                        self.consent_tab = true;
                        self.consent_at = self.t + 1.0;
                    } else {
                        self.login_tab = true;
                    }
                }
                "code-authorize" => {
                    self.code_approved.extend(self.claude.clone());
                    self.code_tab = false;
                }
                "authorize" => {
                    self.approved.extend(self.claude.clone());
                    self.cic = self.claude.clone();
                    (self.consent_tab, self.asks) = (false, false);
                }
                _ => {}
            }
            true
        }
        fn now(&self) -> f64 {
            self.t
        }
        fn sleep(&mut self, secs: f64) {
            self.t += secs;
            if self.follows && self.t > self.slow.max(2.0) && self.cic != self.claude {
                (self.cic, self.menu_open) = (self.claude.clone(), false);
            }
            if let Some((at, who)) = self.user_signs_in.clone() {
                if self.login_tab && self.t >= at {
                    // claude.ai goes on to the consent page once signed in.
                    self.claude = Some(who);
                    self.login_tab = false;
                    self.consent_tab = true;
                    self.consent_at = self.t + 1.0;
                    self.user_signs_in = None;
                }
            }
        }
    }

    fn run(f: &mut Fake, email: &str) -> (Result<Moved, String>, Vec<String>) {
        run_as(f, email, true)
    }

    fn run_as(f: &mut Fake, email: &str, out: bool) -> (Result<Moved, String>, Vec<String>) {
        let pages = Pages::default();
        let mut stages = vec![];
        let reopened = f.reopened.clone();
        let mut open = || {
            reopened.set(reopened.get() + 1);
            true
        };
        let mut stage = |s: &str| stages.push(s.to_string());
        let r = Flow {
            d: f,
            pages: &pages,
            open_options: &mut open,
            on_stage: &mut stage,
        }
        .resign(email, 600.0, &|| out);
        (r, stages)
    }

    #[test]
    fn moves_through_the_account_menu() {
        let mut f = Fake {
            cic: Some("a@x.io".into()),
            menu: true,
            claude: Some("b@x.io".into()),
            options_tab: true,
            ..Default::default()
        };
        let (r, stages) = run(&mut f, "B@x.io");
        assert_eq!(r, Ok(Moved::SignedIn));
        assert!(stages.is_empty());
        assert_eq!(f.cic.as_deref(), Some("b@x.io"));
        assert_eq!(f.approved, vec!["b@x.io"]);
        // The account menu, not the other one, and nothing pressed twice.
        assert_eq!(
            f.presses,
            vec!["account", "logout-item", "login", "authorize"]
        );
    }

    #[test]
    fn moves_with_a_log_out_button() {
        let mut f = Fake {
            cic: Some("a@x.io".into()),
            claude: Some("b@x.io".into()),
            options_tab: true,
            ..Default::default()
        };
        assert_eq!(run(&mut f, "b@x.io").0, Ok(Moved::SignedIn));
        assert_eq!(f.presses, vec!["logout", "login", "authorize"]);
    }

    #[test]
    fn whom_it_is_signed_in_with_is_read_first() {
        let on = |cic: Option<&str>, menu: bool| {
            let mut f = Fake {
                cic: cic.map(str::to_string),
                menu,
                claude: Some("b@x.io".into()),
                options_tab: true,
                ..Default::default()
            };
            let who = Flow {
                d: &mut f,
                pages: &Pages::default(),
                open_options: &mut || true,
                on_stage: &mut |_: &str| {},
            }
            .look("B@x.io");
            // At most the account's menu was opened.
            assert!(f.presses.iter().all(|p| p == "account"), "{:?}", f.presses);
            who
        };
        assert_eq!(on(Some("b@x.io"), true), Ok(Who::Target));
        assert_eq!(on(Some("a@x.io"), true), Ok(Who::Other));
        // An address that ends like it is another account.
        assert_eq!(on(Some("ab@x.io"), true), Ok(Who::Other));
        assert_eq!(on(None, true), Ok(Who::Out));
        // Up to 1.0.109, the page names nobody.
        assert_eq!(on(Some("a@x.io"), false), Ok(Who::Unnamed));
    }

    #[test]
    fn it_follows_claude_ai_by_itself_and_loses_nothing() {
        let alice = || Fake {
            cic: Some("a@x.io".into()),
            menu: true,
            claude: Some("b@x.io".into()),
            options_tab: true,
            ..Default::default()
        };
        for out in [true, false] {
            let mut f = Fake {
                follows: true,
                ..alice()
            };
            assert_eq!(run_as(&mut f, "b@x.io", out).0, Ok(Moved::Followed));
            assert!(f.presses.iter().all(|p| p == "account"), "{:?}", f.presses);
            // It asks first when it was never on that account.
            let mut f = Fake {
                asks: true,
                ..alice()
            };
            assert_eq!(run_as(&mut f, "b@x.io", out).0, Ok(Moved::Followed));
            assert_eq!(f.presses, ["continue", "authorize"]);
        }
        // It takes longer than it is given, its page showing nobody meanwhile, or it was out along with claude.ai.
        for slow in [8.0, 30.0] {
            for cic in [Some("a@x.io".to_string()), None] {
                let mut f = Fake {
                    follows: true,
                    slow,
                    site_out: cic.is_none(),
                    cic,
                    ..alice()
                };
                assert_eq!(run(&mut f, "b@x.io").0, Ok(Moved::Followed));
                assert!(f.presses.iter().all(|p| p == "account"), "{:?}", f.presses);
            }
        }
        // The page does not say whom it is on where it should: it may be the right account.
        let mut f = Fake {
            nameless: true,
            ..alice()
        };
        assert_eq!(run(&mut f, "b@x.io").0, Err(UNNAMED.into()));
        assert_eq!(f.presses, ["account"]);
        // It does not follow, and no session needs it: it is left as it is.
        let mut f = alice();
        assert_eq!(run_as(&mut f, "b@x.io", false).0, Err(LEFT.into()));
        assert_eq!(f.cic.as_deref(), Some("a@x.io"));
        assert_eq!(f.presses, ["account"]);
        // It asks about another account: that is not ours to answer.
        let mut f = Fake {
            asks: true,
            claude: Some("c@x.io".into()),
            ..alice()
        };
        let e = run(&mut f, "b@x.io").0.unwrap_err();
        assert_eq!(e, "Claude in Chrome did not offer to sign in");
        assert!(f.presses.is_empty() && f.approved.is_empty());
    }

    #[test]
    fn never_approves_another_account() {
        let mut f = Fake {
            cic: Some("a@x.io".into()),
            menu: true,
            claude: Some("c@x.io".into()),
            options_tab: true,
            ..Default::default()
        };
        let (r, _) = run(&mut f, "b@x.io");
        assert!(r.unwrap_err().contains("not signed in with b@x.io"));
        assert!(f.approved.is_empty());
        assert!(!f.presses.contains(&"authorize".to_string()));
    }

    #[test]
    fn waits_for_the_user_to_sign_in_to_claude_ai() {
        let mut f = Fake {
            cic: Some("a@x.io".into()),
            menu: true,
            claude: None,
            options_tab: true,
            user_signs_in: Some((120.0, "b@x.io".into())),
            ..Default::default()
        };
        let (r, stages) = run(&mut f, "b@x.io");
        assert_eq!(r, Ok(Moved::SignedIn));
        assert_eq!(stages, vec!["sign_in", "approving"]);
        assert_eq!(f.cic.as_deref(), Some("b@x.io"));
    }

    #[test]
    fn gives_up_when_nobody_signs_in() {
        let mut f = Fake {
            cic: None,
            claude: None,
            options_tab: true,
            ..Default::default()
        };
        let (r, stages) = run(&mut f, "b@x.io");
        assert_eq!(r, Err("claude.ai was not signed in to".into()));
        assert_eq!(stages, vec!["sign_in"]);
        assert!(f.t < 600.0 + 60.0);
    }

    #[test]
    fn reopens_the_options_page() {
        let mut f = Fake {
            cic: None,
            claude: Some("b@x.io".into()),
            ..Default::default()
        };
        assert_eq!(run(&mut f, "b@x.io").0, Ok(Moved::SignedIn));
        assert_eq!(f.reopened.get(), 1);
    }

    fn authorize(f: &mut Fake, email: &str) -> Result<(), String> {
        let pages = Pages::default();
        let mut open = || true;
        let mut stage = |_: &str| {};
        Flow {
            d: f,
            pages: &pages,
            open_options: &mut open,
            on_stage: &mut stage,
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
    fn a_consent_that_names_nobody_does_not_ask_the_user_to_sign_in() {
        // Its window is out of view: the button shows, the address never does.
        let mut f = Fake {
            claude: Some(String::new()),
            code_tab: true,
            consent_at: 1.0,
            ..Default::default()
        };
        let e = authorize(&mut f, "b@x.io").unwrap_err();
        assert_eq!(e, NOBODY);
        assert!(!crate::cic::cause(&e).needs_user());
        assert!(f.presses.is_empty());
    }

    #[test]
    fn a_renewal_authorizes_claude_code_for_the_account_only() {
        let mut f = Fake {
            claude: Some("b@x.io".into()),
            code_tab: true,
            consent_at: 1.0,
            ..Default::default()
        };
        assert_eq!(authorize(&mut f, "B@x.io"), Ok(()));
        assert_eq!(f.code_approved, vec!["b@x.io"]);
        assert_eq!(f.presses, vec!["code-authorize"]);
        // Claude in Chrome is left alone.
        assert!(f.approved.is_empty() && f.cic.is_none());
        // claude.ai on another account: nothing is pressed.
        let mut f = Fake {
            claude: Some("c@x.io".into()),
            code_tab: true,
            ..Default::default()
        };
        let e = authorize(&mut f, "b@x.io").unwrap_err();
        assert!(e.contains("not signed in with b@x.io"), "{e}");
        assert!(f.presses.is_empty());
    }

    #[test]
    fn a_renewal_meeting_claude_ai_signed_out_needs_the_user() {
        let mut f = Fake {
            claude: None,
            code_tab: true,
            ..Default::default()
        };
        let e = authorize(&mut f, "b@x.io").unwrap_err();
        assert_eq!(crate::cic::cause(&e), crate::cic::Cause::SignIn, "{e}");
        // At once: nobody is waited for.
        assert!(f.t < 5.0);
        // No page at all.
        let mut f = Fake::default();
        let e = authorize(&mut f, "b@x.io").unwrap_err();
        assert_eq!(e, "Claude Code's sign-in page did not open");
    }

    #[test]
    fn a_sign_in_too_old_for_claude_code_is_told_from_a_session_that_expired() {
        let mut f = Fake {
            claude: Some("b@x.io".into()),
            code_tab: true,
            too_old: true,
            ..Default::default()
        };
        let e = authorize(&mut f, "b@x.io").unwrap_err();
        assert_eq!(crate::cic::cause(&e), crate::cic::Cause::Reauth, "{e}");
        assert!(f.t < 5.0 && f.presses.is_empty());
    }

    #[test]
    fn recognises_the_pages() {
        let p = Pages::default();
        assert!(p.is_options(
            "chrome-extension://fcoeoabgfenejglbffodgkkbkcdhcgfn/options.html#permissions"
        ));
        assert!(p.is_consent(&format!(
            "https://claude.ai/oauth/authorize?client_id={CIC_CLIENT}&response_type=code"
        )));
        assert!(!p.is_consent("https://claude.ai/oauth/authorize?client_id=other"));
        let code = format!("https://claude.ai/oauth/authorize?code=true&client_id={CC_CLIENT}");
        assert!(p.is_code_consent(&code));
        assert!(!p.is_consent(&code));
        assert!(!p.is_code_consent(&format!(
            "https://claude.ai/oauth/authorize?client_id={CIC_CLIENT}"
        )));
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
                open_options: &mut || true,
                on_stage: &mut |_: &str| {},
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
