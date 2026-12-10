//! Living alongside another VPN (Proton VPN, OpenVPN, WireGuard, ...).
//!
//! Tailscale and a full-tunnel VPN fight in three places unless something steps in:
//!
//! - **Tailscale's own traffic.** tailscaled marks its packets (fwmark 0x80000) and routes them
//!   by the `main` table, around every VPN. A VPN that keeps its default route in a table of its
//!   own (NetworkManager's WireGuard, so Proton VPN) is bypassed: Tailscale leaks this
//!   computer's real address, and a kill switch that blackholes `main` cuts Tailscale off.
//!   [`guard`] adds two rules ahead of Tailscale's: tailscaled's packets use `main` only for
//!   specific routes (the local network), and otherwise the VPN's table. Tailscale then runs
//!   inside the VPN.
//! - **The default route.** An exit node and the VPN both want all internet traffic, and
//!   Tailscale's rules come first. While the VPN is on, the exit node is paused; it comes back
//!   when the VPN goes off.
//! - **DNS.** Without systemd-resolved, Tailscale writes `/etc/resolv.conf` itself and
//!   NetworkManager writes the VPN's servers over it, back and forth. While the VPN is on,
//!   Tailscale's DNS is paused (the VPN's DNS is used); it comes back when the VPN goes off.
//!   With systemd-resolved both keep their own DNS (split DNS) and nothing is paused.
//!
//! [`guard`] runs as root from a NetworkManager dispatcher script on every connection change
//! (`packaging/60-scale-tail-vpn-guard`). The command line and the tray only read the result:
//! they refuse to turn on an exit node, or Tailscale's DNS where it would clash, while a VPN is on.

use super::*;
use serde::Serialize;
use std::path::Path;

/// What [`guard`] paused, so it can put it back. Readable by everyone (the page shows it).
pub(crate) const GUARD_STATE: &str = "/var/lib/scale_tail/vpn-guard.json";
/// The dispatcher script the package installs; without it nothing is paused or routed.
pub(crate) const DISPATCHER: &str = "/usr/lib/NetworkManager/dispatcher.d/60-scale-tail-vpn-guard";
/// tailscaled's packet mark (`TailscaleBypassMark` with its mask).
const TS_MARK: &str = "0x80000/0xff0000";
/// Our rules, ahead of Tailscale's 5210 (its own packets -> `main`).
const PRIO_LOCAL: u32 = 5190;
const PRIO_VPN: u32 = 5195;

// ---------- finding the VPN ----------

/// A route as `ip -j route show table all` prints it.
#[derive(Deserialize, Default, Clone, Debug)]
pub(crate) struct Route {
    #[serde(default)]
    pub(crate) dst: String,
    #[serde(default)]
    pub(crate) dev: Option<String>,
    #[serde(default)]
    pub(crate) table: Option<String>,
}

/// A VPN other than Tailscale that carries all internet traffic.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct OtherVpn {
    /// What NetworkManager calls the connection, else the interface.
    pub(crate) name: String,
    pub(crate) dev: String,
    /// The routing table holding its IPv4 / IPv6 default route, when that isn't `main`.
    pub(crate) table4: Option<String>,
    pub(crate) table6: Option<String>,
}

/// Routes that send all traffic somewhere (`default`, or the two halves VPNs use instead).
fn catches_all(dst: &str) -> bool {
    matches!(dst, "default" | "0.0.0.0/0" | "0.0.0.0/1" | "128.0.0.0/1" | "::/0" | "::/1" | "8000::/1")
}

/// A table name `ip rule` may be given (NetworkManager uses numbers).
fn plain_table(t: &str) -> bool {
    !t.is_empty() && t.len() <= 32 && t.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// A tunnel interface that isn't Tailscale's: no link layer (WireGuard, tun: ARPHRD_NONE) or PPP.
pub(crate) fn is_other_tunnel(name: &str, link_type: u32) -> bool {
    !name.starts_with("tailscale") && matches!(link_type, 65534 | 512)
}

/// The tunnel that holds a catch-all route, and the table it is in on each family.
pub(crate) fn find_vpn(routes4: &[Route], routes6: &[Route], tunnels: &[String]) -> Option<(String, Option<String>, Option<String>)> {
    let on_tunnel = |r: &&Route| catches_all(&r.dst) && r.dev.as_ref().is_some_and(|d| tunnels.contains(d));
    let dev = routes4.iter().find(on_tunnel).or_else(|| routes6.iter().find(on_tunnel))?.dev.clone()?;
    let table = |routes: &[Route]| {
        let r = routes.iter().find(|r| catches_all(&r.dst) && r.dev.as_deref() == Some(dev.as_str()))?;
        r.table.clone().filter(|t| t != "main" && plain_table(t))
    };
    Some((dev.clone(), table(routes4), table(routes6)))
}

/// Splits one `nmcli -t` line, where `\:` is a colon inside a field.
fn nmcli_fields(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.last_mut().unwrap().extend(chars.next()),
            ':' => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out
}

/// The name of the connection behind `dev`, from `nmcli -t -f NAME,TYPE,DEVICE connection show
/// --active`. A `vpn` connection (OpenVPN) lists its parent device, not its tunnel.
pub(crate) fn vpn_name(nmcli: &str, dev: &str) -> String {
    let rows: Vec<Vec<String>> = nmcli.lines().map(nmcli_fields).filter(|f| f.len() == 3).collect();
    rows.iter()
        .find(|f| f[2] == dev)
        .or_else(|| rows.iter().find(|f| f[1] == "vpn"))
        .map(|f| f[0].clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| dev.to_string())
}

fn tunnels() -> Vec<String> {
    let Ok(dir) = std::fs::read_dir("/sys/class/net") else { return vec![] };
    dir.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let link_type = std::fs::read_to_string(e.path().join("type")).ok()?.trim().parse().ok()?;
            is_other_tunnel(&name, link_type).then_some(name)
        })
        .collect()
}

async fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().await.ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn routes(family: &str) -> Vec<Route> {
    output("ip", &["-j", family, "route", "show", "table", "all"]).await.and_then(|o| serde_json::from_str(&o).ok()).unwrap_or_default()
}

/// The VPN carrying this computer's traffic, if there is one besides Tailscale.
pub(crate) async fn detect() -> Option<OtherVpn> {
    let tunnels = tunnels();
    if tunnels.is_empty() {
        return None;
    }
    let (dev, table4, table6) = find_vpn(&routes("-4").await, &routes("-6").await, &tunnels)?;
    let nmcli = output("nmcli", &["-t", "-f", "NAME,TYPE,DEVICE", "connection", "show", "--active"]).await.unwrap_or_default();
    Some(OtherVpn { name: vpn_name(&nmcli, &dev), dev, table4, table6 })
}

/// Whether systemd-resolved answers for this computer. Without it, Tailscale's DNS takes over
/// `/etc/resolv.conf` for every app.
pub(crate) fn resolved_in_use() -> bool {
    let link = std::fs::read_link("/etc/resolv.conf").map(|l| l.to_string_lossy().contains("systemd/resolve")).unwrap_or(false);
    link || std::fs::read_to_string("/etc/resolv.conf").is_ok_and(|t| t.lines().any(|l| l.split_whitespace().eq(["nameserver", "127.0.0.53"])))
}

// ---------- what was paused ----------

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub(crate) struct PausedExit {
    /// What `tailscale set --exit-node=` takes back: an address, or `auto:any`.
    pub(crate) target: String,
    pub(crate) name: String,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub(crate) struct GuardState {
    #[serde(default)]
    pub(crate) vpn: String,
    #[serde(default)]
    pub(crate) exit_node: Option<PausedExit>,
    #[serde(default)]
    pub(crate) dns_paused: bool,
}

pub(crate) fn load_state(path: &Path) -> GuardState {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_state(path: &Path, st: &GuardState) -> Result<(), String> {
    if *st == GuardState::default() {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(st).unwrap_or_default()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    ClearExit,
    SetExit(String),
    DnsOff,
    DnsOn,
}

impl Step {
    fn args(&self) -> Vec<String> {
        match self {
            Step::ClearExit => vec!["set".into(), "--exit-node=".into()],
            Step::SetExit(t) => vec!["set".into(), format!("--exit-node={t}")],
            Step::DnsOff => vec!["set".into(), "--accept-dns=false".into()],
            Step::DnsOn => vec!["set".into(), "--accept-dns=true".into()],
        }
    }
}

/// What to change in Tailscale's settings, and what is paused afterwards. `exit_now` is the exit
/// node in use, as an address and a name (`None` when Tailscale can't say).
pub(crate) fn plan_guard(vpn: Option<&str>, direct_dns: bool, prefs: &Prefs, exit_now: Option<PausedExit>, st: &GuardState) -> (Vec<Step>, GuardState) {
    let mut steps = vec![];
    let mut next = st.clone();
    let exit_on = prefs.exit_node_in_use();
    match vpn {
        Some(name) => {
            next.vpn = name.to_string();
            if exit_on {
                steps.push(Step::ClearExit);
                let target = if !prefs.auto_exit_node.is_empty() {
                    Some(PausedExit { target: "auto:any".into(), name: "the suggested exit node".into() })
                } else {
                    exit_now.or_else(|| (!prefs.exit_node_ip.is_empty()).then(|| PausedExit { target: prefs.exit_node_ip.clone(), name: prefs.exit_node_ip.clone() }))
                };
                // Keep the first one paused if Tailscale can't name this one.
                if target.is_some() {
                    next.exit_node = target;
                }
            }
            if direct_dns && prefs.corp_dns {
                steps.push(Step::DnsOff);
                next.dns_paused = true;
            }
        }
        None => {
            next.vpn.clear();
            if let Some(p) = next.exit_node.take() {
                // Someone picked another one meanwhile: theirs stays.
                if !exit_on {
                    steps.push(Step::SetExit(p.target));
                }
            }
            if std::mem::take(&mut next.dns_paused) && !prefs.corp_dns {
                steps.push(Step::DnsOn);
            }
        }
    }
    (steps, next)
}

// ---------- routing tailscaled through the VPN ----------

#[derive(Deserialize, Debug)]
struct Rule {
    #[serde(default)]
    priority: u32,
    #[serde(default)]
    table: String,
}

/// The rules wanted for one family: `(priority, table, extra args)`.
pub(crate) fn wanted_rules(table: Option<&str>) -> Vec<(u32, String, &'static [&'static str])> {
    match table {
        Some(t) => vec![(PRIO_LOCAL, "main".into(), &["suppress_prefixlength", "0"]), (PRIO_VPN, t.to_string(), &[])],
        None => vec![],
    }
}

async fn ip(args: &[&str]) -> Result<(), String> {
    let out = Command::new("ip").args(args).stdin(Stdio::null()).output().await.map_err(|e| format!("cannot run ip: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(format!("ip {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())) }
}

/// Puts this family's rules in the state [`wanted_rules`] says, touching only our priorities.
async fn set_rules(family: &str, table: Option<&str>) -> Result<(), String> {
    let have: Vec<Rule> = output("ip", &["-j", family, "rule", "show"]).await.and_then(|o| serde_json::from_str(&o).ok()).unwrap_or_default();
    let ours: Vec<(u32, String)> = have.into_iter().filter(|r| r.priority == PRIO_LOCAL || r.priority == PRIO_VPN).map(|r| (r.priority, r.table)).collect();
    let want = wanted_rules(table);
    if ours == want.iter().map(|(p, t, _)| (*p, t.clone())).collect::<Vec<_>>() {
        return Ok(());
    }
    for (prio, _) in &ours {
        ip(&[family, "rule", "del", "priority", &prio.to_string()]).await?;
    }
    for (prio, t, extra) in &want {
        let prio = prio.to_string();
        let mut args = vec![family, "rule", "add", "priority", &prio, "fwmark", TS_MARK, "lookup", t];
        args.extend_from_slice(extra);
        ip(&args).await?;
    }
    Ok(())
}

// ---------- the guard ----------

fn is_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).map(|l| l.split_whitespace().nth(2) == Some("0")))
        .unwrap_or(false)
}

/// `scale_tail vpn-guard`: makes Tailscale fit around the VPN that is on now, or puts back what
/// it paused when none is. Run as root by NetworkManager on each connection change.
pub(crate) async fn guard() -> i32 {
    if !is_root() {
        eprintln!("scale_tail vpn-guard: run as root (NetworkManager's dispatcher runs it)");
        return 1;
    }
    let state_path = Path::new(GUARD_STATE);
    let vpn = detect().await;
    let mut code = 0;
    let mut said = vec![];
    for (family, table) in [("-4", vpn.as_ref().and_then(|v| v.table4.as_deref())), ("-6", vpn.as_ref().and_then(|v| v.table6.as_deref()))] {
        if let Err(e) = set_rules(family, table).await {
            eprintln!("scale_tail vpn-guard: {e}");
            code = 1;
        }
    }
    if let Some(v) = &vpn {
        said.push(format!("{} ({}) is on", v.name, v.dev));
        if v.table4.is_some() || v.table6.is_some() {
            said.push("Tailscale's traffic goes through it".into());
        }
    }
    // tailscaled not running: its settings wait for the next change.
    let Some(prefs) = ts(&["debug", "prefs"]).await.ok().and_then(|o| serde_json::from_str::<Prefs>(&o).ok()) else {
        println!("scale_tail vpn-guard: {}; Tailscale isn't running", if said.is_empty() { "no VPN".to_string() } else { said.join(", ") });
        return code;
    };
    let st = load_state(state_path);
    // The exit node in use, by its address: Tailscale lists its devices even while stopped.
    let exit_now = fetch_status()
        .await
        .peers
        .iter()
        .find(|p| p.is_exit || (!prefs.exit_node_id.is_empty() && p.id == prefs.exit_node_id))
        .filter(|p| !p.ip.is_empty())
        .map(|p| PausedExit { target: p.ip.clone(), name: p.name.clone() });
    let (steps, next) = plan_guard(vpn.as_ref().map(|v| v.name.as_str()), !resolved_in_use(), &prefs, exit_now, &st);
    let mut next = next;
    for step in &steps {
        let args = step.args();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match ts(&args).await {
            Ok(_) => said.push(format!("tailscale {}", args.join(" "))),
            Err(e) => {
                eprintln!("scale_tail vpn-guard: tailscale {}: {e}", args.join(" "));
                code = 1;
                // Not done: remember it as it was, so the next change tries again.
                match step {
                    Step::ClearExit | Step::SetExit(_) => next.exit_node = st.exit_node.clone(),
                    Step::DnsOff | Step::DnsOn => next.dns_paused = st.dns_paused,
                }
            }
        }
    }
    if let Err(e) = save_state(state_path, &next) {
        eprintln!("scale_tail vpn-guard: {GUARD_STATE}: {e}");
        code = 1;
    }
    println!("scale_tail vpn-guard: {}", if said.is_empty() { "no VPN, nothing to do".to_string() } else { said.join("; ") });
    code
}

// ---------- what the page and tray show ----------

/// Why an exit node can't be turned on now, if it can't.
pub(crate) async fn exit_blocked() -> Option<String> {
    detect().await.map(|v| exit_refusal(&v))
}

/// Why Tailscale's DNS can't be turned on now, if it can't: only without systemd-resolved.
pub(crate) async fn dns_blocked() -> Option<String> {
    if resolved_in_use() { None } else { detect().await.map(|v| dns_refusal(&v)) }
}

/// Why an exit node can't be turned on now.
pub(crate) fn exit_refusal(v: &OtherVpn) -> String {
    format!("{} is on and carries all your internet traffic, so an exit node would fight it. Tailscale keeps working inside the VPN; turn the VPN off to use an exit node.", v.name)
}

/// Why Tailscale's DNS can't be turned on now (only without systemd-resolved).
pub(crate) fn dns_refusal(v: &OtherVpn) -> String {
    format!("{} is on and answers name lookups. Tailscale's DNS would replace it for every app on this computer, so it waits until the VPN goes off.", v.name)
}

/// The `vpn` part of `status --json`: `null`, or the VPN and what is paused for it.
pub(crate) fn vpn_json(v: Option<&OtherVpn>, st: &GuardState, guarded: bool, direct_dns: bool) -> serde_json::Value {
    let Some(v) = v else { return serde_json::Value::Null };
    serde_json::json!({
        "name": v.name,
        "device": v.dev,
        "guarded": guarded,
        "routed": v.table4.is_some() || v.table6.is_some(),
        "dns_direct": direct_dns,
        "exit_node_paused": st.exit_node.as_ref().map(|p| p.name.clone()),
        "dns_paused": st.dns_paused,
    })
}

pub(crate) fn guarded() -> bool {
    Path::new(DISPATCHER).exists()
}

pub(crate) async fn vpn_status() -> serde_json::Value {
    let st = load_state(Path::new(GUARD_STATE));
    vpn_json(detect().await.as_ref(), &st, guarded(), !resolved_in_use())
}

#[cfg(test)]
mod tests;
