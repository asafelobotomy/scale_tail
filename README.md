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

## Alongside another VPN

Tailscale and a VPN app (Proton VPN, WireGuard, OpenVPN, ...) can be on together: the VPN carries
internet traffic, Tailscale keeps reaching your devices. A small root service,
`scale_tail-vpn-guard`, starts with `tailscaled` and keeps the two out of each other's way
(routes, kill switches, DNS, exit node). See [docs/vpn.md](docs/vpn.md).

## Run

On Arch, install `scale_tail` from the AUR, or run it from a checkout:

    cargo run --release

Runtime needs: `tailscale`, `libnotify` (notify-send), `xdg-utils`, and `wl-clipboard` or `xclip`, and `zenity` for sending files.
The first change you make asks once for an admin password, to make your account Tailscale's operator
(`tailscale set --operator=$USER`); after that Tailscale takes changes without asking.

## Arch Linux

`packaging/aur/scale_tail/PKGBUILD` builds a release tarball and installs `scale_tail`, its desktop entry and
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

## License

MIT, see [LICENSE](LICENSE).
