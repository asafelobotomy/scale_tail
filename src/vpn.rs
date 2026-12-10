//! Tailscale alongside another VPN (Proton VPN, WireGuard, OpenVPN, ...).
//!
//! The two clash in four ways, each seen in the netns test rig (docs/vpn.md):
//! - Routing: a VPN whose policy rule comes before Tailscale's (Proton, ExpressVPN, wg-quick
//!   style, priority ~100 against Tailscale's 5270) sends the tailnet and 100.100.100.100 into the
//!   VPN, where they don't exist: devices and every name lookup stop working.
//! - Kill switches: a VPN's firewall (or oysterAV's) lets out only the VPN's interface, so
//!   tailscale0 is blocked.
//! - Tailscale's own traffic (marked 0x80000) skips a VPN whose routes live in their own table
//!   checked after Tailscale's rules (oysterAV's "Protect my VPNs": table 75, priority 32000): it
//!   leaves outside the tunnel, or is dropped by the kill switch.
//! - DNS without systemd-resolved: Tailscale and NetworkManager both write /etc/resolv.conf, and
//!   Tailscale keeps forwarding to the servers it saw first (the old network's, not the VPN's).
//!
//! `scale_tail vpn-guard` (root, started with tailscaled) fixes all four while a VPN is up and
//! undoes it when the VPN goes. The VPN keeps carrying internet traffic, so an exit node is set
//! aside while it is up and put back after. This file finds the VPN; `vpn/` holds the guard.

use serde_json::{Value, json};
use std::path::Path;

pub(crate) mod dns;
pub(crate) mod guard;
pub(crate) mod plan;
#[cfg(test)]
mod tests;

/// Where the guard says what it did, for `scale_tail status` (no secrets; world-readable).
pub(crate) const STATE_FILE: &str = "/run/scale_tail/vpn-guard.json";
/// Where an exit node set aside for a VPN is kept, so a reboot doesn't lose it.
pub(crate) const SAVED_EXIT_FILE: &str = "/var/lib/scale_tail/exit-node";

/// A tunnel that isn't Tailscale and carries the default route (in any routing table).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Vpn {
    pub(crate) iface: String,
    /// The table holding its default route ("main" when it is in the main table).
    pub(crate) table: String,
}

fn s(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn arr(text: &str) -> Vec<Value> {
    serde_json::from_str::<Value>(text).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default()
}

/// Tunnel names VPN apps use, for links whose kind `ip -d` doesn't show.
fn vpn_like_name(name: &str) -> bool {
    const PREFIXES: [&str; 15] =
        ["tun", "tap", "wg", "ppp", "ipsec", "vti", "proton", "pvpn", "nordlynx", "nordtun", "mullvad", "expressvpn", "cscotun", "gpd", "vpn"];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

/// `ip -j -d link` and `ip -j route show table all` -> the VPN, if one is up.
pub(crate) fn find_vpn(links_json: &str, routes_json: &str) -> Option<Vpn> {
    let tunnels: Vec<String> = arr(links_json)
        .iter()
        .filter(|l| {
            let name = s(l, "ifname");
            let kind = l.get("linkinfo").map(|i| s(i, "info_kind")).unwrap_or_default();
            let up = l.get("flags").and_then(Value::as_array).is_some_and(|f| f.iter().any(|x| x == "UP"));
            up && !name.starts_with("tailscale") && name != "lo" && (matches!(kind.as_str(), "tun" | "wireguard") || vpn_like_name(&name))
        })
        .map(|l| s(l, "ifname"))
        .collect();
    let routes = arr(routes_json);
    for want in ["default", "0.0.0.0/1"] {
        if let Some(r) = routes.iter().find(|r| s(r, "dst") == want && tunnels.contains(&s(r, "dev"))) {
            let table = s(r, "table");
            return Some(Vpn { iface: s(r, "dev"), table: if table.is_empty() { "main".into() } else { table } });
        }
    }
    None
}

/// A name for the VPN: NetworkManager's connection name on that device, else one from the
/// interface. `nm`: `nmcli -t -f NAME,DEVICE connection show --active`.
pub(crate) fn vpn_name(iface: &str, nm: &str) -> String {
    for line in nm.lines() {
        // nmcli -t escapes ':' in values as '\:'; the device is the last field.
        if let Some((name, dev)) = line.rsplit_once(':')
            && dev == iface
            && !name.ends_with('\\')
        {
            return name.replace("\\:", ":");
        }
    }
    let known = [("proton", "Proton VPN"), ("pvpn", "Proton VPN"), ("nordlynx", "NordVPN"), ("nordtun", "NordVPN"), ("mullvad", "Mullvad VPN"), ("expressvpn", "ExpressVPN"), ("wg", "WireGuard")];
    known.iter().find(|(p, _)| iface.starts_with(p)).map(|(_, n)| n.to_string()).unwrap_or_else(|| format!("VPN ({iface})"))
}

/// The guard's last word for `status --json`: `{name, iface, guarded, exit_node_saved}`, or null
/// when no VPN is up. `guarded` is false when the guard isn't running (then nothing is fixed).
pub(crate) fn status_json(state: &str, guard_alive: bool, vpn_now: Option<(&Vpn, String)>) -> Value {
    let st: Value = serde_json::from_str(state).unwrap_or(Value::Null);
    match vpn_now {
        None => Value::Null,
        Some((v, name)) => json!({
            "name": name,
            "iface": v.iface,
            "guarded": guard_alive && st.get("iface").and_then(Value::as_str) == Some(v.iface.as_str()),
            "exit_node_saved": st.get("exit_node_saved").cloned().unwrap_or(Value::Null),
        }),
    }
}

/// Whether the guard that wrote the state file is still running (its pid is alive).
pub(crate) fn guard_alive(state: &str) -> bool {
    let st: Value = serde_json::from_str(state).unwrap_or(Value::Null);
    st.get("pid").and_then(Value::as_u64).is_some_and(|pid| Path::new(&format!("/proc/{pid}")).exists())
}

/// Reads the network as the user (no password): the VPN, its name, and the guard's state.
pub(crate) async fn current() -> Value {
    let links = run(&["ip", "-j", "-d", "link"]).await;
    let routes = run(&["ip", "-j", "route", "show", "table", "all"]).await;
    let Some(v) = find_vpn(&links, &routes) else { return Value::Null };
    let nm = run(&["nmcli", "-t", "-f", "NAME,DEVICE", "connection", "show", "--active"]).await;
    let state = std::fs::read_to_string(STATE_FILE).unwrap_or_default();
    status_json(&state, guard_alive(&state), Some((&v, vpn_name(&v.iface, &nm))))
}

/// Runs a read-only tool, its stdout ("" when it can't run or fails).
pub(crate) async fn run(argv: &[&str]) -> String {
    let out = tokio::process::Command::new(argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(5), out).await {
        Ok(Ok(o)) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => String::new(),
    }
}
