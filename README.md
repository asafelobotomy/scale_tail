# scale_tail

A small system-tray control centre for the Tailscale CLI, written in Rust.

- Connect / disconnect, auto-connect on launch, start on login
- Pick or clear an exit node, or use the suggested one
- Browse peers: copy IPs / DNS names, ping, send files (Taildrop)
- Switch accounts
- Toggle Tailscale DNS, subnet routes, LAN access with exit node, shields up,
  Tailscale SSH and advertising this machine as an exit node
- Login prompt when Tailscale needs auth
- Update checker: notifies about new GitHub releases (toggle in Settings)

Talks to the `tailscale` CLI and shows up as a StatusNotifierItem (KDE, GNOME with AppIndicator, etc).

## Run

On Arch, install `scale_tail` from the AUR, or run it from a checkout:

    cargo run --release

Runtime needs: `tailscale`, `libnotify` (notify-send), `xdg-utils`, and `wl-clipboard` or `xclip`, and `zenity` for sending files.
The first change you make asks once for an admin password, to make your account Tailscale's operator
(`tailscale set --operator=$USER`); after that Tailscale takes changes without asking.

## Arch Linux

`packaging/aur/PKGBUILD` builds a release tarball and installs `scale_tail`, its desktop entry and
the uQ integration below.

## uQ desktop

On the [uQ desktop](https://github.com/asafelobotomy/uq), Tailscale lives in quick settings
instead of the tray: a tile with an on/off switch, the current exit node and an exit-node picker
(`uq/`, see [uq/README.md](uq/README.md)), and Settings gets a **Tailscale** page under Apps: the
connection, the account, the exit node, the routes and local-network switches, and the list of
devices. The tray is not started there: the autostart entry
says `NotShowIn=uQ;`, and `scale_tail` exits when uQ is running (`scale_tail --tray` starts it
anyway).

`scale_tail status --json` prints a small summary of Tailscale's state (state, exit node, exit-node
options) for scripts.

## Alongside another VPN

Tailscale works together with a VPN such as Proton VPN, OpenVPN or WireGuard instead of fighting
it. The package installs a NetworkManager dispatcher script
(`/usr/lib/NetworkManager/dispatcher.d/60-scale-tail-vpn-guard`) that runs `scale_tail vpn-guard`
as root each time a connection changes. While another VPN carries all traffic:

- Tailscale's own traffic goes through that VPN, so it neither leaks this computer's address nor
  gets cut off by the VPN's kill switch. (Two `ip rule`s at priorities 5190 and 5195, only for a
  VPN that keeps its default route in a table of its own, like NetworkManager's WireGuard.)
- The exit node is paused: both would want all your traffic. Picking one is refused until the
  VPN is off.
- Without systemd-resolved, Tailscale's DNS is paused, so the VPN's DNS servers stay in
  `/etc/resolv.conf`. With systemd-resolved both keep their own DNS and nothing is paused.

When the VPN goes off, the exit node and DNS come back (unless you changed them meanwhile), and
the rules are removed. What was paused is kept in `/var/lib/scale_tail/vpn-guard.json`. To turn
this off: `ln -s /dev/null /etc/NetworkManager/dispatcher.d/60-scale-tail-vpn-guard`.

## License

MIT, see [LICENSE](LICENSE).
