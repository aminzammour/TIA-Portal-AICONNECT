//! AC-070 (T2, fake worker): `tia_online` / `tia_plcsim` / `tia_server(issue_token)` — every refusal
//! path of a download (mode, token, allowlist, compile, password protection, CPU stop) and the success
//! path (download, compare identical, tags).

mod common;

use serde_json::{Value, json};

const SIM: &str = "tia-mcp-sim";

fn sim_target() -> Value {
    json!({"kind":"plcsim","instance":SIM})
}

fn online(extra: &[&str]) -> common::Server {
    let mut args = vec!["--mode", "online", "--allowed-target", "plcsim:tia-mcp-sim"];
    args.extend_from_slice(extra);
    let mut s = common::start(&args);
    s.open_sample();
    s
}

fn token(s: &mut common::Server, tool: &str, arguments: Value) -> String {
    let env = s.ok(
        "tia_server",
        json!({"action":"issue_token","tool":tool,"arguments":arguments}),
    );
    env["data"]["token"].as_str().expect("token").to_owned()
}

fn start_sim(s: &mut common::Server) {
    let args = json!({"action":"start","instance":SIM});
    let t = token(s, "tia_plcsim", args.clone());
    let mut a = args;
    a["token"] = json!(t);
    let env = s.ok("tia_plcsim", a);
    assert_eq!(env["data"]["created"], true, "{env}");
}

fn download_args(stop_cpu: bool) -> Value {
    json!({"action":"download","plc":"PLC_1","target":sim_target(),"stop_cpu":stop_cpu})
}

/// download_check → token → download.
fn download(s: &mut common::Server, stop_cpu: bool) -> Value {
    let t = token(s, "tia_online", download_args(stop_cpu));
    let mut a = download_args(stop_cpu);
    a["token"] = json!(t);
    s.call("tia_online", a)
}

#[test]
fn ac070_readonly_and_edit_refuse_online_actions() {
    for extra in [&[][..], &["--mode", "edit"][..]] {
        let mut s = common::start(extra);
        s.open_sample();
        let env = s.err("tia_online", download_args(false), "PERMISSION_MODE");
        common::assert_envelope(&env);
        // ADR-0029: the person switches the running server (no restart).
        let hint = env["error"]["hint"].as_str().unwrap();
        assert!(
            hint.contains("config set mode online --pid") && hint.contains("no restart"),
            "{hint}"
        );
        s.err(
            "tia_online",
            json!({"action":"compare","plc":"PLC_1","target":sim_target()}),
            "PERMISSION_MODE",
        );
        s.err(
            "tia_plcsim",
            json!({"action":"start","instance":SIM}),
            "PERMISSION_MODE",
        );
        s.err(
            "tia_server",
            json!({"action":"issue_token","tool":"tia_online","arguments":download_args(false)}),
            "PERMISSION_MODE",
        );
        // Reading is fine; download_check reports why it is not ready and issues no token.
        let env = s.ok(
            "tia_online",
            json!({"action":"download_check","plc":"PLC_1","target":sim_target()}),
        );
        assert_eq!(env["data"]["ready"], false);
        assert!(env["data"].get("token").is_none());
        s.ok("tia_plcsim", json!({"action":"status"}));
    }
}

#[test]
fn ac070_target_outside_the_allowlist_is_refused_without_burning_a_token() {
    // Default: no allowlist at all = nothing allowed.
    let mut s = common::start(&["--mode", "online"]);
    s.open_sample();
    let env = s.err(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":download_args(false)}),
        "PERMISSION_MODE",
    );
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("allowlist"),
        "{env}"
    );
    let mut a = download_args(false);
    a["token"] = json!("tok_whatever");
    s.err("tia_online", a, "PERMISSION_MODE");
    let env = s.ok(
        "tia_online",
        json!({"action":"download_check","plc":"PLC_1","target":sim_target()}),
    );
    assert_eq!(env["data"]["ready"], false);
    let checks = env["data"]["checks"].as_array().unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["check"] == "target_allowlisted" && c["ok"] == false)
    );
    // A device target that is not listed either.
    drop(s);
    let mut s = online(&[]);
    let dev = json!({"action":"download","plc":"PLC_1",
        "target":{"kind":"device","ip":"192.168.0.1","pn_name":"plc_1","pc_interface":"Fake Ethernet Adapter"}});
    s.err(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":dev}),
        "PERMISSION_MODE",
    );
}

#[test]
fn ac070_missing_wrong_reused_or_mismatched_token_is_refused() {
    let mut s = online(&[]);
    start_sim(&mut s);
    // No token.
    let env = s.err("tia_online", download_args(false), "CONFIRMATION_REQUIRED");
    assert!(env["error"]["hint"].as_str().unwrap().contains("token"), "{env}");
    // Invented token.
    let mut a = download_args(false);
    a["token"] = json!("tok_not_issued");
    s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    // Token for another action (compare) does not open a download.
    let t = token(
        &mut s,
        "tia_online",
        json!({"action":"compare","plc":"PLC_1","target":sim_target()}),
    );
    let mut a = download_args(false);
    a["token"] = json!(t);
    s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    // Token used once works, then is spent.
    let t = token(&mut s, "tia_online", download_args(false));
    let mut a = download_args(false);
    a["token"] = json!(t);
    let env = s.ok("tia_online", a.clone());
    assert_eq!(env["data"]["downloaded"], true, "{env}");
    s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    // A token bound to the project hash dies when the project changes.
    let t = token(&mut s, "tia_online", download_args(true));
    s.ok(
        "tia_tags",
        json!({"action":"create_tag","table":common::TABLE,"name":"Changed","datatype":"Bool","address":"%M90.0"}),
    );
    let mut a = download_args(true);
    a["token"] = json!(t);
    s.err("tia_online", a, "CONFIRMATION_REQUIRED");
}

#[test]
fn ac070_issue_token_only_for_class_d() {
    let mut s = online(&[]);
    s.err(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_tags","arguments":{"action":"list_tables","plc":"PLC_1"}}),
        "VALIDATION_FAILED",
    );
    s.err(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":{"action":"nope"}}),
        "VALIDATION_FAILED",
    );
    // Arguments that do not match the action's schema.
    s.err(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":{"action":"download","plc":"PLC_1"}}),
        "VALIDATION_FAILED",
    );
}

#[test]
fn ac070_compile_errors_refuse_the_download() {
    let mut s = online(&["--fake-arg=--fail-compile"]);
    start_sim(&mut s);
    let env = download(&mut s, false);
    assert_eq!(env["ok"], false, "{env}");
    assert_eq!(env["error"]["code"], "COMPILE_FAILED", "{env}");
    assert!(
        env["error"]["message"]
            .as_str()
            .unwrap()
            .contains("nothing was downloaded")
    );
    // Nothing reached the simulator.
    let t = token(
        &mut s,
        "tia_online",
        json!({"action":"compare","plc":"PLC_1","target":sim_target()}),
    );
    let env = s.ok(
        "tia_online",
        json!({"action":"compare","plc":"PLC_1","target":sim_target(),"token":t}),
    );
    assert_eq!(env["data"]["identical"], false);
}

#[test]
fn ac070_protected_plc_is_refused_with_a_hint_and_no_password() {
    // ADR-0023: without interactive_password nobody is asked: PASSWORD_REQUIRED with the way out.
    let mut s = online(&["--fake-arg=--plc-protected", "--fake-arg=--password-dialog=enter"]);
    start_sim(&mut s);
    let env = download(&mut s, false);
    assert_eq!(env["error"]["code"], "PASSWORD_REQUIRED", "{env}");
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(
        hint.contains("interactive_password:true") && hint.contains("never passes"),
        "{hint}"
    );
    assert!(
        env["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "password:ModuleWriteAccessPassword:required"),
        "{env}"
    );
    // A password argument does not exist.
    let mut a = download_args(false);
    a["password"] = json!("secret");
    let env = s.err("tia_online", a, "VALIDATION_FAILED");
    assert!(!env.to_string().contains("secret"), "{env}");
    for line in s.audit_lines() {
        assert!(!line.contains("secret"), "{line}");
    }
}

#[test]
fn ac070_download_that_needs_a_stop_needs_stop_cpu() {
    let mut s = online(&[]);
    start_sim(&mut s);
    assert_eq!(download(&mut s, false)["data"]["downloaded"], true);
    // The CPU now runs: another download must stop it.
    let env = download(&mut s, false);
    assert_eq!(env["error"]["code"], "CONFIRMATION_REQUIRED", "{env}");
    assert!(env["error"]["hint"].as_str().unwrap().contains("stop_cpu:true"));
    let env = download(&mut s, true);
    assert_eq!(env["ok"], true, "{env}");
}

#[test]
fn ac070_success_download_compare_tags_and_stop() {
    let mut s = online(&[]);
    let env = s.ok(
        "tia_online",
        json!({"action":"download_check","plc":"PLC_1","target":sim_target()}),
    );
    assert_eq!(env["data"]["ready"], false, "no instance yet: {env}");
    start_sim(&mut s);
    let env = s.ok(
        "tia_online",
        json!({"action":"download_check","plc":"PLC_1","target":sim_target()}),
    );
    assert_eq!(env["data"]["ready"], true, "{env}");
    // The certificate of a PLCSIM instance this server created is trusted without confirmation.
    assert!(
        env["data"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["check"] == "tls_certificate"
                && c["detail"].as_str().unwrap().contains("trusted automatically")),
        "{env}"
    );
    let t = env["data"]["token"].as_str().unwrap().to_owned();
    let mut a = download_args(false);
    a["token"] = json!(t);
    let env = s.ok("tia_online", a);
    common::assert_envelope(&env);
    assert_eq!(env["data"]["downloaded"], true);
    assert_eq!(
        env["data"]["download"]["tls_verification"]["decision"], "trusted_owned_plcsim",
        "{env}"
    );
    assert_eq!(env["data"]["compile"]["software"]["errors"], 0);
    assert_eq!(env["data"]["compile"]["hardware"]["errors"], 0);
    // Compare: identical.
    let cmp = json!({"action":"compare","plc":"PLC_1","target":sim_target()});
    let t = token(&mut s, "tia_online", cmp.clone());
    let mut a = cmp;
    a["token"] = json!(t);
    let env = s.ok("tia_online", a);
    assert_eq!(env["data"]["identical"], true, "{env}");
    // Tags: write then read.
    let w = json!({"action":"write_tags","instance":SIM,"values":[{"name":"Start","value":true}]});
    s.err("tia_plcsim", w.clone(), "CONFIRMATION_REQUIRED");
    let t = token(&mut s, "tia_plcsim", w.clone());
    let mut a = w;
    a["token"] = json!(t);
    s.ok("tia_plcsim", a);
    let env = s.ok(
        "tia_plcsim",
        json!({"action":"read_tags","instance":SIM,"names":["Start"]}),
    );
    assert_eq!(env["data"]["values"][0]["value"], true, "{env}");
    // Stop the instance we created.
    let stop = json!({"action":"stop","instance":SIM});
    let t = token(&mut s, "tia_plcsim", stop.clone());
    let mut a = stop;
    a["token"] = json!(t);
    s.ok("tia_plcsim", a);
    let env = s.ok("tia_plcsim", json!({"action":"status"}));
    assert_eq!(env["data"]["instances"], json!([]));
}

/// `tia_plcsim(action=start, fresh:true)`: the token binding covers `fresh`; the stored program of an earlier
/// registration survives stop + start (CPU in RUN) unless `fresh` cleans it; `fresh` on a registered instance is
/// refused and erases nothing.
#[test]
fn ac070_plcsim_fresh_start_cleans_storage_and_is_token_bound() {
    let mut s = online(&[]);
    let call = |s: &mut common::Server, args: Value| -> Value {
        let t = token(s, "tia_plcsim", args.clone());
        let mut a = args;
        a["token"] = json!(t);
        s.call("tia_plcsim", a)
    };
    let fresh = json!({"action":"start","instance":SIM,"fresh":true});
    // A token for a plain start does not cover a fresh one.
    let t = token(&mut s, "tia_plcsim", json!({"action":"start","instance":SIM}));
    let mut a = fresh.clone();
    a["token"] = json!(t);
    s.err("tia_plcsim", a, "CONFIRMATION_REQUIRED");
    let env = s.ok(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_plcsim","arguments":fresh}),
    );
    assert_eq!(env["data"]["binding"]["target"], format!("{SIM}#fresh"), "{env}");

    let env = call(&mut s, fresh.clone());
    assert_eq!(env["data"]["created"], true, "{env}");
    assert_eq!(env["data"]["fresh_storage"], true, "{env}");
    let env = download(&mut s, false);
    assert_eq!(env["data"]["downloaded"], true, "{env}");
    // Already registered: fresh is refused.
    let env = call(&mut s, fresh.clone());
    assert_eq!(env["error"]["code"], "VALIDATION_FAILED", "{env}");
    assert!(
        env["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already registered"),
        "{env}"
    );
    call(&mut s, json!({"action":"stop","instance":SIM}));

    // Plain start: the earlier program comes back in RUN (a download needs stop_cpu).
    let env = call(&mut s, json!({"action":"start","instance":SIM}));
    assert_eq!(env["data"]["created"], true, "{env}");
    assert!(env["data"].get("fresh_storage").is_none(), "{env}");
    assert_eq!(env["data"]["instance"]["operating_state"], "run", "{env}");
    let env = download(&mut s, false);
    assert_eq!(env["error"]["code"], "CONFIRMATION_REQUIRED", "{env}");
    assert!(
        env["error"]["message"].as_str().unwrap().contains("stop the CPU"),
        "{env}"
    );
    call(&mut s, json!({"action":"stop","instance":SIM}));

    // Fresh start: empty, in STOP, a download needs no stop.
    let env = call(&mut s, fresh);
    assert_eq!(env["data"]["fresh_storage"], true, "{env}");
    assert_eq!(env["data"]["instance"]["operating_state"], "stop", "{env}");
    let env = download(&mut s, false);
    assert_eq!(env["data"]["downloaded"], true, "{env}");
}

#[test]
fn ac070_plcsim_license_dialog_is_reported_as_blocked() {
    let mut s = online(&["--fake-arg=--plcsim-license-dialog"]);
    let args = json!({"action":"start","instance":SIM});
    let t = token(&mut s, "tia_plcsim", args.clone());
    let mut a = args;
    a["token"] = json!(t);
    let env = s.err("tia_plcsim", a, "TIA_DIALOG_BLOCKED");
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("license"),
        "{env}"
    );
    // Invalid instance names never reach the worker.
    let bad = json!({"action":"read_tags","instance":"a b","names":["x"]});
    s.err("tia_plcsim", bad, "VALIDATION_FAILED");
}

#[test]
fn ac070_no_password_field_in_any_online_schema() {
    let mut s = common::start(&[]);
    let tools = s.client.list_tools().expect("tools/list");
    let text = Value::Array(tools.clone()).to_string().to_lowercase();
    for t in ["tia_online", "tia_plcsim"] {
        assert!(text.contains(t), "{t} missing");
    }
    assert!(!text.contains("\"password\""), "a password property exists");
    let n = tools.len();
    assert!(n <= 25, "{n} tools");
}

const FOREIGN: &str = "foreign-sim";

fn foreign_target() -> Value {
    json!({"kind":"plcsim","instance":FOREIGN})
}

fn has_diag(env: &Value, needle: &str) -> bool {
    env["diagnostics"]
        .as_array()
        .is_some_and(|d| d.iter().any(|x| x.to_string().contains(needle)))
}

/// TLS certificate of a target other than an owned PLCSIM instance (here: an instance registered by someone else,
/// fake `--plcsim-foreign`): refused with CONFIRMATION_REQUIRED and the certificate details unless the call carries
/// `trust_certificate:true`, which is part of the token binding; with it the download and compare succeed.
#[test]
fn ac070_tls_certificate_needs_explicit_confirmation() {
    let mut s = online(&[
        "--allowed-target",
        "plcsim:foreign-sim",
        "--fake-arg=--plcsim-foreign=foreign-sim",
    ]);
    let dl = |trust: bool| json!({"action":"download","plc":"PLC_1","target":foreign_target(),"stop_cpu":true,"trust_certificate":trust});
    // download_check tells that the target may ask for a certificate confirmation.
    let env = s.ok(
        "tia_online",
        json!({"action":"download_check","plc":"PLC_1","target":foreign_target()}),
    );
    let tls = env["data"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == "tls_certificate")
        .cloned()
        .expect("tls_certificate check");
    assert!(tls["ok"].is_null(), "{tls}");
    assert!(
        tls["detail"].as_str().unwrap().contains("CONFIRMATION_REQUIRED"),
        "{tls}"
    );
    assert_eq!(env["data"]["ready"], true, "{env}");
    // Without trust: refused, certificate in diagnostics, nothing downloaded.
    let t = env["data"]["token"].as_str().unwrap().to_owned();
    let mut a = dl(false);
    a["token"] = json!(t);
    let env = s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    assert!(
        env["error"]["message"]
            .as_str()
            .unwrap()
            .contains("TLS certificate"),
        "{env}"
    );
    let hint = env["error"]["hint"].as_str().unwrap();
    assert!(
        hint.contains("trust_certificate:true") && hint.contains("NEW token"),
        "{hint}"
    );
    assert!(has_diag(&env, "thumbprint="), "{env}");
    assert!(has_diag(&env, "tls_verification:confirmation_required"), "{env}");
    // A token issued without trust does not cover a call with trust (and vice versa).
    let t = token(&mut s, "tia_online", dl(false));
    let mut a = dl(true);
    a["token"] = json!(t);
    let env = s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    assert!(
        !env["error"]["message"].as_str().unwrap().contains("TLS"),
        "{env}"
    );
    let t = token(&mut s, "tia_online", dl(true));
    let mut a = dl(false);
    a["token"] = json!(t);
    let env = s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    assert!(
        !env["error"]["message"].as_str().unwrap().contains("TLS"),
        "{env}"
    );
    // The binding names it.
    let env = s.ok(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":dl(true)}),
    );
    assert_eq!(
        env["data"]["binding"]["target"],
        format!("PLC_1@plcsim:{FOREIGN}#trust_certificate"),
        "{env}"
    );
    // download_check with trust issues a token for the trusting download only.
    let env = s.ok(
        "tia_online",
        json!({"action":"download_check","plc":"PLC_1","target":foreign_target(),"trust_certificate":true}),
    );
    assert_eq!(env["data"]["trust_certificate"], true, "{env}");
    let t = env["data"]["token"].as_str().unwrap().to_owned();
    let mut a = dl(true);
    a["token"] = json!(t);
    let env = s.ok("tia_online", a);
    assert_eq!(env["data"]["downloaded"], true, "{env}");
    assert_eq!(
        env["data"]["download"]["tls_verification"]["decision"], "trusted_on_confirmation",
        "{env}"
    );
    assert!(
        env["data"]["download"]["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["decision"].as_str().unwrap().contains("explicit confirmation")),
        "{env}"
    );
    // Compare: without trust refused with the certificate, with trust identical.
    let cmp = |trust: bool| json!({"action":"compare","plc":"PLC_1","target":foreign_target(),"trust_certificate":trust});
    let t = token(&mut s, "tia_online", cmp(false));
    let mut a = cmp(false);
    a["token"] = json!(t);
    let env = s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    assert!(
        env["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("trust_certificate:true"),
        "{env}"
    );
    assert!(has_diag(&env, "subject=CN=foreign-sim"), "{env}");
    let t = token(&mut s, "tia_online", cmp(true));
    let mut a = cmp(true);
    a["token"] = json!(t);
    let env = s.ok("tia_online", a);
    assert_eq!(env["data"]["identical"], true, "{env}");
    // A foreign instance is never stopped.
    let stop = json!({"action":"stop","instance":FOREIGN});
    let t = token(&mut s, "tia_plcsim", stop.clone());
    let mut a = stop;
    a["token"] = json!(t);
    s.err("tia_plcsim", a, "VALIDATION_FAILED");
}

/// A device target asks for its TLS certificate too: CONFIRMATION_REQUIRED without trust; with trust the
/// certificate passes and the (fake, unreachable) network is the next failure.
#[test]
fn ac070_device_certificate_confirmation() {
    let mut s = online(&["--allowed-target", "device:192.168.0.1/plc_1"]);
    let target =
        json!({"kind":"device","ip":"192.168.0.1","pn_name":"plc_1","pc_interface":"Fake Ethernet Adapter"});
    let cmp = |trust: bool| json!({"action":"compare","plc":"PLC_1","target":target.clone(),"trust_certificate":trust});
    let t = token(&mut s, "tia_online", cmp(false));
    let mut a = cmp(false);
    a["token"] = json!(t);
    let env = s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    assert!(has_diag(&env, "thumbprint="), "{env}");
    let t = token(&mut s, "tia_online", cmp(true));
    let mut a = cmp(true);
    a["token"] = json!(t);
    s.err("tia_online", a, "OPENNESS_EXCEPTION");
    // (A device download needs the IP among the CPU's configured addresses, which the sample has not: the
    // download refusal path is covered with a foreign PLCSIM instance above.)
    // Password fields still do not exist.
    let mut a = json!({"action":"compare","plc":"PLC_1","target":target,"trust_certificate":true});
    a["password"] = json!("secret");
    let env = s.err("tia_online", a, "VALIDATION_FAILED");
    assert!(!env.to_string().contains("secret"), "{env}");
}

// ---------------------------------------------------------------------------------------------
// ADR-0023: passwords typed by a person in the tia-mcp dialog (the fake simulates the person with
// --password-dialog; the real worker has no such switch).

fn download_pw(stop_cpu: bool) -> Value {
    let mut a = download_args(stop_cpu);
    a["interactive_password"] = json!(true);
    a
}

#[test]
fn adr0023_interactive_password_is_part_of_the_token_binding() {
    let mut s = online(&["--fake-arg=--plc-protected", "--fake-arg=--password-dialog=enter"]);
    start_sim(&mut s);
    // A token without interactive_password does not cover a call with it (and the reverse).
    let t = token(&mut s, "tia_online", download_args(false));
    let mut a = download_pw(false);
    a["token"] = json!(t);
    s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    let t = token(&mut s, "tia_online", download_pw(false));
    let mut a = download_args(false);
    a["token"] = json!(t);
    s.err("tia_online", a, "CONFIRMATION_REQUIRED");
    // download_check with interactive_password issues a token that covers exactly that.
    let env = s.ok(
        "tia_online",
        json!({"action":"download_check","plc":"PLC_1","target":sim_target(),"interactive_password":true}),
    );
    assert_eq!(env["data"]["interactive_password"], true, "{env}");
    let checks = env["data"]["checks"].as_array().unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["check"] == "password" && c["ok"].is_null()),
        "{env}"
    );
    let mut a = download_pw(false);
    a["token"] = env["data"]["token"].clone();
    let env = s.ok("tia_online", a);
    assert_eq!(env["data"]["downloaded"], true, "{env}");
    let pw = &env["data"]["download"]["password"];
    assert_eq!(pw["outcome"], "entered", "{env}");
    assert_eq!(pw["kind"], "ModuleWriteAccessPassword");
    assert_eq!(pw["prompts"], 1);
}

#[test]
fn adr0023_cancelled_dialog_is_password_cancelled() {
    for (answer, code) in [
        ("cancel", "PASSWORD_CANCELLED"),
        ("timeout", "PASSWORD_CANCELLED"),
        ("no_desktop", "PASSWORD_REQUIRED"),
    ] {
        let mut s = online(&[
            "--fake-arg=--plc-protected",
            &format!("--fake-arg=--password-dialog={answer}"),
        ]);
        start_sim(&mut s);
        let t = token(&mut s, "tia_online", download_pw(false));
        let mut a = download_pw(false);
        a["token"] = json!(t);
        let env = s.call("tia_online", a);
        assert_eq!(env["error"]["code"], code, "{answer}: {env}");
        common::assert_envelope(&env);
    }
}

#[test]
fn adr0023_wrong_password_is_asked_again() {
    let mut s = online(&[
        "--fake-arg=--plc-protected",
        "--fake-arg=--password-dialog=wrong,enter",
    ]);
    start_sim(&mut s);
    let t = token(&mut s, "tia_online", download_pw(false));
    let mut a = download_pw(false);
    a["token"] = json!(t);
    let env = s.ok("tia_online", a);
    assert_eq!(env["data"]["download"]["password"]["prompts"], 2, "{env}");
    // Always wrong: TIA asks again until the limit, then PASSWORD_REQUIRED (too_many_attempts).
    let mut s = online(&["--fake-arg=--plc-protected", "--fake-arg=--password-dialog=wrong"]);
    start_sim(&mut s);
    let t = token(&mut s, "tia_online", download_pw(false));
    let mut a = download_pw(false);
    a["token"] = json!(t);
    let env = s.err("tia_online", a, "PASSWORD_REQUIRED");
    assert!(env.to_string().contains("too_many_attempts"), "{env}");
}

#[test]
fn adr0023_compare_asks_the_person_too() {
    let mut s = online(&["--fake-arg=--plc-protected", "--fake-arg=--password-dialog=enter"]);
    start_sim(&mut s);
    let cmp =
        |pw: bool| json!({"action":"compare","plc":"PLC_1","target":sim_target(),"interactive_password":pw});
    let t = token(&mut s, "tia_online", cmp(false));
    let mut a = cmp(false);
    a["token"] = json!(t);
    let env = s.err("tia_online", a, "PASSWORD_REQUIRED");
    assert!(
        env["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("interactive_password:true")
    );
    let t = token(&mut s, "tia_online", cmp(true));
    let mut a = cmp(true);
    a["token"] = json!(t);
    s.ok("tia_online", a);
}

#[test]
fn adr0023_protect_plc_configuration_then_download_asks_the_master_secret() {
    let mut s = online(&["--fake-arg=--password-dialog=enter"]);
    let env = s.ok(
        "tia_hw",
        json!({"action":"create_device","type_identifier":"OrderNumber:6ES7 511-1AK02-0AB0/V2.8","name":"PW_PLC","item_name":"PW_CPU"}),
    );
    assert_eq!(env["data"]["changed"], true, "{env}");
    let cpu = "Devices/PW_PLC/PW_CPU";
    let protect =
        |pw: bool| json!({"action":"protect_plc_configuration","path":cpu,"interactive_password":pw});
    // class D: a token is needed.
    s.err("tia_hw", protect(true), "CONFIRMATION_REQUIRED");
    // dry run reads the state.
    let mut dry = protect(false);
    dry["dry_run"] = json!(true);
    let t = token(&mut s, "tia_hw", dry.clone());
    dry["token"] = json!(t);
    let env = s.ok("tia_hw", dry);
    assert_eq!(env["data"]["before"], "without_password", "{env}");
    // Without interactive_password: PASSWORD_REQUIRED, nothing changed.
    let t = token(&mut s, "tia_hw", protect(false));
    let mut a = protect(false);
    a["token"] = json!(t);
    let env = s.err("tia_hw", a, "PASSWORD_REQUIRED");
    assert!(
        env["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("interactive_password:true"),
        "{env}"
    );
    let t = token(&mut s, "tia_hw", protect(true));
    let mut a = protect(true);
    a["token"] = json!(t);
    let env = s.ok("tia_hw", a);
    assert_eq!(env["data"]["after"], "with_password", "{env}");
    assert_eq!(env["data"]["password"]["outcome"], "entered");
    // Already protected: never changed by tia-mcp.
    let t = token(&mut s, "tia_hw", protect(true));
    let mut a = protect(true);
    a["token"] = json!(t);
    s.err("tia_hw", a, "VALIDATION_FAILED");
    // The download of that PLC asks for the confidential-data password.
    let plcs = s.ok("tia_project", json!({"action":"list_plc_software"}));
    let plc = plcs["data"]["plcs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["device_path"] == "Devices/PW_PLC")
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .expect("plc of PW_PLC");
    start_sim(&mut s);
    let dl =
        |pw: bool| json!({"action":"download","plc":plc,"target":sim_target(),"interactive_password":pw});
    let t = token(&mut s, "tia_online", dl(false));
    let mut a = dl(false);
    a["token"] = json!(t);
    let env = s.err("tia_online", a, "PASSWORD_REQUIRED");
    assert!(env.to_string().contains("PlcMasterSecretPassword"), "{env}");
    let t = token(&mut s, "tia_online", dl(true));
    let mut a = dl(true);
    a["token"] = json!(t);
    let env = s.ok("tia_online", a);
    let pw = &env["data"]["download"]["password"];
    assert_eq!(pw["kind"], "PlcMasterSecretPassword", "{env}");
    assert_eq!(pw["outcome"], "entered", "{env}");
    // The decision is a diagnostic on success too (as on a failed download).
    assert!(
        env["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "download_decision:pre:PlcMasterSecretPassword"
                && d["message"].as_str().unwrap().contains("handed to TIA Portal")),
        "{env}"
    );
    for line in s.audit_lines() {
        assert!(!line.to_lowercase().contains("\"password\":\""), "{line}");
    }
}

/// Calls a class-D action with a fresh token for exactly these arguments.
fn with_token(s: &mut common::Server, args: Value) -> Value {
    let t = token(s, "tia_online", args.clone());
    let mut a = args;
    a["token"] = json!(t);
    s.call("tia_online", a)
}

/// ADR-0026: typed go_online / go_offline. go_online is class D with an allowlisted target (no token for another
/// target), go_offline is class D bound to the PLC only; while online a block export answers PLC_ONLINE (not
/// OPENNESS_EXCEPTION) and the export set build stops with PLC_ONLINE; after go_offline the export works again.
#[test]
fn adr0026_go_online_and_go_offline_are_typed_class_d_actions() {
    let mut s = online(&[]);
    start_sim(&mut s);
    let on = json!({"action":"go_online","plc":"PLC_1","target":sim_target()});
    let off = json!({"action":"go_offline","plc":"PLC_1"});
    // Without a token: CONFIRMATION_REQUIRED; a target outside the allowlist gets no token.
    s.err("tia_online", on.clone(), "CONFIRMATION_REQUIRED");
    s.err("tia_online", off.clone(), "CONFIRMATION_REQUIRED");
    let other = json!({"action":"go_online","plc":"PLC_1","target":{"kind":"plcsim","instance":"other-sim"}});
    s.err(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":other}),
        "PERMISSION_MODE",
    );
    // The go_offline token names the PLC only: it does not cover another PLC.
    let env = s.ok(
        "tia_server",
        json!({"action":"issue_token","tool":"tia_online","arguments":off}),
    );
    assert_eq!(env["data"]["binding"]["target"], "PLC_1", "{env}");
    let mut wrong = json!({"action":"go_offline","plc":"PLC_2"});
    wrong["token"] = env["data"]["token"].clone();
    s.err("tia_online", wrong, "CONFIRMATION_REQUIRED");

    // Go online: the CPU reports online, exports answer PLC_ONLINE with the go_offline hint.
    let env = with_token(&mut s, on.clone());
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["online_state"], "online", "{env}");
    assert_eq!(env["data"]["previous_state"], "offline", "{env}");
    assert_eq!(env["data"]["changed"], true, "{env}");
    let env = with_token(&mut s, on.clone());
    assert_eq!(env["data"]["changed"], false, "already online: {env}");
    let env = s.ok(
        "tia_online",
        json!({"action":"download_check","plc":"PLC_1","target":sim_target()}),
    );
    assert_eq!(env["data"]["configuration"]["online_state"], "online", "{env}");
    let env = s.err(
        "tia_blocks",
        json!({"action":"export_xml","path":"PLC_1/Program blocks/Main"}),
        "PLC_ONLINE",
    );
    assert!(
        env["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("tia_online(action=go_offline"),
        "{env}"
    );
    s.err(
        "tia_code",
        json!({"action":"parse","plc":"PLC_1","limit":1,"cache":"refresh"}),
        "PLC_ONLINE",
    );

    // Go offline: exports work again (the session was not degraded).
    let env = with_token(&mut s, off.clone());
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["online_state"], "offline", "{env}");
    assert_eq!(env["data"]["changed"], true, "{env}");
    let env = with_token(&mut s, off);
    assert_eq!(env["data"]["changed"], false, "already offline: {env}");
    s.ok(
        "tia_blocks",
        json!({"action":"export_xml","path":"PLC_1/Program blocks/Main"}),
    );
}

/// ADR-0026, the field case: a person went online in TIA Portal (fake `--plc-online`). Exports answer PLC_ONLINE at
/// once; the server never goes offline by itself, but the agent can, after asking, with go_offline.
#[test]
fn adr0026_plc_put_online_by_a_person_is_taken_offline_only_by_go_offline() {
    let mut s = online(&["--fake-arg=--plc-online"]);
    s.err(
        "tia_blocks",
        json!({"action":"export_xml","path":"PLC_1/Program blocks/Main"}),
        "PLC_ONLINE",
    );
    s.err(
        "tia_blocks",
        json!({"action":"export_xml","path":"PLC_1/Program blocks/Main"}),
        "PLC_ONLINE",
    );
    let env = with_token(&mut s, json!({"action":"go_offline","plc":"PLC_1"}));
    assert_eq!(env["data"]["previous_state"], "online", "{env}");
    assert_eq!(env["data"]["online_state"], "offline", "{env}");
    s.ok(
        "tia_blocks",
        json!({"action":"export_xml","path":"PLC_1/Program blocks/Main"}),
    );
}

/// go_online / go_offline need mode online like every class-D action.
#[test]
fn adr0026_go_online_and_go_offline_need_mode_online() {
    for extra in [&[][..], &["--mode", "edit"][..]] {
        let mut s = common::start(extra);
        s.open_sample();
        s.err(
            "tia_online",
            json!({"action":"go_online","plc":"PLC_1","target":sim_target()}),
            "PERMISSION_MODE",
        );
        s.err(
            "tia_online",
            json!({"action":"go_offline","plc":"PLC_1"}),
            "PERMISSION_MODE",
        );
    }
}

// ADR-0023 amendment 2026-12-11: a CPU with user management and access control (fake `--plc-umac`) asks for user
// credentials when going online and in the middle of a download (after the hardware). The simulated person answers
// the user-credentials dialog (`enter` = a project user the PLC accepts, `anonymous` = the anonymous user the fake
// PLC gives no rights, `cancel`).

#[test]
fn umac_download_check_warns_before_a_partial_download() {
    let mut s = online(&["--fake-arg=--plc-umac", "--fake-arg=--password-dialog=enter"]);
    start_sim(&mut s);
    let check = |pw: bool| json!({"action":"download_check","plc":"PLC_1","target":sim_target(),"interactive_password":pw});
    let env = s.ok("tia_online", check(false));
    assert_eq!(
        env["data"]["configuration"]["access_control"], "enabled_with_access_control",
        "{env}"
    );
    let c = env["data"]["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == "user_legitimation")
        .cloned()
        .expect("user_legitimation check");
    assert_eq!(c["ok"], false, "{env}");
    assert!(c["detail"].as_str().unwrap().contains("PARTIAL"), "{c}");
    assert_eq!(env["data"]["ready"], false, "{env}");
    assert!(
        env["data"].get("token").is_none(),
        "no token while a check fails: {env}"
    );
    // With interactive_password the check is informational and a token is issued.
    let env = s.ok("tia_online", check(true));
    assert_eq!(env["data"]["ready"], true, "{env}");
    let mut a = download_pw(false);
    a["token"] = env["data"]["token"].clone();
    let env = s.ok("tia_online", a);
    assert_eq!(env["data"]["downloaded"], true, "{env}");
    let pw = &env["data"]["download"]["password"];
    assert_eq!(pw["kind"], "OnlineAuthenticationConfiguration", "{env}");
    assert_eq!(pw["outcome"], "entered");
    assert_eq!(pw["user_type"], "project_user");
    assert_eq!(pw["offered"], json!(["project_user", "anonymous_user"]));
    // Only types, never a user name: the result has no `name` anywhere.
    assert!(!env.to_string().contains("\"name\":\"fake"), "{env}");
    // Compare goes online with the same credentials dialog.
    let cmp = json!({"action":"compare","plc":"PLC_1","target":sim_target(),"interactive_password":true});
    let env = with_token(&mut s, cmp);
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["identical"], true, "{env}");
}

#[test]
fn umac_download_without_credentials_reports_a_partial_load() {
    for (answer, code, outcome) in [
        ("cancel", "PASSWORD_CANCELLED", "cancelled"),
        ("anonymous", "PASSWORD_REQUIRED", "rejected"),
        ("wrong", "PASSWORD_REQUIRED", "rejected"),
    ] {
        let mut s = online(&[
            "--fake-arg=--plc-umac",
            &format!("--fake-arg=--password-dialog={answer}"),
        ]);
        start_sim(&mut s);
        let env = with_token(&mut s, download_pw(false));
        assert_eq!(env["error"]["code"], code, "{answer}: {env}");
        common::assert_envelope(&env);
        let msg = env["error"]["message"].as_str().unwrap();
        assert!(msg.starts_with("download INTERRUPTED"), "{answer}: {msg}");
        assert!(
            msg.contains("PARTIAL") && msg.contains("CPU: STOP"),
            "{answer}: {msg}"
        );
        assert!(!msg.contains("nothing was downloaded"), "{answer}: {msg}");
        assert!(
            env["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("repeat the complete download"),
            "{answer}: {env}"
        );
        assert!(
            has_diag(&env, "download_interrupted:legitimation_during_transfer"),
            "{answer}: {env}"
        );
        assert!(
            has_diag(
                &env,
                &format!("password:OnlineAuthenticationConfiguration:{outcome}")
            ),
            "{answer}: {env}"
        );
        // The CPU holds a partial load: offline and online differ.
        if answer == "cancel" {
            let cmp =
                json!({"action":"compare","plc":"PLC_1","target":sim_target(),"interactive_password":true});
            let env = with_token(&mut s, cmp);
            // The simulated person cancels again: going online needs the credentials too.
            assert_eq!(env["error"]["code"], "PASSWORD_CANCELLED", "{env}");
            assert!(
                env["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("user credentials"),
                "{env}"
            );
        }
    }
    // Without interactive_password (token from issue_token, no download_check): the server refuses BEFORE anything
    // is loaded (nobody could answer the credentials): PASSWORD_REQUIRED, nothing downloaded, no partial load.
    let mut s = online(&["--fake-arg=--plc-umac", "--fake-arg=--password-dialog=enter"]);
    start_sim(&mut s);
    let env = with_token(&mut s, download_args(false));
    assert_eq!(env["error"]["code"], "PASSWORD_REQUIRED", "{env}");
    let msg = env["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("nothing was downloaded") && !msg.contains("PARTIAL"),
        "{env}"
    );
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("user name"),
        "{env}"
    );
    assert!(has_diag(&env, "user_legitimation"), "{env}");
    assert!(!has_diag(&env, "download_interrupted"), "{env}");
    // The CPU was not touched: a download with the credentials then works.
    let env = with_token(&mut s, download_pw(false));
    assert_eq!(env["data"]["downloaded"], true, "{env}");
}

#[test]
fn umac_go_online_asks_for_user_credentials() {
    let mut s = online(&[
        "--fake-arg=--plc-umac",
        "--fake-arg=--password-dialog=cancel,enter",
    ]);
    start_sim(&mut s);
    let on = |pw: bool| json!({"action":"go_online","plc":"PLC_1","target":sim_target(),"interactive_password":pw});
    let env = with_token(&mut s, on(false));
    assert_eq!(env["error"]["code"], "PASSWORD_REQUIRED", "{env}");
    assert!(
        env["error"]["hint"].as_str().unwrap().contains("user name"),
        "{env}"
    );
    let env = with_token(&mut s, on(true));
    assert_eq!(env["error"]["code"], "PASSWORD_CANCELLED", "{env}");
    let env = with_token(&mut s, on(true));
    assert_eq!(env["ok"], true, "{env}");
    assert_eq!(env["data"]["online_state"], "online", "{env}");
}
