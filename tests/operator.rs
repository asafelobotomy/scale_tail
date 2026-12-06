//! Becoming Tailscale's operator: the first refused change asks once (run0) and is tried again.
//! Runs against tests/fake/tailscale and tests/fake/run0.
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

struct Run {
    json: Value,
    code: i32,
    log: String,
    operator: Option<String>,
}

fn scale_tail(name: &str, run0: &str, already_operator: bool, args: &[&str]) -> Run {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("operator-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fake = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fake");
    let (log, operator) = (dir.join("calls.log"), dir.join("operator"));
    if already_operator {
        std::fs::write(&operator, "me\n").unwrap();
    }
    let o = Command::new(env!("CARGO_BIN_EXE_scale_tail"))
        .args(args)
        .env("PATH", format!("{}:{}", fake.display(), std::env::var("PATH").unwrap()))
        .env("FAKE_STATE", "running")
        .env("FAKE_LOG", &log)
        .env("FAKE_OPERATOR", &operator)
        .env("FAKE_RUN0", run0)
        .env_remove("FAKE_ROOT")
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    Run {
        json: serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {out}")),
        code: o.status.code().unwrap(),
        log: std::fs::read_to_string(&log).unwrap_or_default(),
        operator: std::fs::read_to_string(&operator).ok().map(|s| s.trim().to_string()),
    }
}

fn me() -> String {
    String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap().trim().to_string()
}

#[test]
fn a_refused_change_makes_this_account_the_operator_then_runs_again() {
    let r = scale_tail("allowed", "", false, &["disconnect", "--json"]);
    assert_eq!(r.json["ok"], true, "{}", r.json);
    assert_eq!(r.code, 0);
    assert_eq!(r.operator.as_deref(), Some(me().as_str()));
    let calls: Vec<&str> = r.log.lines().filter(|l| *l != "status --json").collect();
    assert_eq!(calls.len(), 4, "{}", r.log);
    assert_eq!(calls[0], "down");
    assert!(calls[1].starts_with("run0 /") && calls[1].ends_with(&format!("tailscale set --operator={}", me())), "{}", calls[1]);
    assert_eq!(calls[2], format!("set --operator={}", me()));
    assert_eq!(calls[3], "down");
}

#[test]
fn settings_and_exit_nodes_ask_the_same_way() {
    let r = scale_tail("set", "", false, &["config", "set", "shields_up", "true", "--json"]);
    assert_eq!(r.json["ok"], true, "{}", r.json);
    assert_eq!(r.log.lines().filter(|l| l.starts_with("run0 ")).count(), 1);
    let r = scale_tail("exit", "", false, &["exit-node", "none", "--json"]);
    assert_eq!(r.json["ok"], true, "{}", r.json);
}

#[test]
fn an_operator_is_never_asked() {
    let r = scale_tail("operator", "", true, &["disconnect", "--json"]);
    assert_eq!(r.json["ok"], true);
    assert!(!r.log.contains("run0"), "{}", r.log);
}

#[test]
fn a_cancelled_prompt_says_what_to_run_and_changes_nothing() {
    let r = scale_tail("denied", "deny", false, &["disconnect", "--json"]);
    assert_eq!(r.code, 1);
    assert_eq!(r.json["ok"], false);
    let e = r.json["error"].as_str().unwrap();
    assert!(e.contains("operator") && e.contains("sudo tailscale set --operator=$USER"), "{e}");
    assert_eq!(r.operator, None);
    assert_eq!(r.log.lines().filter(|l| *l == "down").count(), 1, "tried once, not again: {}", r.log);
}

#[test]
fn dry_runs_never_ask() {
    let r = scale_tail("dry", "", false, &["config", "set", "shields_up", "true", "--json", "--dry-run"]);
    assert!(!r.log.contains("run0"), "{}", r.log);
}
