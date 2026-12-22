//! `scale_tail vpn-guard`: runs as root beside tailscaled (scale_tail-vpn-guard.service, pulled
//! in by tailscaled.service) and keeps Tailscale and any other VPN working together. It sleeps
//! until the network changes (`ip monitor`, `nft monitor`), then looks again: no polling.
//!
//! While a VPN is up and Tailscale is connected: the tailnet rule, Tailscale's own traffic
//! through the VPN, openings for tailscale0 in kill switches (plan.rs), the exit node set aside
//! (the VPN carries internet traffic; it comes back when the VPN goes), and in all cases DNS kept
//! current (dns.rs). When the VPN goes, or the guard stops, its rules go too.

use super::dns::{self, Dns};
use super::plan::{Step, nft_steps, route_steps};
use super::{SAVED_EXIT_FILE, STATE_FILE, Vpn, find_vpn, run, vpn_name};
use crate::uq_problem::{self, Level};
use crate::status::{State, exit_target, fetch_status, ts};
use serde_json::{Value, json};
use std::os::unix::fs::MetadataExt;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

/// What the guard did, for the journal.
fn log(msg: &str) {
    // uq-diag: passed on (what was done, not a problem)
    uq_problem::problem(Level::Info, "scale_tail", &format!("vpn-guard: {msg}"));
}

/// Runs each step; a failure is logged and the rest still run (IPv6 may be off, a VPN's table
/// may vanish between reading and changing it). The labels of what worked.
async fn apply(steps: Vec<Step>) -> (Vec<String>, Vec<String>) {
    let (mut done, mut failed) = (vec![], vec![]);
    for (label, argv) in steps {
        let out = Command::new(&argv[0]).args(&argv[1..]).stdin(std::process::Stdio::null()).output().await;
        match out {
            Ok(o) if o.status.success() => {
                log(&label);
                done.push(label);
            }
            Ok(o) => {
                let why = String::from_utf8_lossy(&o.stderr).trim().to_string();
                uq_problem::warn("scale_tail", &format!("[SCALETAIL-001] {label}: {why}"));
                failed.push(format!("{label}: {why}"));
            }
            Err(e) => {
                uq_problem::warn("scale_tail", &format!("[SCALETAIL-001] {label}: {} can't run: {e}", argv[0]));
                failed.push(format!("{label}: {e}"));
            }
        }
    }
    (done, failed)
}

/// The exit node: set aside while a VPN is up, put back when it has gone.
async fn exit_node(vpn: Option<&Vpn>, name: &str) -> Option<String> {
    let s = fetch_status().await;
    if !matches!(s.state, State::Running) {
        return std::fs::read_to_string(SAVED_EXIT_FILE).ok();
    }
    let using = s.peers.iter().find(|p| p.is_exit).map(exit_target);
    match (vpn, using) {
        (Some(_), Some(target)) => {
            let _ = std::fs::create_dir_all("/var/lib/scale_tail");
            if std::fs::write(SAVED_EXIT_FILE, &target).is_ok() && ts(&["set", "--exit-node="]).await.is_ok() {
                log(&format!("{name} carries internet traffic now: exit node {target} set aside until it goes"));
            }
        }
        (None, None) => {
            if let Ok(target) = std::fs::read_to_string(SAVED_EXIT_FILE) {
                let target = target.trim().to_string();
                if !target.is_empty() && ts(&["set", &format!("--exit-node={target}")]).await.is_ok() {
                    log(&format!("the VPN has gone: exit node {target} back in use"));
                }
                let _ = std::fs::remove_file(SAVED_EXIT_FILE);
            }
        }
        // An exit node chosen by hand since: the saved one is no longer wanted.
        (None, Some(_)) => {
            let _ = std::fs::remove_file(SAVED_EXIT_FILE);
        }
        (Some(_), None) => {}
    }
    std::fs::read_to_string(SAVED_EXIT_FILE).ok().map(|t| t.trim().to_string())
}

async fn keep_dns_current() {
    let prefs: Value = ts(&["debug", "prefs"]).await.ok().and_then(|o| serde_json::from_str(&o).ok()).unwrap_or(Value::Null);
    let corp_dns = prefs.get("CorpDNS").and_then(Value::as_bool).unwrap_or(false);
    let is_link = std::fs::symlink_metadata(dns::RESOLV).map(|m| m.file_type().is_symlink()).unwrap_or(true);
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let nm = std::fs::read_to_string(dns::NM_RESOLV).ok();
    let Dns::Refresh { restore_nm_file } = dns::check(corp_dns, is_link, &read(dns::RESOLV), &read(dns::TS_BACKUP), nm.as_deref()) else { return };
    if restore_nm_file && std::fs::write(dns::RESOLV, nm.unwrap_or_default()).is_err() {
        return;
    }
    if ts(&["set", "--accept-dns=false"]).await.is_ok() && ts(&["set", "--accept-dns=true"]).await.is_ok() {
        log("DNS: Tailscale now forwards to this network's servers (the VPN's while one is up)");
    }
}

/// Looks at the network once and puts things right. `off`: remove everything of ours.
pub(crate) async fn evaluate(off: bool) {
    let links = run(&["ip", "-j", "-d", "link"]).await;
    let routes = run(&["ip", "-j", "route", "show", "table", "all"]).await;
    let ts_link = links.contains("\"ifname\":\"tailscale0\"");
    let running = ts_link && !off && matches!(fetch_status().await.state, State::Running);
    let vpn = if running { find_vpn(&links, &routes) } else { None };
    let name = match &vpn {
        Some(v) => vpn_name(&v.iface, &run(&["nmcli", "-t", "-f", "NAME,DEVICE", "connection", "show", "--active"]).await),
        None => String::new(),
    };
    let mut steps = route_steps("-4", &run(&["ip", "-j", "rule"]).await, vpn.as_ref());
    steps.extend(route_steps("-6", &run(&["ip", "-j", "-6", "rule"]).await, vpn.as_ref()));
    steps.extend(nft_steps(&run(&["nft", "-j", "list", "ruleset"]).await, vpn.as_ref()));
    let (done, failed) = apply(steps).await;
    let saved = if off { None } else { exit_node(vpn.as_ref(), &name).await };
    if running {
        keep_dns_current().await;
    }
    let state = json!({
        "pid": std::process::id(),
        "iface": vpn.as_ref().map(|v| v.iface.clone()),
        "name": name,
        "table": vpn.as_ref().map(|v| v.table.clone()),
        "exit_node_saved": saved,
        "changed": done,
        "failed": failed,
    });
    let _ = std::fs::create_dir_all("/run/scale_tail");
    let _ = std::fs::write(STATE_FILE, format!("{state}\n"));
}

/// Starts a monitor (`ip monitor`, `nft monitor`) whose every line means "look again".
fn watch(argv: &'static [&'static str], tx: mpsc::UnboundedSender<()>) {
    tokio::spawn(async move {
        let Ok(mut child) = Command::new(argv[0]).args(&argv[1..]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true).spawn() else {
            uq_problem::warn(
                "scale_tail",
                &format!("[SCALETAIL-002] {} can't run; changes it would see are noticed only with the others", argv[0]),
            );
            return;
        };
        let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
        while let Ok(Some(_)) = lines.next_line().await {
            if tx.send(()).is_err() {
                break;
            }
        }
    });
}

pub(crate) async fn main(args: &[String]) -> i32 {
    if std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(1) != 0 {
        eprintln!("scale_tail vpn-guard: needs root (it runs as scale_tail-vpn-guard.service)");
        return 1;
    }
    match args {
        [] => {}
        [a] if a == "--once" => {
            evaluate(false).await;
            return 0;
        }
        [a] if a == "--off" => {
            evaluate(true).await;
            return 0;
        }
        _ => {
            eprintln!("usage: scale_tail vpn-guard [--once | --off]");
            return 2;
        }
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    watch(&["ip", "-o", "monitor", "link", "route", "rule"], tx.clone());
    watch(&["nft", "monitor", "ruleset"], tx);
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
    evaluate(false).await;
    loop {
        tokio::select! {
            got = rx.recv() => {
                if got.is_none() { break; }
                // A change comes in bursts (a VPN adds a link, routes, rules, a firewall): wait
                // for it to settle, look, then look once more for NetworkManager's DNS update.
                tokio::time::sleep(Duration::from_millis(800)).await;
                while rx.try_recv().is_ok() {}
                evaluate(false).await;
                tokio::time::sleep(Duration::from_secs(3)).await;
                while rx.try_recv().is_ok() {}
                evaluate(false).await;
            }
            _ = term.recv() => break,
        }
    }
    evaluate(true).await;
    log("stopped; its rules are gone");
    0
}
