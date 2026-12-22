//! Notification strings in the six languages, and the time as they show it.

/// Notification strings in the six languages; {n}, {a}, {t} are filled by the caller.
pub(super) fn tr(lang: &str, key: &str) -> String {
    let row: [&str; 6] = match key {
        "switched" => [
            "Claude account switched",
            "Compte Claude changé",
            "Claude-Konto gewechselt",
            "Cuenta de Claude cambiada",
            "Account Claude cambiato",
            "Conta Claude trocada",
        ],
        "switched_asks" => [
            "Each open session asks before it goes on with this account.",
            "Chaque session ouverte demande avant de continuer avec ce compte.",
            "Jede offene Sitzung fragt nach, bevor sie mit diesem Konto weitermacht.",
            "Cada sesión abierta pregunta antes de seguir con esta cuenta.",
            "Ogni sessione aperta chiede prima di continuare con questo account.",
            "Cada sessão aberta pergunta antes de continuar com esta conta.",
        ],
        "open" => ["Open", "Ouvrir", "Öffnen", "Abrir", "Apri", "Abrir"],
        "cic_sign_in_once_body" => [
            "Sign {a} in to claude.ai once in Chrome (its saved session is missing or no longer accepted). Claude Bascule then moves Claude in Chrome by itself.",
            "Connectez {a} une fois à claude.ai dans Chrome (sa session enregistrée manque ou n'est plus acceptée). Claude Bascule bascule ensuite Claude in Chrome tout seul.",
            "Melden Sie {a} einmal in Chrome bei claude.ai an (die gespeicherte Sitzung fehlt oder wird nicht mehr akzeptiert). Danach wechselt Claude Bascule Claude in Chrome selbst.",
            "Inicia sesión con {a} una vez en claude.ai en Chrome (su sesión guardada falta o ya no se acepta). Después Claude Bascule cambia Claude in Chrome solo.",
            "Accedi con {a} una volta a claude.ai in Chrome (la sessione salvata manca o non è più accettata). Poi Claude Bascule sposta da solo Claude in Chrome.",
            "Inicie sessão com {a} uma vez no claude.ai no Chrome (a sessão guardada falta ou já não é aceite). Depois o Claude Bascule muda o Claude in Chrome sozinho.",
        ],
        "renew_sign_in_title" => [
            "claude.ai: sign in once",
            "claude.ai : une connexion",
            "claude.ai: einmal anmelden",
            "claude.ai: inicia sesión una vez",
            "claude.ai: accedi una volta",
            "claude.ai: inicie sessão uma vez",
        ],
        "renew_sign_in_body" => [
            "Sign {a} in to claude.ai once in Chrome (its saved session is missing or no longer accepted). Claude Bascule then renews its Claude Code sign-in by itself.",
            "Connectez {a} une fois à claude.ai dans Chrome (sa session enregistrée manque ou n'est plus acceptée). Claude Bascule renouvelle ensuite sa connexion Claude Code tout seul.",
            "Melden Sie {a} einmal in Chrome bei claude.ai an (die gespeicherte Sitzung fehlt oder wird nicht mehr akzeptiert). Danach erneuert Claude Bascule seine Claude-Code-Anmeldung selbst.",
            "Inicia sesión con {a} una vez en claude.ai en Chrome (su sesión guardada falta o ya no se acepta). Después Claude Bascule renueva solo su sesión de Claude Code.",
            "Accedi con {a} una volta a claude.ai in Chrome (la sessione salvata manca o non è più accettata). Poi Claude Bascule rinnova da solo il suo accesso a Claude Code.",
            "Inicie sessão com {a} uma vez no claude.ai no Chrome (a sessão guardada falta ou já não é aceite). Depois o Claude Bascule renova sozinho a sessão do Claude Code.",
        ],
        "cic_permission_title" => [
            "Claude in Chrome: one permission",
            "Claude in Chrome : une autorisation",
            "Claude in Chrome: eine Berechtigung",
            "Claude in Chrome: un permiso",
            "Claude in Chrome: un'autorizzazione",
            "Claude in Chrome: uma permissão",
        ],
        "cic_permission_body" => [
            "Allow Claude Bascule once in System Settings → Privacy & Security → Accessibility: Claude in Chrome then follows each switch by itself.",
            "Autorisez Claude Bascule une fois dans Réglages Système → Confidentialité et sécurité → Accessibilité : Claude in Chrome suit ensuite chaque bascule toute seule.",
            "Erlauben Sie Claude Bascule einmal in Systemeinstellungen → Datenschutz & Sicherheit → Bedienungshilfen: Danach folgt Claude in Chrome jedem Wechsel selbst.",
            "Permite Claude Bascule una vez en Ajustes del Sistema → Privacidad y seguridad → Accesibilidad: después Claude in Chrome sigue cada cambio sola.",
            "Consenti Claude Bascule una volta in Impostazioni di Sistema → Privacy e sicurezza → Accessibilità: poi Claude in Chrome segue ogni cambio da sola.",
            "Permita o Claude Bascule uma vez em Definições do Sistema → Privacidade e segurança → Acessibilidade: depois o Claude in Chrome segue cada troca sozinho.",
        ],
        "cic_sign_in_title" => [
            "claude.ai: sign in to finish",
            "claude.ai : connexion pour terminer",
            "claude.ai: zum Abschließen anmelden",
            "claude.ai: inicia sesión para terminar",
            "claude.ai: accedi per finire",
            "claude.ai: inicie sessão para terminar",
        ],
        "cic_sign_in_body" => [
            "claude.ai is signed out in Chrome: sign in to {a} in the tab that opened. Claude Bascule then moves Claude in Chrome by itself.",
            "claude.ai est déconnecté dans Chrome : connectez {a} dans l'onglet ouvert. Claude Bascule bascule ensuite Claude in Chrome tout seul.",
            "claude.ai ist in Chrome abgemeldet: Melden Sie {a} im geöffneten Tab an. Danach wechselt Claude Bascule Claude in Chrome selbst.",
            "claude.ai no tiene sesión en Chrome: inicia sesión con {a} en la pestaña abierta. Claude Bascule cambia después Claude in Chrome solo.",
            "claude.ai è disconnesso in Chrome: accedi con {a} nella scheda aperta. Poi Claude Bascule sposta da solo Claude in Chrome.",
            "O claude.ai está sem sessão no Chrome: inicie sessão com {a} no separador aberto. Depois o Claude Bascule muda o Claude in Chrome sozinho.",
        ],
        "art_title" => [
            "Artifacts republished",
            "Artifacts republiés",
            "Artefakte neu veröffentlicht",
            "Artefactos republicados",
            "Artefatti ripubblicati",
            "Artefactos republicados",
        ],
        "art_body" => [
            "{n} of the open sessions' pages are now on {a} too.",
            "{n} pages des sessions ouvertes sont aussi sur {a}.",
            "{n} Seiten der offenen Sitzungen sind jetzt auch auf {a}.",
            "{n} páginas de las sesiones abiertas están ahora también en {a}.",
            "{n} pagine delle sessioni aperte sono ora anche su {a}.",
            "{n} páginas das sessões abertas estão agora também em {a}.",
        ],
        "art_failed" => [
            "Artifacts not republished",
            "Artifacts non republiés",
            "Artefakte nicht neu veröffentlicht",
            "Artefactos no republicados",
            "Artefatti non ripubblicati",
            "Artefactos não republicados",
        ],
        "resume_one" => [
            "1 session to resume",
            "1 session à relancer",
            "1 Sitzung fortzusetzen",
            "1 sesión por reanudar",
            "1 sessione da riprendere",
            "1 sessão por retomar",
        ],
        "resume_other" => [
            "{n} sessions to resume",
            "{n} sessions à relancer",
            "{n} Sitzungen fortzusetzen",
            "{n} sesiones por reanudar",
            "{n} sessioni da riprendere",
            "{n} sessões por retomar",
        ],
        "all_out" => [
            "No account left.",
            "Plus aucun compte disponible.",
            "Kein Konto mehr verfügbar.",
            "No queda ninguna cuenta.",
            "Nessun account disponibile.",
            "Nenhuma conta disponível.",
        ],
        "back_at" => [
            "Next back: {a} at {t}.",
            "Retour prévu : {a} à {t}.",
            "Zurück: {a} um {t}.",
            "Vuelta prevista: {a} a las {t}.",
            "Ritorno previsto: {a} alle {t}.",
            "Regresso previsto: {a} às {t}.",
        ],
        "offered" => [
            "Offered reset available: {a}.",
            "Reset offert disponible : {a}.",
            "Angebotener Reset verfügbar: {a}.",
            "Reinicio ofrecido disponible: {a}.",
            "Reset offerto disponibile: {a}.",
            "Reposição oferecida disponível: {a}.",
        ],
        "not_connected" => [
            "the session is no longer connected",
            "la session n'est plus connectée",
            "die Sitzung ist nicht mehr verbunden",
            "la sesión ya no está conectada",
            "la sessione non è più collegata",
            "a sessão já não está ligada",
        ],
        "limit_switched" => [
            "Usage limit: Claude Bascule switched to {a}.",
            "Limite d'usage : Claude Bascule est passé sur {a}.",
            "Nutzungslimit: Claude Bascule hat zu {a} gewechselt.",
            "Límite de uso: Claude Bascule ha cambiado a {a}.",
            "Limite di utilizzo: Claude Bascule è passato a {a}.",
            "Limite de utilização: o Claude Bascule mudou para {a}.",
        ],
        "limit_resume_auto" => [
            "This session resumes on its own.",
            "Cette session va repartir toute seule.",
            "Diese Sitzung läuft von selbst weiter.",
            "Esta sesión se reanuda sola.",
            "Questa sessione riprende da sola.",
            "Esta sessão retoma sozinha.",
        ],
        "limit_resume_app" => [
            "Resume it from Claude Bascule.",
            "Relancez-la depuis Claude Bascule.",
            "Setzen Sie sie in Claude Bascule fort.",
            "Reanúdala desde Claude Bascule.",
            "Riprendila da Claude Bascule.",
            "Retome-a a partir do Claude Bascule.",
        ],
        "not_restarted" => [
            "the session did not restart",
            "la session n'est pas repartie",
            "die Sitzung lief nicht wieder an",
            "la sesión no se reanudó",
            "la sessione non è ripartita",
            "a sessão não retomou",
        ],
        "limit_menu_hint" => [
            "Claude Code's own choices: /rate-limit-options.",
            "Les choix de Claude Code : /rate-limit-options.",
            "Die Optionen von Claude Code: /rate-limit-options.",
            "Las opciones de Claude Code: /rate-limit-options.",
            "Le opzioni di Claude Code: /rate-limit-options.",
            "As opções do Claude Code: /rate-limit-options.",
        ],
        "limit_menu_open" => [
            "Claude Code's usage-limit menu is open: once it is closed, the message goes by itself",
            "le menu de limite d'usage de Claude Code est ouvert : dès qu'il est fermé, le message part tout seul",
            "das Nutzungslimit-Menü von Claude Code ist offen: sobald es geschlossen ist, geht die Nachricht von selbst",
            "el menú de límite de uso de Claude Code está abierto: en cuanto se cierre, el mensaje se envía solo",
            "il menu del limite di utilizzo di Claude Code è aperto: appena viene chiuso, il messaggio parte da solo",
            "o menu de limite de utilização do Claude Code está aberto: assim que for fechado, a mensagem segue sozinha",
        ],
        _ => [key; 6],
    };
    let i = crate::config::LANGUAGES
        .iter()
        .position(|l| *l == lang)
        .unwrap_or(0);
    row[i].to_string()
}

pub(super) fn hhmm(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}
