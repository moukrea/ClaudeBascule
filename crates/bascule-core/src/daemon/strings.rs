//! Notification strings in the six languages, and the time as they show it.

/// Notification strings in the six languages; {n}, {a}, {t} are filled by the caller.
pub(crate) fn tr(lang: &str, key: &str) -> String {
    let row: [&str; 6] = match key {
        "switched" => [
            "Claude account switched",
            "Compte Claude changé",
            "Claude-Konto gewechselt",
            "Cuenta de Claude cambiada",
            "Account Claude cambiato",
            "Conta Claude trocada",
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
        "limit_taken_auto" => [
            "Usage limit: Claude Bascule takes it on. This session resumes on its own once an account has room.",
            "Limite d'usage : Claude Bascule s'en occupe. Cette session repart toute seule dès qu'un compte a de la place.",
            "Nutzungslimit: Claude Bascule kümmert sich darum. Diese Sitzung läuft von selbst weiter, sobald ein Konto Platz hat.",
            "Límite de uso: Claude Bascule se ocupa. Esta sesión se reanuda sola en cuanto una cuenta tenga margen.",
            "Limite di utilizzo: se ne occupa Claude Bascule. Questa sessione riprende da sola appena un account ha spazio.",
            "Limite de utilização: o Claude Bascule trata disso. Esta sessão retoma sozinha assim que uma conta tenha margem.",
        ],
        "limit_taken_app" => [
            "Usage limit: Claude Bascule takes it on. It offers this session for resuming once an account has room.",
            "Limite d'usage : Claude Bascule s'en occupe. Il propose de relancer cette session dès qu'un compte a de la place.",
            "Nutzungslimit: Claude Bascule kümmert sich darum. Es bietet diese Sitzung zum Fortsetzen an, sobald ein Konto Platz hat.",
            "Límite de uso: Claude Bascule se ocupa. Propone reanudar esta sesión en cuanto una cuenta tenga margen.",
            "Limite di utilizzo: se ne occupa Claude Bascule. Propone di riprendere questa sessione appena un account ha spazio.",
            "Limite de utilização: o Claude Bascule trata disso. Propõe retomar esta sessão assim que uma conta tenha margem.",
        ],
        "service_away" => [
            "Claude Bascule is not running on this computer any more: this session will not resume on its own.",
            "Claude Bascule ne tourne plus sur cet ordinateur : cette session ne repartira pas toute seule.",
            "Claude Bascule läuft auf diesem Rechner nicht mehr: Diese Sitzung läuft nicht von selbst weiter.",
            "Claude Bascule ya no se está ejecutando en este ordenador: esta sesión no se reanudará sola.",
            "Claude Bascule non è più in esecuzione su questo computer: questa sessione non riprenderà da sola.",
            "O Claude Bascule já não está em execução neste computador: esta sessão não retoma sozinha.",
        ],
        "held_busy" => [
            "the session is busy: the message goes once it is free",
            "la session est occupée : le message part dès qu'elle est libre",
            "die Sitzung ist beschäftigt: die Nachricht geht, sobald sie frei ist",
            "la sesión está ocupada: el mensaje se envía en cuanto quede libre",
            "la sessione è occupata: il messaggio parte appena è libera",
            "a sessão está ocupada: a mensagem segue assim que ficar livre",
        ],
        "held_typing" => [
            "someone is typing in the session: the message goes after them",
            "quelqu'un écrit dans la session : le message part ensuite",
            "in der Sitzung tippt jemand: die Nachricht geht danach",
            "alguien está escribiendo en la sesión: el mensaje se envía después",
            "qualcuno sta scrivendo nella sessione: il messaggio parte dopo",
            "alguém está a escrever na sessão: a mensagem segue depois",
        ],
        "again_at" => [
            "tried again at {t}",
            "nouvel essai à {t}",
            "neuer Versuch um {t}",
            "nuevo intento a las {t}",
            "nuovo tentativo alle {t}",
            "nova tentativa às {t}",
        ],
        "no_answer" => [
            "the session does not answer",
            "la session ne répond pas",
            "die Sitzung antwortet nicht",
            "la sesión no responde",
            "la sessione non risponde",
            "a sessão não responde",
        ],
        "api_error" => [
            "the turn stopped on an API error",
            "le tour s'est arrêté sur une erreur de l'API",
            "der Durchgang endete mit einem API-Fehler",
            "el turno se detuvo por un error de la API",
            "il turno si è fermato per un errore dell'API",
            "o turno parou com um erro da API",
        ],
        "auto_send_title" => [
            "Stopped sessions now resume on their own",
            "Les sessions arrêtées repartent maintenant toutes seules",
            "Gestoppte Sitzungen laufen jetzt von selbst weiter",
            "Las sesiones detenidas ahora se reanudan solas",
            "Le sessioni fermate ora riprendono da sole",
            "As sessões paradas agora retomam sozinhas",
        ],
        "auto_send_body" => [
            "After a usage limit, Claude Bascule sends them the resume message without asking. To be asked again: Settings → Resume.",
            "Après une limite d'usage, Claude Bascule leur envoie le message de reprise sans demander. Pour qu'il demande : Réglages → Reprise.",
            "Nach einem Nutzungslimit sendet Claude Bascule ihnen die Nachricht zum Fortsetzen ohne Rückfrage. Wieder fragen lassen: Einstellungen → Fortsetzen.",
            "Tras un límite de uso, Claude Bascule les envía el mensaje de reanudación sin preguntar. Para que pregunte: Ajustes → Reanudación.",
            "Dopo un limite di utilizzo, Claude Bascule invia loro il messaggio di ripresa senza chiedere. Per farlo chiedere: Impostazioni → Ripresa.",
            "Após um limite de utilização, o Claude Bascule envia-lhes a mensagem de retoma sem perguntar. Para que pergunte: Definições → Retoma.",
        ],
        "resume_stuck" => [
            "Sessions that did not resume: {n}",
            "Sessions qui ne sont pas reparties : {n}",
            "Nicht fortgesetzte Sitzungen: {n}",
            "Sesiones que no se reanudaron: {n}",
            "Sessioni che non sono ripartite: {n}",
            "Sessões que não retomaram: {n}",
        ],
        "mod_installed_title" => [
            "Claude Bascule now sees your Claude Code sessions",
            "Claude Bascule voit maintenant vos sessions Claude Code",
            "Claude Bascule sieht jetzt Ihre Claude-Code-Sitzungen",
            "Claude Bascule ya ve tus sesiones de Claude Code",
            "Claude Bascule ora vede le tue sessioni di Claude Code",
            "O Claude Bascule já vê as suas sessões do Claude Code",
        ],
        "mod_installed_body" => [
            "It installed its mod in Claude Code, to resume a session a usage limit stopped. To remove it: Settings → Claude Code.",
            "Il a installé son mod dans Claude Code, pour relancer une session arrêtée par une limite d'usage. Pour le retirer : Réglages → Claude Code.",
            "Es hat seinen Mod in Claude Code installiert, um eine vom Nutzungslimit gestoppte Sitzung fortzusetzen. Entfernen: Einstellungen → Claude Code.",
            "Ha instalado su mod en Claude Code para reanudar una sesión detenida por un límite de uso. Para quitarlo: Ajustes → Claude Code.",
            "Ha installato il suo mod in Claude Code, per riprendere una sessione fermata da un limite di utilizzo. Per rimuoverlo: Impostazioni → Claude Code.",
            "Instalou o seu mod no Claude Code, para retomar uma sessão parada por um limite de utilização. Para o remover: Definições → Claude Code.",
        ],
        "mod_refused_title" => [
            "Claude Bascule cannot see your Claude Code sessions",
            "Claude Bascule ne peut pas voir vos sessions Claude Code",
            "Claude Bascule kann Ihre Claude-Code-Sitzungen nicht sehen",
            "Claude Bascule no puede ver tus sesiones de Claude Code",
            "Claude Bascule non può vedere le tue sessioni di Claude Code",
            "O Claude Bascule não consegue ver as suas sessões do Claude Code",
        ],
        "mod_refused_body" => [
            "Claude Code refused its mod: {e}. A session a usage limit stops will not resume on its own.",
            "Claude Code a refusé son mod : {e}. Une session arrêtée par une limite d'usage ne repartira pas toute seule.",
            "Claude Code hat seinen Mod abgelehnt: {e}. Eine vom Nutzungslimit gestoppte Sitzung läuft nicht von selbst weiter.",
            "Claude Code ha rechazado su mod: {e}. Una sesión detenida por un límite de uso no se reanudará sola.",
            "Claude Code ha rifiutato il suo mod: {e}. Una sessione fermata da un limite di utilizzo non riprenderà da sola.",
            "O Claude Code recusou o seu mod: {e}. Uma sessão parada por um limite de utilização não retoma sozinha.",
        ],
        "mod_broken_title" => [
            "Claude Code cannot load Claude Bascule's mod",
            "Claude Code ne peut pas charger le mod de Claude Bascule",
            "Claude Code kann den Mod von Claude Bascule nicht laden",
            "Claude Code no puede cargar el mod de Claude Bascule",
            "Claude Code non può caricare il mod di Claude Bascule",
            "O Claude Code não consegue carregar o mod do Claude Bascule",
        ],
        "mod_broken_body" => [
            "New sessions are not seen, nor resumed after a usage limit, until an update of Claude Bascule: {e}",
            "Les nouvelles sessions ne sont ni vues ni relancées après une limite d'usage, jusqu'à une mise à jour de Claude Bascule : {e}",
            "Neue Sitzungen werden bis zu einem Update von Claude Bascule weder gesehen noch nach einem Nutzungslimit fortgesetzt: {e}",
            "Las sesiones nuevas no se ven ni se reanudan tras un límite de uso hasta que se actualice Claude Bascule: {e}",
            "Le nuove sessioni non sono viste né riprese dopo un limite di utilizzo, fino a un aggiornamento di Claude Bascule: {e}",
            "As novas sessões não são vistas nem retomadas após um limite de utilização, até uma atualização do Claude Bascule: {e}",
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

/// What a limit Claude Bascule takes on is answered with before it is known how: the message, and
/// the text for Claude Code's usage-limit menu.
pub(crate) fn limit_taken(s: &crate::config::Settings) -> (String, String) {
    let lang = s.lang();
    let next = if s.auto_send {
        "limit_taken_auto"
    } else {
        "limit_taken_app"
    };
    let text = tr(&lang, next);
    let menu = format!("{text} {}", tr(&lang, "limit_menu_hint"));
    (text, menu)
}

pub(crate) fn hhmm(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default()
}
