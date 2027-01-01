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
/// What it shows while the plan or the organization claude.ai's account is on does not have it (1.0.121): it goes on
/// by itself once claude.ai is on another account.
pub(crate) const SITE_OPEN: &[&str] = &[
    "claude.ai öffnen",
    "Open claude.ai",
    "Abrir claude.ai",
    "Ouvrir claude.ai",
    "claude.ai खोलें",
    "Buka claude.ai",
    "Apri claude.ai",
    "claude.aiを開く",
    "claude.ai 열기",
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

/// What the buttons of claude.ai's check that a person is there (a captcha) name in every language: its maker.
pub(crate) const CHECK_MAKER: &str = "hcaptcha";

/// The folders of profiles of the Chromium-based browsers, their other channels and packagings included.
pub(crate) fn profile_dirs() -> Vec<PathBuf> {
    let home = crate::paths::home_dir();
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        let local = env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"));
        let all = [
            "Google/Chrome",
            "Google/Chrome Beta",
            "Google/Chrome Dev",
            "Google/Chrome SxS",
            "Microsoft/Edge",
            "Microsoft/Edge Beta",
            "Microsoft/Edge Dev",
            "BraveSoftware/Brave-Browser",
            "Chromium",
            "Vivaldi",
        ];
        let dir = |p: &&str| p.split('/').fold(local.clone(), |d, part| d.join(part));
        all.iter().map(|p| dir(p).join("User Data")).collect()
    } else if cfg!(target_os = "macos") {
        let sup = home.join("Library").join("Application Support");
        let all = [
            "Google/Chrome",
            "Google/Chrome Beta",
            "Google/Chrome Dev",
            "Google/Chrome Canary",
            "Microsoft Edge",
            "Microsoft Edge Beta",
            "Microsoft Edge Dev",
            "BraveSoftware/Brave-Browser",
            "Chromium",
            "Vivaldi",
        ];
        all.iter().map(|p| sup.join(p)).collect()
    } else {
        let conf = env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        let all = [
            "google-chrome",
            "google-chrome-beta",
            "google-chrome-unstable",
            "microsoft-edge",
            "microsoft-edge-beta",
            "microsoft-edge-dev",
            "BraveSoftware/Brave-Browser",
            "chromium",
            "vivaldi",
        ];
        let mut out: Vec<PathBuf> = all.iter().map(|p| conf.join(p)).collect();
        let apps = home.join(".var").join("app");
        out.extend(
            crate::flatpak::APPS
                .iter()
                .map(|a| apps.join(a.id).join("config").join(a.conf)),
        );
        // Ubuntu's Chromium.
        out.push(home.join("snap/chromium/common/chromium"));
        out
    }
}

/// Whether Claude in Chrome is installed in a profile of a Chromium-based browser (its folder
/// under `Extensions`). None when no browser profile was found at all. Only used to avoid asking for what
/// nobody needs (the macOS permission, preparing Linux launchers), never to skip a move.
pub fn cic_installed() -> Option<bool> {
    let mut seen = false;
    for root in profile_dirs() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_channel_and_packaging_is_looked_at() {
        let all = profile_dirs();
        let there = |end: &str| all.iter().any(|d| d.ends_with(end));
        if cfg!(target_os = "linux") {
            assert!(there(".var/app/com.google.Chrome/config/google-chrome"));
            assert!(there("google-chrome-beta") && there("snap/chromium/common/chromium"));
        } else if cfg!(windows) {
            assert!(there("Google/Chrome Beta/User Data") && there("Chromium/User Data"));
        } else {
            assert!(there("Google/Chrome Canary"));
        }
    }
}
