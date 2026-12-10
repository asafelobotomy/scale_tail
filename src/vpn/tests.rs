//! Recorded from the netns rig (docs/vpn.md): tailscaled 1.106 + an OpenVPN "VPN" in three
//! routing styles.

use super::dns::{Dns, check};
use super::plan::{NFT_COMMENT, nft_steps, route_steps};
use super::*;

const LINKS: &str = r#"[{"ifname":"lo","flags":["LOOPBACK","UP","LOWER_UP"]},
 {"ifname":"tailscale0","flags":["POINTOPOINT","UP","LOWER_UP"],"linkinfo":{"info_kind":"tun"}},
 {"ifname":"h0","flags":["BROADCAST","UP","LOWER_UP"],"linkinfo":{"info_kind":"veth"}},
 {"ifname":"proton0","flags":["POINTOPOINT","UP","LOWER_UP"],"linkinfo":{"info_kind":"tun"}}]"#;
/// Proton/ExpressVPN/wg-quick style: default in table 1000, rule 100 "not fwmark".
const ROUTES_TABLE: &str = r#"[{"dst":"100.64.0.2","dev":"tailscale0","table":"52"},
 {"dst":"default","dev":"proton0","table":"1000"},{"dst":"default","gateway":"198.51.100.1","dev":"h0"}]"#;
const RULES_TABLE: &str = r#"[{"priority":0,"src":"all","table":"local"},
 {"priority":100,"not":null,"src":"all","fwmark":"0xca6c","table":"1000"},
 {"priority":5210,"src":"all","fwmark":"0x80000","fwmask":"0xff0000","table":"main"},
 {"priority":5270,"src":"all","table":"52"},{"priority":32766,"src":"all","table":"main"}]"#;
/// oysterAV's "Protect my VPNs": table 75 at 32000.
const RULES_OYSTER: &str = r#"[{"priority":0,"src":"all","table":"local"},
 {"priority":5210,"src":"all","fwmark":"0x80000","fwmask":"0xff0000","table":"main"},
 {"priority":5270,"src":"all","table":"52"},{"priority":32000,"src":"all","table":"75"},
 {"priority":32766,"src":"all","table":"main"}]"#;

fn vpn(table: &str) -> Vpn {
    Vpn { iface: "proton0".into(), table: table.into() }
}

fn cmds(steps: &[(String, Vec<String>)]) -> Vec<String> {
    steps.iter().map(|(_, a)| a.join(" ")).collect()
}

#[test]
fn finds_the_vpn_not_tailscale() {
    assert_eq!(find_vpn(LINKS, ROUTES_TABLE), Some(vpn("1000")));
    // OpenVPN's def1 routes in main count; Tailscale's exit-node default never does.
    let def1 = r#"[{"dst":"0.0.0.0/1","dev":"proton0"},{"dst":"default","dev":"tailscale0","table":"52"}]"#;
    assert_eq!(find_vpn(LINKS, def1), Some(vpn("main")));
    assert_eq!(find_vpn(LINKS, r#"[{"dst":"default","dev":"tailscale0","table":"52"}]"#), None);
    // A tunnel that is down, or carries no default route, is no VPN in use.
    assert_eq!(find_vpn(&LINKS.replace(r#""POINTOPOINT","UP","LOWER_UP"],"linkinfo":{"info_kind":"tun"}}]"#, r#""POINTOPOINT"]}]"#), ROUTES_TABLE), None);
    assert_eq!(find_vpn(LINKS, r#"[{"dst":"10.8.0.1","dev":"proton0"}]"#), None);
    assert_eq!(find_vpn("garbage", ROUTES_TABLE), None);
}

#[test]
fn names_the_vpn() {
    assert_eq!(vpn_name("proton0", "Wi-Fi:wlo1\nProtonVPN IE\\:117:proton0\n"), "ProtonVPN IE:117");
    assert_eq!(vpn_name("proton0", "Wi-Fi:wlo1\n"), "Proton VPN");
    assert_eq!(vpn_name("wg0", ""), "WireGuard");
    assert_eq!(vpn_name("tun3", ""), "VPN (tun3)");
}

#[test]
fn tailnet_goes_before_a_vpn_rule() {
    let s = cmds(&route_steps("-4", RULES_TABLE, Some(&vpn("1000"))));
    // Proton's rule at 100 already carries Tailscale's own traffic: only the tailnet rule.
    assert_eq!(s, ["ip -4 rule add lookup 52 suppress_prefixlength 0 priority 50"]);
    let earlier = RULES_TABLE.replace("\"priority\":100", "\"priority\":20");
    assert_eq!(cmds(&route_steps("-4", &earlier, Some(&vpn("1000")))), ["ip -4 rule add lookup 52 suppress_prefixlength 0 priority 19"]);
}

#[test]
fn tailscale_traffic_follows_a_late_vpn_table() {
    let s = cmds(&route_steps("-4", RULES_OYSTER, Some(&vpn("75"))));
    assert_eq!(
        s,
        ["ip -4 rule add lookup 52 suppress_prefixlength 0 priority 50", "ip -4 rule add fwmark 0x80000/0xff0000 lookup 75 priority 5200"]
    );
    // A VPN in main already gets it (Tailscale's own rule sends it to main).
    assert_eq!(cmds(&route_steps("-4", RULES_OYSTER, Some(&vpn("main")))).len(), 1);
}

#[test]
fn rules_settle_and_go_with_the_vpn() {
    let ours = RULES_OYSTER.replace(
        "{\"priority\":5210",
        "{\"priority\":50,\"src\":\"all\",\"table\":\"52\",\"suppress_prefixlen\":0},\
         {\"priority\":5200,\"src\":\"all\",\"fwmark\":\"0x80000\",\"fwmask\":\"0xff0000\",\"table\":\"75\"},{\"priority\":5210",
    );
    assert!(route_steps("-4", &ours, Some(&vpn("75"))).is_empty(), "nothing to do twice");
    assert_eq!(cmds(&route_steps("-4", &ours, None)), ["ip -4 rule del priority 50", "ip -4 rule del priority 5200"]);
    // Tailscale's own 5270 rule is never touched.
    assert!(route_steps("-4", RULES_TABLE, None).is_empty());
}

fn ruleset(rules: &str) -> String {
    format!(
        r#"{{"nftables":[{{"metainfo":{{}}}},
 {{"chain":{{"family":"inet","table":"vpnks","name":"output","handle":1,"type":"filter","hook":"output","prio":0,"policy":"drop"}}}},
 {{"chain":{{"family":"inet","table":"oysterav_killswitch","name":"output","handle":2,"type":"filter","hook":"output","prio":0,"policy":"accept"}}}},
 {{"chain":{{"family":"ip","table":"filter","name":"INPUT","handle":5,"type":"filter","hook":"input","prio":0,"policy":"accept"}}}},
 {{"chain":{{"family":"ip","table":"ts-filter","name":"out","handle":6,"type":"filter","hook":"output","prio":0,"policy":"drop"}}}},
 {{"rule":{{"family":"inet","table":"oysterav_killswitch","chain":"output","handle":9,"expr":[{{"match":{{"right":"proton*"}}}},{{"accept":null}}]}}}},
 {{"rule":{{"family":"inet","table":"oysterav_killswitch","chain":"output","handle":10,"expr":[{{"drop":null}}]}}}}{rules}]}}"#
    )
}

#[test]
fn kill_switches_let_tailscale0_out() {
    let s = cmds(&nft_steps(&ruleset(""), Some(&vpn("1000"))));
    let c = format!("comment \"{NFT_COMMENT}\"");
    assert_eq!(
        s,
        [
            format!("nft insert rule inet vpnks output oifname \"tailscale0\" accept {c}"),
            format!("nft insert rule inet oysterav_killswitch output oifname \"tailscale0\" accept {c}"),
        ]
    );
    let ours = format!(r#",{{"rule":{{"family":"inet","table":"vpnks","chain":"output","handle":33,"comment":"{NFT_COMMENT}","expr":[]}}}}"#);
    assert_eq!(cmds(&nft_steps(&ruleset(&ours), Some(&vpn("1000")))).len(), 1, "vpnks already has it");
    assert_eq!(cmds(&nft_steps(&ruleset(&ours), None)), ["nft delete rule inet vpnks output handle 33"]);
    assert!(nft_steps("", Some(&vpn("1000"))).is_empty());
}

#[test]
fn dns_follows_the_network() {
    let ts = "# resolv.conf(5) file generated by tailscale\nnameserver 100.100.100.100\n";
    let nm_vpn = "# Generated by NetworkManager\nnameserver 10.2.0.1\n";
    let old = "nameserver 192.168.178.1\n";
    // Tailscale holds the file but forwards to the Wi-Fi router's server: hand it the VPN's.
    assert_eq!(check(true, false, ts, old, Some(nm_vpn)), Dns::Refresh { restore_nm_file: true });
    // NetworkManager wrote last: Tailscale takes it again (and saves the VPN's servers).
    assert_eq!(check(true, false, nm_vpn, old, Some(nm_vpn)), Dns::Refresh { restore_nm_file: false });
    assert_eq!(check(true, false, ts, nm_vpn, Some(nm_vpn)), Dns::Fine);
    assert_eq!(check(false, false, nm_vpn, old, Some(nm_vpn)), Dns::Fine, "Tailscale DNS off");
    assert_eq!(check(true, true, ts, old, Some(nm_vpn)), Dns::Fine, "resolved's symlink");
    assert_eq!(check(true, false, ts, old, None), Dns::Fine, "no NetworkManager");
    assert_eq!(check(true, false, ts, old, Some("nameserver 127.0.0.53\n")), Dns::Fine);
}

#[test]
fn status_says_whether_the_guard_runs() {
    let v = vpn("1000");
    let st = r#"{"pid":1,"iface":"proton0","exit_node_saved":"vps"}"#;
    let j = status_json(st, true, Some((&v, "Proton VPN".into())));
    assert_eq!(j["name"], "Proton VPN");
    assert_eq!(j["guarded"], true);
    assert_eq!(j["exit_node_saved"], "vps");
    assert_eq!(status_json(st, false, Some((&v, "x".into())))["guarded"], false);
    assert_eq!(status_json("", true, Some((&v, "x".into())))["guarded"], false);
    assert!(status_json(st, true, None).is_null());
    assert!(guard_alive(&format!("{{\"pid\":{}}}", std::process::id())));
    assert!(!guard_alive("{}"));
}
