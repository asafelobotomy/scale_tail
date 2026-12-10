//! Finding the VPN, and what the guard pauses and puts back.

use super::*;

fn route(dst: &str, dev: &str, table: Option<&str>) -> Route {
    Route { dst: dst.into(), dev: Some(dev.into()), table: table.map(Into::into) }
}

#[test]
fn tunnels_exclude_tailscale_and_ethernet() {
    assert!(is_other_tunnel("proton0", 65534));
    assert!(is_other_tunnel("tun0", 65534));
    assert!(is_other_tunnel("ppp0", 512));
    assert!(!is_other_tunnel("tailscale0", 65534));
    assert!(!is_other_tunnel("wlo1", 1));
    // Proton's kill switch dummy is an Ethernet-like device, not a VPN.
    assert!(!is_other_tunnel("pvpnksintrf0", 1));
}

#[test]
fn wireguard_in_its_own_table_is_found_with_the_table() {
    let tunnels = vec!["proton0".to_string()];
    let r4 = vec![route("default", "wlo1", None), route("default", "proton0", Some("245447468"))];
    let r6 = vec![route("::/0", "proton0", Some("245447468"))];
    assert_eq!(find_vpn(&r4, &r6, &tunnels), Some(("proton0".into(), Some("245447468".into()), Some("245447468".into()))));
}

#[test]
fn openvpn_in_main_needs_no_table() {
    let tunnels = vec!["tun0".to_string()];
    let r4 = vec![route("default", "wlo1", None), route("0.0.0.0/1", "tun0", None), route("128.0.0.0/1", "tun0", None)];
    assert_eq!(find_vpn(&r4, &[], &tunnels), Some(("tun0".into(), None, None)));
    let r4 = vec![route("default", "tun0", Some("main"))];
    assert_eq!(find_vpn(&r4, &[], &tunnels), Some(("tun0".into(), None, None)));
}

#[test]
fn split_tunnels_and_tailscale_are_not_vpns_here() {
    let tunnels = vec!["wg0".to_string()];
    // Only an office subnet through wg0; Tailscale's own table 52 never counts.
    let r4 = vec![route("default", "wlo1", None), route("10.8.0.0/16", "wg0", None), route("default", "tailscale0", Some("52"))];
    assert_eq!(find_vpn(&r4, &[], &tunnels), None);
}

#[test]
fn odd_table_names_are_not_passed_to_ip() {
    let tunnels = vec!["wg0".to_string()];
    let r4 = vec![route("default", "wg0", Some("x; rm -rf /"))];
    assert_eq!(find_vpn(&r4, &[], &tunnels), Some(("wg0".into(), None, None)));
}

#[test]
fn names_come_from_networkmanager() {
    let out = "Router? I Hardly Know Her!:802-11-wireless:wlo1\nProtonVPN CH\\:7:wireguard:proton0\nlo:loopback:lo\n";
    assert_eq!(vpn_name(out, "proton0"), "ProtonVPN CH:7");
    let out = "Home:802-11-wireless:wlo1\nWork VPN:vpn:wlo1\n";
    assert_eq!(vpn_name(out, "tun0"), "Work VPN");
    assert_eq!(vpn_name("", "wg0"), "wg0");
}

fn prefs(exit_id: &str, corp_dns: bool) -> Prefs {
    Prefs { exit_node_id: exit_id.into(), corp_dns, ..Default::default() }
}

#[test]
fn vpn_on_pauses_exit_node_and_direct_dns() {
    let used = Some(PausedExit { target: "100.64.0.2".into(), name: "vps".into() });
    let (steps, st) = plan_guard(Some("Proton"), true, &prefs("nABC", true), used, &GuardState::default());
    assert_eq!(steps, vec![Step::ClearExit, Step::DnsOff]);
    assert_eq!(st.exit_node.as_ref().unwrap().target, "100.64.0.2");
    assert!(st.dns_paused);
    assert_eq!(st.vpn, "Proton");
    // Again (another event while the VPN is still on): nothing more to do.
    let (steps, again) = plan_guard(Some("Proton"), true, &prefs("", false), None, &st);
    assert!(steps.is_empty());
    assert_eq!(again, st);
}

#[test]
fn with_resolved_dns_stays() {
    let (steps, st) = plan_guard(Some("Proton"), false, &prefs("", true), None, &GuardState::default());
    assert!(steps.is_empty());
    assert!(!st.dns_paused);
}

#[test]
fn vpn_off_puts_things_back() {
    let st = GuardState { vpn: "Proton".into(), exit_node: Some(PausedExit { target: "100.64.0.2".into(), name: "vps".into() }), dns_paused: true };
    let (steps, next) = plan_guard(None, true, &prefs("", false), None, &st);
    assert_eq!(steps, vec![Step::SetExit("100.64.0.2".into()), Step::DnsOn]);
    assert_eq!(next, GuardState::default());
}

#[test]
fn choices_made_meanwhile_are_kept() {
    let st = GuardState { vpn: "Proton".into(), exit_node: Some(PausedExit { target: "100.64.0.2".into(), name: "vps".into() }), dns_paused: true };
    // An exit node picked by hand, and DNS turned on by hand, while the VPN was on.
    let (steps, next) = plan_guard(None, true, &prefs("nOTHER", true), None, &st);
    assert!(steps.is_empty());
    assert_eq!(next, GuardState::default());
}

#[test]
fn suggested_exit_node_comes_back_as_suggested() {
    let p = Prefs { auto_exit_node: "any".into(), exit_node_id: "nX".into(), ..Default::default() };
    let (steps, st) = plan_guard(Some("Proton"), false, &p, None, &GuardState::default());
    assert_eq!(steps, vec![Step::ClearExit]);
    assert_eq!(st.exit_node.unwrap().target, "auto:any");
}

#[test]
fn rules_only_when_the_vpn_has_its_own_table() {
    assert!(wanted_rules(None).is_empty());
    let r = wanted_rules(Some("51820"));
    assert_eq!(r.iter().map(|(p, t, _)| (*p, t.as_str())).collect::<Vec<_>>(), vec![(5190, "main"), (5195, "51820")]);
    // Both come before Tailscale's own rule for its packets (5210).
    assert!(r.iter().all(|(p, _, _)| *p < 5210));
}

#[test]
fn state_round_trips_and_clears() {
    let dir = std::env::temp_dir().join(format!("scale_tail-guard-{}", std::process::id()));
    let path = dir.join("vpn-guard.json");
    let st = GuardState { vpn: "Proton".into(), exit_node: Some(PausedExit { target: "auto:any".into(), name: "x".into() }), dns_paused: true };
    save_state(&path, &st).unwrap();
    assert_eq!(load_state(&path), st);
    save_state(&path, &GuardState::default()).unwrap();
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(dir);
}
