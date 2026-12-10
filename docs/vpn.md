# Tailscale beside another VPN

Tailscale and a VPN app (Proton VPN, Mullvad, ExpressVPN, WireGuard, OpenVPN, ...) can be on at
the same time. The VPN carries your internet traffic. Tailscale keeps reaching your devices,
device names keep working, and nothing leaks around the VPN. scale_tail's **VPN guard** makes
this work. It is a small root service that runs whenever `tailscaled` runs.

## What goes wrong without it

Each of these was reproduced in the test rig described below:

| Clash | What you see |
|---|---|
| The VPN's routing rule comes before Tailscale's (Proton, ExpressVPN and wg-quick use priority ~100; Tailscale uses 5270) | Tailnet devices and `100.100.100.100` go into the VPN. Devices can't be reached, and with Tailscale DNS on, **every name lookup fails**: the whole connection looks broken. |
| The VPN's kill switch, oysterAV's, or a deny-out firewall lets out only the VPN's interface | `tailscale0` is blocked, so devices can't be reached. |
| The VPN's routes are in a table checked after Tailscale's rules (oysterAV's "Protect my VPNs": table 75 at 32000) | Tailscale's own traffic leaves outside the tunnel. With a kill switch on, it's dropped and Tailscale can't connect. |
| No systemd-resolved: Tailscale and NetworkManager both write `/etc/resolv.conf` | Device names vanish when the VPN connects. Tailscale also keeps forwarding lookups to the old network's DNS server instead of the VPN's. |
| Tailscale exit node and VPN both on | Two tunnels want the internet. Depending on the VPN, one silently wins. |

## What the guard does

The guard does nothing until the network changes (`ip monitor`, `nft monitor`), then looks again.
It never polls.

While a VPN is up and Tailscale is connected:

- **Tailnet first:** `ip rule add lookup 52 suppress_prefixlength 0 priority 50`, placed lower
  still if a VPN rule is earlier. It covers Tailscale's own routes only, never an exit node's
  default route.
- **Tailscale's own traffic through the VPN:** `fwmark 0x80000/0xff0000 lookup <VPN table>
  priority 5200`. This is added only when the VPN's table comes after Tailscale's rules.
- **Kill switches:** each nftables output chain that drops traffic gets
  `oifname "tailscale0" accept` inserted at the top. An input chain that drops everything except
  the VPN gets `iifname "tailscale0" accept`. Each of these rules carries the comment
  `scale_tail: Tailscale alongside the VPN`. Tailscale's own tables are left alone. Proton's and
  other VPN apps' kill switches rebuild on reconnect, and the guard puts the opening back.
- **Exit node:** set aside while the VPN is up (saved in `/var/lib/scale_tail/exit-node`) and put
  back when the VPN goes. Choosing one while a VPN is up is refused, with the reason.

Always, while Tailscale runs, **DNS** is kept current when systemd-resolved isn't running. If
NetworkManager's servers (`/run/NetworkManager/resolv.conf`) differ from the ones Tailscale
forwards to, Tailscale DNS is turned off and on again. Tailscale then forwards to the VPN's
servers, so lookups stay inside the VPN, and device names keep working. With systemd-resolved,
nothing needs doing.

When the VPN goes, or the guard stops, its rules are removed. `scale_tail status --json` has a
`vpn` field, `{name, iface, guarded, exit_node_saved}` or `null`, and uQ's tile and page show it.
The guard's last run is in `/run/scale_tail/vpn-guard.json`, and its log is in
`journalctl -u scale_tail-vpn-guard`.

## By hand

    sudo scale_tail vpn-guard --once   # put things right once
    sudo scale_tail vpn-guard --off    # remove everything it added

## Test rig

The guard was tested with real programs in network namespaces: headscale 0.29 as the control
server, two tailscaled 1.106 nodes (one an exit node), and an OpenVPN tunnel named `proton0` set
up three ways: a priority-100 table like Proton's, `def1` routes in main, and oysterAV's table 75.
Two kill switch styles were used: a VPN app's own table, and oysterAV's. A dnsmasq on each side
showed which DNS server answered. In every style the guard brought back web access, tailnet
TCP, MagicDNS names, and lookups that go only to the VPN's server.
