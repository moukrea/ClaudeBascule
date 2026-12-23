//! What claude.ai's pages and Claude in Chrome's are known by: its id, the clients their consents are for, and the
//! buttons a move or a renewal presses, by the names they have in every language.

use std::path::PathBuf;

pub const CIC_ID: &str = "fcoeoabgfenejglbffodgkkbkcdhcgfn";
pub const CIC_CLIENT: &str = "dae2cad8-15c5-43d2-9046-fcaecc135fa4";
/// Claude Code's client on claude.ai's consent page (`claude auth login`, Claude Code 2.1.352).
pub const CC_CLIENT: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

/// Claude in Chrome's buttons in its own languages (its i18n ids PlBReUqqzW and odXlk858Gb).
pub(crate) const LOGOUT: &[&str] = &[
    "Abmelden",
    "Cerrar sesión",
    "Esci",
    "Keluar",
    "Log out",
    "Sair",
    "Se déconnecter",
    "लॉग आउट करें",
    "ログアウト",
    "로그아웃",
];
pub(crate) const SIGNIN: &[&str] = &[
    "Accedi",
    "Anmelden",
    "Fazer login",
    "Iniciar sesión",
    "Log in",
    "Masuk",
    "Se connecter",
    "लॉग इन करें",
    "ログイン",
    "로그인",
];
/// Its button when it asks whether to go on as the account claude.ai is on (« Continue as …? », its i18n id
/// acrOozm08x, 1.0.121).
pub(crate) const CONTINUE: &[&str] = &[
    "Weiter",
    "Continue",
    "Continuar",
    "Continuer",
    "जारी रखें",
    "Lanjutkan",
    "Continua",
    "続ける",
    "계속",
];
/// Its button once it was signed out along with claude.ai, which it follows (« Sign in on claude.ai », id
/// Q6DdancLr/).
pub(crate) const SITE_SIGNIN: &[&str] = &[
    "Auf claude.ai anmelden",
    "Sign in on claude.ai",
    "Inicia sesión en claude.ai",
    "Iniciar sesión en claude.ai",
    "Connectez-vous sur claude.ai",
    "claude.ai पर साइन इन करें",
    "Masuk di claude.ai",
    "Accedi su claude.ai",
    "claude.aiでサインイン",
    "claude.ai에서 로그인",
    "Entrar em claude.ai",
];
/// claude.ai's consent page.
pub(crate) const APPROVE: &[&str] = &[
    "Autoriser",
    "Authorize",
    "Allow",
    "Autorisieren",
    "Zulassen",
    "Autorizar",
    "Permitir",
    "Autorizza",
    "Consenti",
    "Izinkan",
    "許可",
    "허용",
    "अनुमति दें",
];

/// The profile folders of Chromium-based browsers.
fn profile_dirs() -> Vec<PathBuf> {
    let home = crate::paths::home_dir();
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        [
            "Google\\Chrome",
            "Microsoft\\Edge",
            "BraveSoftware\\Brave-Browser",
            "Chromium",
            "Vivaldi",
        ]
        .iter()
        .map(|p| local.join(p).join("User Data"))
        .collect()
    } else if cfg!(target_os = "macos") {
        let sup = home.join("Library").join("Application Support");
        [
            "Google/Chrome",
            "Microsoft Edge",
            "BraveSoftware/Brave-Browser",
            "Chromium",
            "Vivaldi",
        ]
        .iter()
        .map(|p| sup.join(p))
        .collect()
    } else {
        let conf = home.join(".config");
        [
            "google-chrome",
            "microsoft-edge",
            "BraveSoftware/Brave-Browser",
            "chromium",
            "vivaldi",
        ]
        .iter()
        .map(|p| conf.join(p))
        .collect()
    }
}

/// Whether Claude in Chrome is installed in a profile of a Chromium-based browser (its folder
/// under `Extensions`; Chrome's other channels and Flatpak installs too). None when no browser
/// profile was found at all. Only used to avoid asking for what nobody needs (the macOS
/// permission, preparing Linux launchers), never to skip a move.
pub fn cic_installed() -> Option<bool> {
    let mut roots = profile_dirs();
    // Chrome's other channels.
    let home = crate::paths::home_dir();
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        for c in ["Chrome Beta", "Chrome Dev", "Chrome SxS"] {
            roots.push(local.join("Google").join(c).join("User Data"));
        }
    } else if cfg!(target_os = "macos") {
        let sup = home
            .join("Library")
            .join("Application Support")
            .join("Google");
        for c in ["Chrome Beta", "Chrome Dev", "Chrome Canary"] {
            roots.push(sup.join(c));
        }
    } else {
        for c in ["google-chrome-beta", "google-chrome-unstable"] {
            roots.push(home.join(".config").join(c));
        }
    }
    if cfg!(target_os = "linux") {
        let var = crate::paths::home_dir().join(".var").join("app");
        for (app, dir) in [
            ("com.google.Chrome", "google-chrome"),
            ("org.chromium.Chromium", "chromium"),
            ("com.brave.Browser", "BraveSoftware/Brave-Browser"),
            ("com.microsoft.Edge", "microsoft-edge"),
            ("com.vivaldi.Vivaldi", "vivaldi"),
        ] {
            roots.push(var.join(app).join("config").join(dir));
        }
    }
    let mut seen = false;
    for root in roots {
        let Ok(profiles) = std::fs::read_dir(&root) else {
            continue;
        };
        seen = true;
        for p in profiles.flatten() {
            if p.path().join("Extensions").join(CIC_ID).is_dir() {
                return Some(true);
            }
        }
    }
    seen.then_some(false)
}
