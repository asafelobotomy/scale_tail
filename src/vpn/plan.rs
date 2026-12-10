//! What the guard changes, worked out from what `ip -j rule` and `nft -j list ruleset` say. Pure,
//! so the tests feed it recorded output; `guard.rs` runs the commands.

use super::{Vpn, arr, s};
use serde_json::Value;

/// Tailscale's routing table, and the mark on Tailscale's own (WireGuard, DERP, DNS) traffic.
pub(crate) const TS_TABLE: &str = "52";
const TS_MARK: &str = "0x80000";
const TS_MASK: &str = "0xff0000";
/// Tailscale's first rule sends its marked traffic to `main`; ours goes just before it.
const TS_FIRST_RULE: u64 = 5210;
const UNDERLAY_PRIO: u64 = 5200;
/// Where the tailnet rule goes unless a VPN's rule is even earlier.
const TAILNET_PRIO: u64 = 50;
/// Marks the nftables rules the guard adds, so it finds and removes only its own.
pub(crate) const NFT_COMMENT: &str = "scale_tail: Tailscale alongside the VPN";

pub(crate) type Step = (String, Vec<String>);

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

fn prio(r: &Value) -> u64 {
    r.get("priority").and_then(Value::as_u64).unwrap_or(0)
}

/// Ours: "lookup 52 suppress_prefixlength 0" (the tailnet and its routes, never an exit node's
/// default route) and the marked-traffic rule at 5200.
fn is_tailnet_rule(r: &Value) -> bool {
    s(r, "table") == TS_TABLE && r.get("suppress_prefixlen").and_then(Value::as_u64) == Some(0)
}

fn is_underlay_rule(r: &Value) -> bool {
    prio(r) == UNDERLAY_PRIO && s(r, "fwmark") == TS_MARK && s(r, "fwmask") == TS_MASK
}

/// The routing rules for one family (`-4` or `-6`): `rules` is `ip -j [-6] rule`. With `vpn`
/// (and Tailscale up) the tailnet goes first and Tailscale's own traffic follows the VPN; without,
/// our rules go.
pub(crate) fn route_steps(family: &str, rules_json: &str, vpn: Option<&Vpn>) -> Vec<Step> {
    let rules = arr(rules_json);
    // No rules read: that family is off (a kernel without IPv6) or `ip` failed; leave it be.
    if rules.is_empty() {
        return vec![];
    }
    let ours_tailnet: Vec<&Value> = rules.iter().filter(|r| is_tailnet_rule(r)).collect();
    let ours_underlay: Vec<&Value> = rules.iter().filter(|r| is_underlay_rule(r)).collect();
    let del = |r: &Value, what: &str| (format!("Remove {what}"), argv(&["ip", family, "rule", "del", "priority", &prio(r).to_string()]));
    let mut steps = vec![];
    let Some(vpn) = vpn else {
        steps.extend(ours_tailnet.iter().map(|r| del(r, "the tailnet rule")));
        steps.extend(ours_underlay.iter().map(|r| del(r, "the rule sending Tailscale through the VPN")));
        return steps;
    };
    // Earlier than every other rule but the kernel's `local` one (priority 0).
    let earliest = rules.iter().filter(|r| prio(r) > 0 && !is_tailnet_rule(r) && !is_underlay_rule(r)).map(prio).min().unwrap_or(u64::MAX);
    let want = TAILNET_PRIO.min(earliest.saturating_sub(1)).max(1);
    if !(ours_tailnet.len() == 1 && prio(ours_tailnet[0]) == want) {
        steps.extend(ours_tailnet.iter().map(|r| del(r, "the old tailnet rule")));
        let p = want.to_string();
        steps.push((
            "Send the tailnet and Tailscale's DNS to Tailscale, before the VPN".into(),
            argv(&["ip", family, "rule", "add", "lookup", TS_TABLE, "suppress_prefixlength", "0", "priority", &p]),
        ));
    }
    // Tailscale's own traffic: a VPN whose table is checked after Tailscale's rules (oysterAV's
    // table 75 at 32000) never sees it, so it would leave outside the tunnel.
    let vpn_rule = rules.iter().filter(|r| s(r, "table") == vpn.table && !is_tailnet_rule(r) && !is_underlay_rule(r)).map(prio).min();
    let needs_underlay = vpn.table != "main" && vpn_rule.is_some_and(|p| p > TS_FIRST_RULE);
    let have = ours_underlay.iter().any(|r| s(r, "table") == vpn.table);
    if needs_underlay && !have {
        steps.extend(ours_underlay.iter().map(|r| del(r, "the old rule for Tailscale's traffic")));
        steps.push((
            format!("Send Tailscale's own traffic through {}", vpn.iface),
            argv(&["ip", family, "rule", "add", "fwmark", &format!("{TS_MARK}/{TS_MASK}"), "lookup", &vpn.table, "priority", &UNDERLAY_PRIO.to_string()]),
        ));
    } else if !needs_underlay {
        steps.extend(ours_underlay.iter().map(|r| del(r, "the rule sending Tailscale through the VPN")));
    }
    steps
}

/// A firewall chain, as `nft insert/delete rule` names it.
#[derive(Clone, Debug, PartialEq)]
struct Chain {
    family: String,
    table: String,
    name: String,
    hook: String,
    drops: bool,
    mentions_vpn: bool,
    ours: Vec<u64>,
}

fn has_verdict(expr: &Value, verdicts: &[&str]) -> bool {
    expr.as_array().is_some_and(|e| e.iter().any(|x| verdicts.iter().any(|v| x.get(*v).is_some())))
}

fn chains(ruleset: &str, vpn_iface: &str) -> Vec<Chain> {
    let doc: Value = serde_json::from_str(ruleset).unwrap_or(Value::Null);
    let items = doc.get("nftables").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut out: Vec<Chain> = vec![];
    for it in &items {
        if let Some(c) = it.get("chain")
            && matches!(s(c, "hook").as_str(), "output" | "input")
            && s(c, "type") == "filter"
        {
            out.push(Chain {
                family: s(c, "family"),
                table: s(c, "table"),
                name: s(c, "name"),
                hook: s(c, "hook"),
                drops: s(c, "policy") == "drop",
                mentions_vpn: false,
                ours: vec![],
            });
        }
    }
    for it in &items {
        let Some(r) = it.get("rule") else { continue };
        let Some(c) = out.iter_mut().find(|c| c.family == s(r, "family") && c.table == s(r, "table") && c.name == s(r, "chain")) else { continue };
        if s(r, "comment") == NFT_COMMENT {
            c.ours.push(r.get("handle").and_then(Value::as_u64).unwrap_or(0));
            continue;
        }
        let expr = r.get("expr").cloned().unwrap_or(Value::Null);
        c.drops |= has_verdict(&expr, &["drop", "reject"]);
        let text = expr.to_string();
        c.mentions_vpn |= !vpn_iface.is_empty() && (text.contains(&format!("\"{vpn_iface}\"")) || text.contains(&format!("\"{}*\"", vpn_iface.trim_end_matches(|c: char| c.is_ascii_digit()))));
    }
    out
}

/// The firewall: with `vpn`, every output chain that drops (a VPN's kill switch, oysterAV's,
/// ufw's deny-out) lets tailscale0 out first, and an input chain that drops everything but the
/// VPN lets tailscale0 in too. Tailscale's own tables are left alone. Without `vpn`, ours go.
pub(crate) fn nft_steps(ruleset: &str, vpn: Option<&Vpn>) -> Vec<Step> {
    let mut steps = vec![];
    for c in chains(ruleset, vpn.map(|v| v.iface.as_str()).unwrap_or("")) {
        let wanted = vpn.is_some() && !c.table.starts_with("ts-") && c.drops && (c.hook == "output" || c.mentions_vpn);
        let base = ["nft", "insert", "rule", c.family.as_str(), c.table.as_str(), c.name.as_str()];
        if wanted && c.ours.is_empty() {
            let dir = if c.hook == "output" { "oifname" } else { "iifname" };
            let mut a = argv(&base);
            a.extend(argv(&[dir, "\"tailscale0\"", "accept", "comment", &format!("\"{NFT_COMMENT}\"")]));
            steps.push((format!("Let Tailscale through the firewall ({} {})", c.table, c.name), a));
        } else if !wanted {
            for h in &c.ours {
                let h = h.to_string();
                steps.push((
                    format!("Remove the Tailscale opening from {} {}", c.table, c.name),
                    argv(&["nft", "delete", "rule", c.family.as_str(), c.table.as_str(), c.name.as_str(), "handle", &h]),
                ));
            }
        }
    }
    steps
}
