//! User interface strings: one table, English (default) and Italian. Product and protocol names
//! (tia-mcp, MCP, TIA Portal, Openness, PLCSIM) stay in English in both.
//!
//! Placeholders are `{name}` and are filled by [`fill`]. Counted sentences come in a `...One` and a
//! `...Many` variant, picked by [`plural`].

use serde::{Deserialize, Serialize};

/// Interface language. English unless the user picks another one in the settings (the Windows
/// display language is not followed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    #[default]
    En,
    It,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::En, Lang::It];

    pub fn label(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::It => "Italiano",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::It => "it",
        }
    }

    pub fn parse(s: &str) -> Option<Lang> {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" | "eng" | "english" => Some(Lang::En),
            "it" | "ita" | "italiano" => Some(Lang::It),
            _ => None,
        }
    }
}

macro_rules! strings {
    ($($key:ident => $en:expr, $it:expr;)*) => {
        /// A string of the interface.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum S { $($key,)* }

        impl S {
            pub const ALL: &'static [S] = &[$(S::$key,)*];

            /// The text in `lang`.
            pub fn get(self, lang: Lang) -> &'static str {
                match (self, lang) {
                    $((S::$key, Lang::En) => $en, (S::$key, Lang::It) => $it,)*
                }
            }
        }
    };
}

strings! {
    AppTitle => "tia-mcp - control panel", "tia-mcp - pannello di controllo";
    TabServers => "Servers", "Server";
    TabSetup => "Guided setup", "Installazione guidata";
    TabLog => "Log", "Log";
    TabSettings => "Settings", "Impostazioni";

    // Tray
    TrayOpen => "Open panel", "Apri pannello";
    TraySetup => "Guided setup...", "Installazione guidata...";
    TrayShowLog => "Show log", "Mostra log";
    TrayOpenProjects => "Open projects folder", "Apri cartella progetti";
    TrayAutostart => "Start with Windows", "Avvia con Windows";
    TrayNotifications => "Notifications", "Notifiche";
    TrayQuit => "Quit", "Esci";
    TrayNone => "tia-mcp: no server running", "tia-mcp: nessun server in esecuzione";
    TrayCount => "tia-mcp: {n} server(s) running", "tia-mcp: {n} server in esecuzione";
    TrayAttention => "tia-mcp: your action is needed", "tia-mcp: serve il tuo intervento";

    // Summary bar
    SumNone => "No server running", "Nessun server attivo";
    SumOk => "All good", "Tutto ok";
    SumWorking => "Working", "Al lavoro";
    SumAttentionOne => "{n} server needs you", "{n} server aspetta te";
    SumAttentionMany => "{n} servers need you", "{n} server aspettano te";
    SumProblemOne => "{n} server has a problem", "{n} server ha un problema";
    SumProblemMany => "{n} servers have a problem", "{n} server hanno un problema";
    SumStaleOne => "{n} server is not responding", "{n} server non risponde";
    SumStaleMany => "{n} servers are not responding", "{n} server non rispondono";
    SumGoneOne => "{n} server has ended without cleaning up (orphan)", "{n} server terminato senza pulizia (orfano)";
    SumGoneMany => "{n} servers have ended without cleaning up (orphans)", "{n} server terminati senza pulizia (orfani)";
    SumCountOne => "{n} server running", "{n} server attivo";
    SumCountMany => "{n} servers running", "{n} server attivi";
    SumNoneHint => "Start your coding agent to start one", "Avvia il tuo coding agent per avviarne uno";

    // Empty state
    EmptyTitle => "No tia-mcp server is running", "Nessun server tia-mcp in esecuzione";
    EmptyBody => "Start your coding agent (Claude Code, Cursor, VS Code, Codex, Gemini): it starts tia-mcp by itself and the server shows up here within a second.",
        "Avvia il tuo coding agent (Claude Code, Cursor, VS Code, Codex, Gemini): avvia tia-mcp da solo e il server compare qui entro un secondo.";
    EmptyHint => "Not connected to tia-mcp yet?", "Non ancora collegato a tia-mcp?";
    EmptySetup => "Open the guided setup", "Apri l'installazione guidata";
    StatusFolder => "Status folder: {path}", "Cartella di stato: {path}";

    // Server card
    ServerTitle => "Server PID {pid}", "Server PID {pid}";
    UnknownClient => "unknown agent", "agente sconosciuto";
    CardSub => "PID {pid} · running for {t}", "PID {pid} · attivo da {t}";
    Uptime => "running for {t}", "attivo da {t}";
    BadgeReadonly => "Read only", "Sola lettura";
    BadgeEdit => "Edit", "Modifica";
    BadgeOnline => "Online", "Online";
    BadgeStale => "Not responding", "Non risponde";
    BadgeUnsaved => "Unsaved changes", "Modifiche non salvate";
    BadgeSaved => "Saved", "Salvato";
    WBadgeNone => "Worker idle", "Worker in attesa";
    WBadgeStarting => "Worker starting", "Worker in avvio";
    WBadgeReady => "Worker ready", "Worker pronto";
    WBadgeWorking => "Worker working", "Worker al lavoro";
    WBadgeBusy => "Worker busy", "Worker occupato";
    WBadgeDegraded => "Worker degraded", "Worker degradato";
    WBadgeDead => "Worker stopped", "Worker terminato";
    WBadgeUnavailable => "No worker", "Nessun worker";
    WBadgeUnknown => "Worker: {state}", "Worker: {state}";
    TiaBadgeOff => "TIA not connected", "TIA non collegato";
    TiaBadgeUi => "TIA {pid} · UI", "TIA {pid} · con UI";
    TiaBadgeNoUi => "TIA {pid} · no UI", "TIA {pid} · senza UI";
    TiaBadge => "TIA {pid}", "TIA {pid}";
    NowLabel => "Now", "Ora";
    NowIdle => "Idle · waiting for the agent", "Inattivo · in attesa dell'agente";
    NowCall => "Running {tool} · {action} ({t})", "In esecuzione {tool} · {action} (da {t})";
    NowCallMore => " and {n} more", " e altre {n}";
    NowExport => "Exporting {plc} · {done} of {total} blocks", "Export di {plc} · {done} di {total} blocchi";
    NowExportEta => "{pct}% · about {t} left", "{pct}% · mancano circa {t}";
    NowExportPct => "{pct}%", "{pct}%";
    NowExportEstimating => "{pct}% · estimating the time left", "{pct}% · stima del tempo in corso";
    ProjectLabel => "Project", "Progetto";
    CopyPath => "Copy path", "Copia percorso";
    Copied => "Copied", "Copiato";
    TechDetails => "Technical details", "Dettagli tecnici";
    Details => "Details", "Dettagli";
    FieldClient => "Coding agent", "Coding agent";
    FieldPid => "Process", "Processo";
    FieldVersion => "tia-mcp version", "Versione tia-mcp";
    FieldMode => "Mode", "Modalità";
    FieldStrategy => "Strategy", "Strategia";
    FieldWorker => "Worker", "Worker";
    FieldTia => "TIA Portal", "TIA Portal";
    FieldProject => "Project", "Progetto";
    FieldExport => "Export", "Export";
    FieldPlcsim => "PLCSIM", "PLCSIM";
    FieldCalls => "Calls", "Chiamate";
    FieldLastError => "Last error", "Ultimo errore";
    FieldRoots => "Allowed folders", "Cartelle consentite";
    FieldData => "Data folder", "Cartella dati";
    TiaNotConnected => "not connected", "non collegato";
    TiaLaunched => "launched by the server, PID {pid}", "avviato dal server, PID {pid}";
    TiaAttached => "attached to a running TIA, PID {pid}", "collegato a un TIA già aperto, PID {pid}";
    TiaUiYes => "with user interface", "con interfaccia";
    TiaUiNo => "without user interface", "senza interfaccia";
    NoProject => "no project open", "nessun progetto aperto";
    Unsaved => "UNSAVED changes", "modifiche NON salvate";
    Saved => "no unsaved changes", "nessuna modifica da salvare";
    ExportRunning => "{plc}: {done}/{total} blocks ({phase}){eta}", "{plc}: {done}/{total} blocchi ({phase}){eta}";
    ExportDone => "{plc}: finished ({done} blocks)", "{plc}: completato ({done} blocchi)";
    ExportEta => ", about {t} left", ", mancano circa {t}";
    NoPlcsim => "no instance started by the server", "nessuna istanza avviata dal server";
    CallsLine => "{total} total, {failed} failed, {running} running", "{total} totali, {failed} fallite, {running} in corso";
    RunningCall => "running: {tool} {action} (for {t})", "in corso: {tool} {action} (da {t})";
    ErrorAgo => "{code} ({t} ago): {msg}", "{code} ({t} fa): {msg}";
    Stale => "The server has not updated its status for {t}: stuck or ended.", "Il server non aggiorna lo stato da {t}: bloccato o terminato.";
    Unreadable => "Status file not readable: {err}", "File di stato non leggibile: {err}";
    ActShowLog => "Show log", "Mostra log";
    ActOpenProjects => "Open projects folder", "Apri cartella progetti";
    ActOpenData => "Open data folder", "Apri cartella dati";

    // Worker states (details)
    WorkerNone => "not started yet (starts with the first TIA action)", "non ancora avviato (parte alla prima azione su TIA)";
    WorkerStarting => "starting", "in avvio";
    WorkerReady => "ready", "pronto";
    WorkerWorking => "working", "al lavoro";
    WorkerBusy => "busy: {detail} is still running in TIA", "occupato: {detail} è ancora in esecuzione in TIA";
    WorkerDegraded => "degraded: {detail}", "degradato: {detail}";
    WorkerDead => "ended: {detail}", "terminato: {detail}";
    WorkerUnavailable => "no worker installed: {detail}", "nessun worker installato: {detail}";
    WorkerUnknown => "unknown state ({state})", "stato sconosciuto ({state})";

    // Modes / strategies
    ModeReadonly => "read only", "sola lettura";
    ModeEdit => "edit", "modifica";
    ModeOnline => "online (download)", "online (download)";
    StrategyDirect => "direct (open project, Undo in TIA)", "diretta (progetto aperto, Annulla in TIA)";
    StrategyCopy => "working copy", "copia di lavoro";

    // Attention / notifications
    AttnApprovalTitle => "TIA Portal asks for the Openness approval", "TIA Portal chiede l'approvazione Openness";
    AttnApprovalBody => "Confirm the access in the TIA Portal window (\"Yes\" or \"Yes to all\").", "Conferma l'accesso nella finestra di TIA Portal (\"Sì\" o \"Sì a tutti\").";
    AttnDialogTitle => "A TIA Portal dialog blocks the work", "Una finestra di TIA Portal blocca il lavoro";
    AttnDialogBody => "Answer the dialog open in TIA Portal, then the agent can retry.", "Rispondi alla finestra aperta in TIA Portal, poi l'agente può riprovare.";
    AttnConfirmTitle => "The agent asks for a confirmation", "L'agente chiede una conferma";
    AttnConfirmBody => "An action that deletes or overwrites waits for your confirmation: answer in the coding agent's chat.", "Un'azione che cancella o sovrascrive attende la tua conferma: rispondi nella chat del coding agent.";
    AttnTokenTitle => "A confirmation token is needed", "Serve un token di conferma";
    AttnTokenBody => "An online action (download) needs your explicit consent: answer in the coding agent's chat.", "Un'azione online (download) richiede il tuo consenso esplicito: rispondi nella chat del coding agent.";
    AttnPasswordTitle => "TIA Portal asks for a PLC password", "TIA Portal chiede una password del PLC";
    AttnPasswordBody => "Type it in the tia-mcp password window (it stays on top of the other windows). This panel never sees or stores passwords.", "Digitala nella finestra password di tia-mcp (resta sopra le altre finestre). Il pannello non vede né memorizza password.";
    AttnPasswordClick => "Click to bring the password window to the front.", "Fai clic per portare in primo piano la finestra della password.";
    AttnPasswordWaitTitle => "This call may ask for a PLC password", "Questa chiamata può chiedere una password del PLC";
    AttnPasswordWaitBody => "If TIA Portal asks for one, the tia-mcp password window opens and you get a notification. Nothing to do now.", "Se TIA Portal la chiede, si apre la finestra password di tia-mcp e ricevi una notifica. Per ora non serve fare nulla.";
    AttnPasswordRequiredTitle => "TIA Portal needs a PLC password", "TIA Portal ha bisogno di una password del PLC";
    AttnPasswordRequiredBody => "The call stopped because no password was entered. Ask the agent to repeat it with interactive_password, then type the password in the tia-mcp window that opens.", "La chiamata si è fermata perché non è stata inserita una password. Chiedi all'agente di ripeterla con interactive_password, poi digita la password nella finestra tia-mcp che si apre.";
    BtnShowPasswordWindow => "Show password window", "Mostra finestra password";
    AttnOtherTitle => "The tia-mcp server needs your action", "Il server tia-mcp chiede il tuo intervento";
    AttnOtherBody => "Look at the coding agent's chat and at TIA Portal.", "Guarda la chat del coding agent e TIA Portal.";
    AttnFrom => "Server PID {pid} ({client})", "Server PID {pid} ({client})";

    // Setup
    SetupIntro => "Checks this PC, installs the worker and connects your coding agent to tia-mcp. Nothing is written until you press \"Write configuration\" or \"Update worker\".",
        "Controlla il PC, installa il worker e collega il tuo coding agent a tia-mcp. Le modifiche vengono scritte solo quando premi \"Scrivi configurazione\" o \"Aggiorna worker\".";
    SetupServerExe => "Server: {path}", "Server: {path}";
    SetupServerMissing => "tia-mcp.exe not found next to this app: {path}", "tia-mcp.exe non trovato accanto a questa app: {path}";
    StepChecks => "Checks", "Controlli";
    StepAgent => "Agent", "Agente";
    StepFolders => "Folders", "Cartelle";
    StepMode => "Mode", "Modalità";
    StepStrategy => "Strategy", "Strategia";
    StepReview => "Review", "Anteprima";
    StepFinish => "Finish", "Fine";
    StepOf => "Step {n} of {total}", "Passo {n} di {total}";
    Step1Title => "System checks", "Controlli di sistema";
    Step1Desc => "tia-mcp needs TIA Portal with Openness, the worker and your user in the Openness group. The checks change nothing.",
        "tia-mcp ha bisogno di TIA Portal con Openness, del worker e del tuo utente nel gruppo Openness. I controlli non modificano nulla.";
    Step2Title => "Which coding agent do you use?", "Quale coding agent usi?";
    Step2Desc => "tia-mcp is added to its MCP configuration as the server \"tia\".", "tia-mcp viene aggiunto alla sua configurazione MCP come server \"tia\".";
    Step3Title => "Where are your TIA projects?", "Dove sono i tuoi progetti TIA?";
    Step3Desc => "The agent can only open projects inside these folders.", "L'agente può aprire solo progetti dentro queste cartelle.";
    Step4Title => "What may the agent do?", "Cosa può fare l'agente?";
    Step4Desc => "You can change this later by running the setup again.", "Puoi cambiarlo in seguito rieseguendo l'installazione.";
    Step5Title => "How are changes made?", "Come vengono fatte le modifiche?";
    Step5Desc => "Only matters in the edit and online modes.", "Conta solo nelle modalità modifica e online.";
    Step6Title => "Review and write the configuration", "Controlla e scrivi la configurazione";
    Step6Desc => "This is exactly what will be written. Existing entries of other servers are kept.", "Ecco esattamente cosa verrà scritto. Le voci degli altri server restano.";
    Step7Title => "You are ready", "Tutto pronto";
    Back => "Back", "Indietro";
    Next => "Next", "Avanti";
    Recommended => "Recommended", "Consigliata";
    RunChecks => "Run the checks again", "Esegui di nuovo i controlli";
    Checking => "Checking...", "Controllo in corso...";
    ChecksSummary => "{ok} passed · {warn} warnings · {fail} problems", "{ok} superati · {warn} avvisi · {fail} problemi";
    UpdateWorker => "Update worker", "Aggiorna worker";
    UpdateHost => "Also replace the host executable (TIA will ask for the Openness approval again)", "Sostituisci anche l'eseguibile host (TIA chiederà di nuovo l'approvazione Openness)";
    ScopeLabel => "Where to write it", "Dove scriverla";
    ScopeProject => "Project (file in the project folder)", "Progetto (file nella cartella del progetto)";
    ScopeUser => "User (all projects)", "Utente (vale per tutti i progetti)";
    ProjectDir => "Agent project folder", "Cartella del progetto dell'agente";
    Choose => "Choose...", "Scegli...";
    RootsDefault => "None chosen: the default TIA folder (Documents\\Automation) applies.", "Nessuna scelta: vale la cartella predefinita di TIA (Documenti\\Automation).";
    AddFolders => "Add folders...", "Aggiungi cartelle...";
    Remove => "Remove", "Rimuovi";
    ModeReadonlyTitle => "Read only", "Sola lettura";
    ModeEditTitle => "Edit", "Modifica";
    ModeOnlineTitle => "Online", "Online";
    ModeReadonlyHelp => "The agent only reads (recommended to start).", "L'agente legge soltanto (consigliata per iniziare).";
    ModeEditHelp => "The agent may change blocks, tags, hardware.", "L'agente può modificare blocchi, variabili, hardware.";
    ModeOnlineHelp => "Like edit, plus compare and download to allowed PLCs / PLCSIM.", "Come modifica, più confronto e download verso PLC/PLCSIM autorizzati.";
    StrategyDirectTitle => "Direct", "Diretta";
    StrategyCopyTitle => "Working copy", "Copia di lavoro";
    StrategyDirectHelp => "Changes the open project; each change is one Undo step in TIA; nothing is saved automatically.", "Modifica il progetto aperto; ogni modifica è un passo Annulla in TIA; niente salvataggi automatici.";
    StrategyCopyHelp => "Works on a copy; the original changes only on promote.", "Lavora su una copia del progetto; l'originale cambia solo con promote.";
    PreviewFile => "File that will be written", "File che verrà scritto";
    PreviewNoFile => "No file is written for this agent: run the command below.", "Per questo agente non viene scritto un file: esegui il comando qui sotto.";
    PreviewCommand => "Server command", "Comando del server";
    PreviewRun => "Run in a terminal", "Esegui nel terminale";
    PreviewAction => "Expected result: {action}", "Esito previsto: {action}";
    PreviewWaiting => "Preparing the preview...", "Preparo l'anteprima...";
    WriteConfig => "Write configuration", "Scrivi configurazione";
    FinalRestart => "Restart your coding agent (or reload its MCP servers): the server is called \"tia\".", "Riavvia il coding agent (o ricarica i server MCP): il server si chiama \"tia\".";
    FinalTry => "Try asking the agent: \"list the TIA Portal installations\".", "Prova a chiedere all'agente: \"elenca le installazioni di TIA Portal\".";
    FinalTimeout => "Timeout: {hint}", "Timeout: {hint}";
    FinalApproval => "At the first connection TIA Portal may ask for the Openness approval: answer \"Yes to all\". This panel notifies you.", "Alla prima connessione TIA Portal può chiedere l'approvazione Openness: rispondi \"Sì a tutti\". Il pannello ti avvisa con una notifica.";
    FinalServers => "Go to Servers", "Vai ai server";
    ResultTitle => "Result", "Risultato";
    CheckFix => "How to fix: {fix}", "Come risolvere: {fix}";
    Busy => "Working...", "Operazione in corso...";

    // Log tab
    LogSource => "Log file", "File di log";
    LogNone => "No log file found in {path}. Servers write their log here (can be turned off with --no-log-file).", "Nessun file di log trovato in {path}. I server scrivono il log qui (disattivabile con --no-log-file).";
    LogAuto => "Live", "In tempo reale";
    LogOpenFile => "Open in Notepad", "Apri nel Blocco note";
    LogOpenFolder => "Open log folder", "Apri cartella log";
    LogTail => "Last {kb} KB of {path}", "Ultimi {kb} KB di {path}";
    LogSearch => "Search", "Cerca";
    LvAll => "All", "Tutti";
    LvInfo => "Info+", "Info+";
    LvWarn => "Warnings+", "Avvisi+";
    LvError => "Errors", "Errori";
    LogShown => "{shown} of {total} lines", "{shown} di {total} righe";

    // Settings tab
    SecGeneral => "General", "Generale";
    SecAppearance => "Appearance", "Aspetto";
    SecAbout => "About", "Informazioni";
    SetAutostart => "Start the tia-mcp tray icon with Windows (current user's Run entry)", "Avvia l'icona di tia-mcp con Windows (voce Run dell'utente corrente)";
    SetNotifications => "Show notifications when my action is needed", "Mostra notifiche quando serve il mio intervento";
    SetLanguage => "Language", "Lingua";
    SetTheme => "Theme", "Tema";
    ThemeSystem => "Follow Windows", "Segui Windows";
    ThemeLight => "Light", "Chiaro";
    ThemeDark => "Dark", "Scuro";
    SetDataDir => "Data folder: {path}", "Cartella dati: {path}";
    SetVersion => "Version: {v}", "Versione: {v}";
    SetPrivacy => "This panel only reads and writes local files of tia-mcp: the servers' status, a stop or mode request file when you stop a server or change its mode or targets, and config.toml when you save the defaults. No network connection, no passwords.", "Il pannello legge e scrive solo file locali di tia-mcp: lo stato dei server, un file di richiesta di arresto o di modalità quando arresti un server o ne cambi modalità o target, e config.toml quando salvi le impostazioni predefinite. Nessuna connessione di rete, nessuna password.";
    SetShortcut => "Start menu entry \"tia-mcp\" (notifications show this name)", "Voce \"tia-mcp\" nel menu Start (le notifiche mostrano questo nome)";
    ShortcutOk => "registered", "registrata";
    ShortcutMissing => "not registered yet", "non ancora registrata";
    ShortcutCreate => "Register now", "Registra ora";
    ErrorTitle => "Error", "Errore";
    Copy => "Copy", "Copia";

    // Mode and online targets of the servers (ADR-0029)
    ModeLabel => "Mode", "Modalità";
    TargetsLabel => "Allowed targets", "Target consentiti";
    SrcCommandLine => "from the command line", "da riga di comando";
    SrcConfig => "from config.toml", "da config.toml";
    SrcDefault => "default", "predefinita";
    SrcPerson => "changed here", "cambiata qui";
    SrcUnknown => "this server version needs a restart to change it", "questa versione del server richiede un riavvio per cambiarla";
    TargetsNone => "none: nothing may be compared or downloaded", "nessuno: niente può essere confrontato o scaricato";
    TargetPlcsim => "PLCSIM instance", "Istanza PLCSIM";
    TargetDevice => "Device", "Dispositivo";
    TargetInstance => "Instance name", "Nome istanza";
    TargetIp => "IP address", "Indirizzo IP";
    TargetPn => "PROFINET name", "Nome PROFINET";
    ActAddTarget => "Add", "Aggiungi";
    ActRemoveTarget => "Remove {t}", "Rimuovi {t}";
    ActFollowConfig => "Follow the configuration", "Segui la configurazione";
    ActApply => "Apply", "Applica";
    ActSave => "Save", "Salva";
    ModeConfirmTitle => "Switch server PID {pid} to {mode}?", "Passare il server PID {pid} a {mode}?";
    ModeUpOnline => "The agent may then ask you for one-time tokens to compare with and download to the allowed targets ({targets}). Every download still needs your token.", "L'agente potrà poi chiederti token monouso per confrontare e scaricare verso i target consentiti ({targets}). Ogni download richiede comunque il tuo token.";
    ModeUpOnlineNoTargets => "The agent may then ask for one-time tokens for online actions; the server has no allowed target yet, so nothing can be compared or downloaded until you add one.", "L'agente potrà poi chiedere token monouso per le azioni online; il server non ha ancora target consentiti, quindi niente può essere confrontato o scaricato finché non ne aggiungi uno.";
    ModeUpEdit => "The agent may then change the open project (blocks, tags, hardware); nothing is saved automatically.", "L'agente potrà poi modificare il progetto aperto (blocchi, variabili, hardware); niente viene salvato automaticamente.";
    ModeDown => "Lowering the mode invalidates every token the server has issued; a call already running finishes.", "Abbassare la modalità invalida tutti i token emessi dal server; una chiamata già in corso termina.";
    ModeOverridesCmdLine => "This server got its mode from its command line; this change wins over it until the server ends.", "Questo server ha la modalità dalla riga di comando; questa modifica prevale finché il server non termina.";
    ModeNoRestart => "No restart: the server applies it within a second, the agent keeps its connection and TIA Portal stays open.", "Nessun riavvio: il server la applica entro un secondo, l'agente resta collegato e TIA Portal resta aperto.";
    TargetsConfirmTitle => "Change the allowed targets of server PID {pid}?", "Cambiare i target consentiti del server PID {pid}?";
    TargetsAdded => "Added: {t}", "Aggiunto: {t}";
    TargetsRemoved => "Removed: {t}", "Rimosso: {t}";
    TargetsRevoke => "Removing a target invalidates every token the server has issued.", "Rimuovere un target invalida tutti i token emessi dal server.";
    FollowConfirmTitle => "Server PID {pid}: follow the configuration again?", "Server PID {pid}: tornare a seguire la configurazione?";
    FollowConfirmBody => "The changes made here for this server are dropped: mode and targets come again from its command line or from config.toml.", "Le modifiche fatte qui per questo server vengono annullate: modalità e target tornano dalla riga di comando o da config.toml.";
    ReqSent => "{what}: request sent, waiting for the server...", "{what}: richiesta inviata, in attesa del server...";
    ReqApplied => "{what}: applied by the server.", "{what}: applicata dal server.";
    ReqNotApplied => "{what}: not applied after 10 s (an older server version, or see its log).", "{what}: non applicata dopo 10 s (server di versione precedente, o vedi il suo log).";
    ReqFailed => "Cannot send the request to server PID {pid}: {err}", "Impossibile inviare la richiesta al server PID {pid}: {err}";
    ConfigError => "config.toml cannot be read: {err}", "config.toml non è leggibile: {err}";
    SecDefaults => "Defaults for the servers", "Impostazioni predefinite dei server";
    DefaultsHelp => "Written to {path}. New servers start with them, and running servers that follow the configuration take them within a second. A server started with --mode or --allowed-target on its command line keeps those: change it with the selector on its card.", "Scritte in {path}. I nuovi server partono con queste, e i server in esecuzione che seguono la configurazione le adottano entro un secondo. Un server avviato con --mode o --allowed-target sulla riga di comando mantiene quelli: cambialo con il selettore sulla sua scheda.";
    DefaultsConfirmTitle => "Save the defaults in config.toml?", "Salvare le impostazioni predefinite in config.toml?";
    DefaultsUnchanged => "Nothing to change.", "Niente da cambiare.";
    DefaultsSaved => "Defaults saved.", "Impostazioni predefinite salvate.";
    RestartNeeded => "Applies at the next start: {what}", "Si applica al prossimo avvio: {what}";

    // Stopping servers, orphans (ADR-0027)
    ActStop => "Stop", "Arresta";
    ActStopAll => "Stop all", "Arresta tutti";
    ActForceStop => "Force stop", "Arresto forzato";
    ActRemove => "Remove", "Rimuovi";
    Cancel => "Cancel", "Annulla";
    StopTitle => "Stop server PID {pid}?", "Arrestare il server PID {pid}?";
    StopAllTitle => "Stop {n} server(s)?", "Arrestare {n} server?";
    StopBody => "The server ends its worker and exits. A TIA Portal it started WITH user interface always stays open, with or without unsaved changes (you may be working in it; a new server can attach to it); one started without user interface is closed and its unsaved changes are lost. A TIA Portal it attached to keeps running. The agent that uses this server loses it until the agent restarts it.", "Il server chiude il suo worker ed esce. Un TIA Portal avviato da lui CON interfaccia resta sempre aperto, con o senza modifiche non salvate (potresti starci lavorando; un nuovo server può collegarsi a lui); uno avviato senza interfaccia viene chiuso e le modifiche non salvate vanno perse. Un TIA Portal a cui si era collegato resta in esecuzione. L'agente che usa questo server lo perde finché non lo riavvia.";
    StopBodyUnsaved => "The open project {project} has unsaved changes: TIA Portal will stay open.", "Il progetto aperto {project} ha modifiche non salvate: TIA Portal resterà aperto.";
    StopBodyUiOpen => "Its TIA Portal (with user interface) will stay open.", "Il suo TIA Portal (con interfaccia) resterà aperto.";
    StopBodyUnsavedLost => "The open project {project} has unsaved changes and its TIA Portal runs WITHOUT user interface: it cannot stay open, so stopping the server closes it and the unsaved changes are LOST. Save first (ask the agent to save, or attach to it).", "Il progetto aperto {project} ha modifiche non salvate e il suo TIA Portal è SENZA interfaccia: non può restare aperto, quindi l'arresto del server lo chiude e le modifiche non salvate vanno PERSE. Salva prima (chiedi all'agente di salvare, o collegati a quel TIA Portal).";
    StopBodyBusy => "A call is running ({tool} · {action}): the server waits up to 60 s for it to end.", "È in corso una chiamata ({tool} · {action}): il server attende fino a 60 s che finisca.";
    ForceTitle => "Force stop server PID {pid}?", "Arresto forzato del server PID {pid}?";
    ForceBody => "Ends tia-mcp.exe (PID {pid}) and its worker ({worker}) at once. A TIA Portal the server started ends with its worker: unsaved changes are LOST. TIA Portal instances the server did not start and other programs are not touched.", "Termina subito tia-mcp.exe (PID {pid}) e il suo worker ({worker}). Un TIA Portal avviato dal server termina con il worker: le modifiche non salvate vanno PERSE. Le istanze di TIA Portal non avviate dal server e gli altri programmi non vengono toccati.";
    ForceNoWorker => "no worker", "nessun worker";
    BadgeStopping => "Stopping", "In arresto";
    BadgeStopRequested => "Stop requested {t} ago", "Arresto richiesto {t} fa";
    BadgeGone => "Ended (orphan)", "Terminato (orfano)";
    BadgeGoneTip => "The process is no longer running but left its status file behind (crash or killed). The entry is removed automatically after 2 min.", "Il processo non è più in esecuzione ma ha lasciato il suo file di stato (crash o terminato). La voce viene rimossa automaticamente dopo 2 min.";
    BadgeClientGone => "Client gone", "Client terminato";
    BadgeClientGoneTip => "The program that started this server ({name}, PID {pid}) is no longer running. The server should stop by itself; if it does not, stop it here.", "Il programma che ha avviato questo server ({name}, PID {pid}) non è più in esecuzione. Il server dovrebbe arrestarsi da solo; se non lo fa, arrestalo da qui.";
    NowStopping => "Stopping: {phase} ({t})", "Arresto: {phase} ({t})";
    PhaseWaiting => "waiting for the running call to end", "attende la fine della chiamata in corso";
    PhaseClosing => "closing the worker and TIA Portal", "chiude il worker e TIA Portal";
    PhaseExiting => "exiting", "uscita";
    NowGone => "The process ended without removing its status file.", "Il processo è terminato senza rimuovere il suo file di stato.";
    ForceHint => "No exit after {t}: you can force the stop.", "Nessuna uscita dopo {t}: puoi forzare l'arresto.";
    FieldParent => "Started by", "Avviato da";
    StoppedTitle => "tia-mcp server stopped", "Server tia-mcp arrestato";
    StoppedBody => "Server PID {pid} has stopped.", "Il server PID {pid} si è arrestato.";
    StoppedKeptOpen => "TIA Portal (PID {tia}) is still OPEN: {project} has unsaved changes. Save it in TIA Portal.", "TIA Portal (PID {tia}) è ancora APERTO: {project} ha modifiche non salvate. Salvalo in TIA Portal.";
    StoppedKeptOpenClean => "TIA Portal (PID {tia}, {project}) is still OPEN: tia-mcp never closes a TIA Portal with user interface. A new server can attach to it.", "TIA Portal (PID {tia}, {project}) è ancora APERTO: tia-mcp non chiude mai un TIA Portal con interfaccia. Un nuovo server può collegarsi a lui.";
    StoppedKeptOpenUnknown => "TIA Portal (PID {tia}) is still OPEN: whether {project} has unsaved changes is unknown (the project may have been closed in TIA Portal or by another server). Check it in TIA Portal.", "TIA Portal (PID {tia}) è ancora APERTO: non è noto se {project} abbia modifiche non salvate (il progetto potrebbe essere stato chiuso in TIA Portal o da un altro server). Controllalo in TIA Portal.";
    StoppedUnsavedUnknownLost => "The TIA Portal it started without user interface (PID {tia}) was closed: whether {project} had unsaved changes is unknown; changes not saved before, if any, are lost.", "Il TIA Portal avviato senza interfaccia (PID {tia}) è stato chiuso: non è noto se {project} avesse modifiche non salvate; quelle eventualmente non salvate sono perse.";
    StoppedUnsavedLost =>"The TIA Portal it started without user interface (PID {tia}) was closed: the unsaved changes of {project} are LOST.", "Il TIA Portal avviato senza interfaccia (PID {tia}) è stato chiuso: le modifiche non salvate di {project} sono andate PERSE.";
    StoppedClosed => "The TIA Portal it started (PID {tia}) was closed.", "Il TIA Portal avviato (PID {tia}) è stato chiuso.";
    StoppedDetached => "TIA Portal (PID {tia}) keeps running (the server had only attached to it).", "TIA Portal (PID {tia}) resta in esecuzione (il server vi era solo collegato).";
    StoppedTiaUnknown => "What happened to TIA Portal (PID {tia}) is unknown: check it.", "Non è noto cosa sia successo a TIA Portal (PID {tia}): controllalo.";
    StoppedBusy => "A call was still running in TIA Portal after 60 s.", "Una chiamata era ancora in corso in TIA Portal dopo 60 s.";
    ForcedTitle => "tia-mcp server force-stopped", "Server tia-mcp arrestato forzatamente";
    ForcedBody => "Ended: {what}.", "Terminati: {what}.";
    ForceFailed => "Force stop failed: {err}", "Arresto forzato non riuscito: {err}";
    StopFailed => "Could not ask server PID {pid} to stop: {err}", "Impossibile chiedere l'arresto al server PID {pid}: {err}";

    // Durations
    DurS => "{n} s", "{n} s";
    DurM => "{n} min", "{n} min";
    DurHM => "{h} h {m} min", "{h} h {m} min";
}

/// `one` when `n == 1`, else `many`, with `{n}` filled.
pub fn plural(lang: Lang, n: usize, one: S, many: S) -> String {
    tr(lang, if n == 1 { one } else { many }, &[("n", &n.to_string())])
}

/// Replace every `{key}` in `template` with its value.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut s = template.to_owned();
    for (k, v) in values {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

/// Shorthand: `tr(lang, S::X, &[("n", "3")])`.
pub fn tr(lang: Lang, key: S, values: &[(&str, &str)]) -> String {
    fill(key.get(lang), values)
}

/// A duration for people: `45 s`, `12 min`, `2 h 5 min`.
pub fn duration(lang: Lang, secs: u64) -> String {
    if secs < 60 {
        tr(lang, S::DurS, &[("n", &secs.to_string())])
    } else if secs < 3600 {
        tr(lang, S::DurM, &[("n", &(secs / 60).to_string())])
    } else {
        tr(
            lang,
            S::DurHM,
            &[
                ("h", &(secs / 3600).to_string()),
                ("m", &((secs % 3600) / 60).to_string()),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_string_has_both_languages_and_the_same_placeholders() {
        let placeholders = |s: &str| {
            let mut v: Vec<String> = s
                .split('{')
                .skip(1)
                .filter_map(|p| p.split_once('}').map(|(k, _)| k.to_owned()))
                .collect();
            v.sort();
            v
        };
        for k in S::ALL {
            let it = k.get(Lang::It);
            let en = k.get(Lang::En);
            assert!(!it.trim().is_empty() && !en.trim().is_empty(), "{k:?}");
            assert_eq!(placeholders(it), placeholders(en), "{k:?}");
        }
    }

    #[test]
    fn fill_and_durations() {
        assert_eq!(
            tr(Lang::En, S::TrayCount, &[("n", "2")]),
            "tia-mcp: 2 server(s) running"
        );
        assert_eq!(duration(Lang::En, 5), "5 s");
        assert_eq!(duration(Lang::En, 125), "2 min");
        assert_eq!(duration(Lang::En, 7500), "2 h 5 min");
        assert_eq!(Lang::parse("EN"), Some(Lang::En));
        assert_eq!(Lang::parse("x"), None);
        // English is the default; Italian stays selectable.
        assert_eq!(Lang::default(), Lang::En);
        assert_eq!(Lang::ALL[0], Lang::En);
        assert_eq!(
            plural(Lang::En, 1, S::SumCountOne, S::SumCountMany),
            "1 server running"
        );
        assert_eq!(
            plural(Lang::En, 3, S::SumCountOne, S::SumCountMany),
            "3 servers running"
        );
        assert_eq!(
            plural(Lang::It, 3, S::SumCountOne, S::SumCountMany),
            "3 server attivi"
        );
        assert_eq!(S::TabSettings.get(Lang::En), "Settings");
        assert_eq!(S::TabSettings.get(Lang::It), "Impostazioni");
    }
}
