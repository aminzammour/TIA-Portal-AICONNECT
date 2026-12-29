//! `tia-fake-worker` binary: reads JSON-RPC requests from stdin, answers on stdout, logs to stderr.

use std::collections::BTreeSet;
use std::process::ExitCode;

use clap::Parser;
use tia_fake_worker::{FaultConfig, TiaVersion, Worker, run};

fn capability_key(s: &str) -> Result<String, String> {
    if tia_protocol::is_capability_key(s) {
        Ok(s.to_owned())
    } else {
        Err(format!("unknown capability key `{s}`"))
    }
}

/// Fake TIA Portal Openness worker (test double). See docs/worker-protocol.md §8.
#[derive(Debug, Parser)]
#[command(name = "tia-fake-worker", disable_version_flag = true)]
struct Cli {
    /// TIA version to pretend to be.
    #[arg(long, value_enum, default_value = "V21")]
    version: TiaVersion,
    /// Every compile reports an error.
    #[arg(long)]
    fail_compile: bool,
    /// This method never replies (until `$/cancel` or stdin EOF).
    #[arg(long, value_name = "METHOD")]
    hang_on: Option<String>,
    /// Every method except worker.*, session.configure and session.status fails with
    /// TIA_DIALOG_BLOCKED.
    #[arg(long)]
    dialog_block: bool,
    /// session.launch / session.attach fail with AWAITING_USER_APPROVAL.
    #[arg(long)]
    awaiting_approval: bool,
    /// Report this capability unsupported (repeatable).
    #[arg(long, value_name = "KEY", value_parser = capability_key)]
    no_capability: Vec<String>,
    /// blocks.import_xml and blocks.import_sd fail with IMPORT_FAILED (project left unchanged).
    #[arg(long)]
    fail_import: bool,
    /// blocks.export of format simatic_sd fails with OPENNESS_EXCEPTION as TIA does for blocks it
    /// cannot export as documents ("Error when calling method 'ExportAsDocuments'").
    #[arg(long)]
    fail_sd_export: bool,
    /// plc.compile answers only after this many milliseconds (a compile in flight, AC-053).
    #[arg(long, value_name = "MS", default_value_t = 0)]
    compile_delay_ms: u64,
    /// Every block export takes this many milliseconds more (a slow export, ADR-0021).
    #[arg(long, value_name = "MS", default_value_t = 0)]
    export_delay_ms: u64,
    /// session.launch / session.attach never reply while $/probe_ui shows the approval prompt
    /// (the first-connection prompt is pending; AC-021).
    #[arg(long)]
    approval_pending: bool,
    /// This method never replies while $/probe_ui shows a modal dialog over TIA Portal (AC-021).
    #[arg(long, value_name = "METHOD")]
    modal_dialog: Option<String>,
    /// sim.start of a new instance fails with TIA_DIALOG_BLOCKED (PLCSIM Advanced license dialog, M5).
    #[arg(long)]
    plcsim_license_dialog: bool,
    /// The access level of the target asks for a password (download and compare, M5 / ADR-0023).
    #[arg(long)]
    plc_protected: bool,
    /// ADR-0023 amendment 2026-12-11: the CPU has user management and access control (user credentials at every
    /// online access; a download loads the hardware, then asks them for the software: unanswered = partial load).
    #[arg(long)]
    plc_umac: bool,
    /// ADR-0023, fake only: what the simulated person does with each tia-mcp password dialog, comma separated
    /// (`enter`, `wrong`, `cancel`, `timeout`, `no_desktop`; the last repeats; default `cancel`).
    #[arg(long, value_name = "ANSWERS", value_delimiter = ',', value_parser = person_answer)]
    password_dialog: Vec<String>,
    /// A running PLCSIM instance registered by someone else (not owned): never stopped; compare / download to
    /// it ask to confirm the TLS certificate (M5). Repeatable.
    #[arg(long, value_name = "INSTANCE")]
    plcsim_foreign: Vec<String>,
    /// ADR-0026: every PLC is connected online in TIA Portal (a person went online): block exports fail with
    /// PLC_ONLINE, online.configuration reports online, a download keeps the project online.
    #[arg(long)]
    plc_online: bool,
    /// `<METHOD>=<MS>`: the first call of METHOD answers only after MS milliseconds (a cold first
    /// list on a large project; ADR-0019). Later calls are not delayed. Repeatable.
    #[arg(long, value_name = "METHOD=MS", value_parser = delay_spec)]
    delay_first: Vec<(String, u64)>,
    /// `<METHOD>=<MS>`: EVERY call of METHOD answers only after MS milliseconds (e.g. `project.hash`, which
    /// walks the whole project on the real worker: 4.3 s for 979 blocks). Repeatable.
    #[arg(long, value_name = "METHOD=MS", value_parser = delay_spec)]
    delay_each: Vec<(String, u64)>,
    /// Leave this entry out of `worker.hello.features` (an older worker, e.g. `shutdown_keep_ui`). Repeatable.
    #[arg(long, value_name = "FEATURE")]
    no_feature: Vec<String>,
    /// ADR-0019 amendment 2026-12-14: just before the first call of METHOD the person closes the open project in
    /// the TIA Portal user interface (not through tia-mcp).
    #[arg(long, value_name = "METHOD")]
    project_closed_in_tia_on: Option<String>,
    /// ADR-0019 amendment 2026-12-14: the TIA Portal process of the session exits (crash) during the first call of
    /// METHOD; that call fails with NOT_CONNECTED (tia_exited), the session reports the exit until the next
    /// launch / attach / disconnect.
    #[arg(long, value_name = "METHOD")]
    tia_exits_on: Option<String>,
    /// ADR-0019 amendment 2026-12-14: the connection to TIA Portal is lost during the first call of METHOD while its
    /// process keeps running; calls fail NOT_CONNECTED (tia_exited false) until session.attach to its pid.
    #[arg(long, value_name = "METHOD")]
    connection_lost_on: Option<String>,
    /// Project.IsModified cannot be read at worker.shutdown (project object disposed): `unsaved_unknown`.
    #[arg(long)]
    modified_unreadable: bool,
    /// `<E>,<W>,<I>`: a plc.compile of a whole PLC adds this many generated error / warning / info
    /// messages (bounded message list, `listing`).
    #[arg(long, value_name = "E,W,I", value_parser = compile_messages_spec)]
    compile_messages: Option<(u32, u32, u32)>,
}

fn compile_messages_spec(s: &str) -> Result<(u32, u32, u32), String> {
    let n: Vec<u32> = s
        .split(',')
        .map(|x| x.trim().parse::<u32>())
        .collect::<Result<_, _>>()
        .map_err(|e| format!("expected <E>,<W>,<I> counts, got `{s}`: {e}"))?;
    match n[..] {
        [e, w, i] if e.max(w).max(i) <= 100_000 => Ok((e, w, i)),
        _ => Err(format!(
            "expected <E>,<W>,<I> counts (each at most 100000), got `{s}`"
        )),
    }
}

fn person_answer(s: &str) -> Result<String, String> {
    if tia_fake_worker::online::PERSON_ANSWERS.contains(&s) {
        Ok(s.to_owned())
    } else {
        Err(format!(
            "expected one of {:?}, got `{s}`",
            tia_fake_worker::online::PERSON_ANSWERS
        ))
    }
}

fn delay_spec(s: &str) -> Result<(String, u64), String> {
    let (m, ms) = s
        .split_once('=')
        .ok_or_else(|| format!("expected <METHOD>=<MS>, got `{s}`"))?;
    let ms = ms
        .parse::<u64>()
        .map_err(|e| format!("bad milliseconds in `{s}`: {e}"))?;
    if tia_protocol::method_spec(m).is_none() {
        return Err(format!("`{m}` is not a protocol method"));
    }
    Ok((m.to_owned(), ms))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    for m in cli.modal_dialog.iter() {
        if tia_protocol::method_spec(m).is_none() {
            eprintln!("[tia-fake-worker] warning: --modal-dialog={m} is not a protocol method");
        }
    }
    if let Some(m) = &cli.hang_on
        && tia_protocol::method_spec(m).is_none()
    {
        eprintln!("[tia-fake-worker] warning: --hang-on={m} is not a protocol method");
    }
    let cfg = FaultConfig {
        version: cli.version,
        fail_compile: cli.fail_compile,
        hang_on: cli.hang_on,
        dialog_block: cli.dialog_block,
        awaiting_approval: cli.awaiting_approval,
        no_capability: cli.no_capability.into_iter().collect::<BTreeSet<_>>(),
        fail_import: cli.fail_import,
        fail_sd_export: cli.fail_sd_export,
        compile_delay_ms: cli.compile_delay_ms,
        export_delay_ms: cli.export_delay_ms,
        approval_pending: cli.approval_pending,
        modal_dialog_on: cli.modal_dialog,
        plcsim_license_dialog: cli.plcsim_license_dialog,
        plc_protected: cli.plc_protected,
        plc_umac: cli.plc_umac,
        password_dialog: cli.password_dialog,
        plcsim_foreign: cli.plcsim_foreign,
        plc_online: cli.plc_online,
        delay_first: cli.delay_first,
        delay_each: cli.delay_each,
        no_feature: cli.no_feature.into_iter().collect::<BTreeSet<_>>(),
        project_closed_in_tia_on: cli.project_closed_in_tia_on,
        tia_exits_on: cli.tia_exits_on,
        connection_lost_on: cli.connection_lost_on,
        modified_unreadable: cli.modified_unreadable,
        compile_messages: cli.compile_messages,
    };
    eprintln!("[tia-fake-worker] starting: {cfg:?}");
    let mut worker = Worker::new(cfg);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    match run(&mut worker, stdin.lock(), &mut stdout.lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[tia-fake-worker] i/o error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_is_well_formed_and_parses_all_flags() {
        Cli::command().debug_assert();
        let cli = Cli::try_parse_from([
            "tia-fake-worker",
            "--version=V19",
            "--fail-compile",
            "--hang-on=plc.compile",
            "--dialog-block",
            "--awaiting-approval",
            "--no-capability=udt.list",
            "--no-capability",
            "tags.create",
            "--fail-import",
            "--fail-sd-export",
            "--plc-online",
            "--compile-delay-ms=250",
            "--approval-pending",
            "--modal-dialog=plc.compile",
            "--no-feature=shutdown_keep_ui",
            "--project-closed-in-tia-on=blocks.list",
            "--tia-exits-on=blocks.import_sd",
            "--connection-lost-on=blocks.list",
        ])
        .unwrap();
        assert_eq!(cli.project_closed_in_tia_on.as_deref(), Some("blocks.list"));
        assert_eq!(cli.tia_exits_on.as_deref(), Some("blocks.import_sd"));
        assert_eq!(cli.connection_lost_on.as_deref(), Some("blocks.list"));
        assert_eq!(cli.version, TiaVersion::V19);
        assert_eq!(cli.no_capability, ["udt.list", "tags.create"]);
        assert_eq!(cli.compile_delay_ms, 250);
        assert!(cli.approval_pending);
        assert!(cli.fail_sd_export);
        assert!(cli.plc_online);
        assert_eq!(cli.modal_dialog.as_deref(), Some("plc.compile"));
        assert!(Cli::try_parse_from(["tia-fake-worker", "--version=V20"]).is_err());
        let cli = Cli::try_parse_from(["tia-fake-worker", "--delay-first=blocks.list=1500"]).unwrap();
        assert_eq!(cli.delay_first, [("blocks.list".to_owned(), 1500)]);
        assert!(Cli::try_parse_from(["tia-fake-worker", "--delay-first=no.such=1"]).is_err());
        assert!(Cli::try_parse_from(["tia-fake-worker", "--delay-first=blocks.list"]).is_err());
        let cli = Cli::try_parse_from(["tia-fake-worker", "--delay-each=project.hash=300"]).unwrap();
        assert_eq!(cli.delay_each, [("project.hash".to_owned(), 300)]);
    }
}
