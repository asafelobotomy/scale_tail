# scale_tail

System-tray control centre for the Tailscale CLI, in Rust (single crate, StatusNotifierItem via `ksni`). Shells out to the `tailscale` CLI.

## Commands
- Run: `cargo run --release`.
- Build: `cargo build --release`.
- Test: `cargo test` (CONTRIBUTING.md; CI does not run tests, clippy or fmt).

## Layout
- `src/main.rs`: start-up and the main loop; `src/status.rs` the Tailscale model, `src/settings.rs` the app's own settings and update check, `src/actions.rs` what the menu does, `src/tray.rs` the tray menu. `src/cli.rs` (+ `src/cli/`: documents, ping, tests): the command line the uQ page uses (`status --full`, `config`, `exit-node`, `switch`, `logout`, `ping`, `update check`, `--dry-run` plans; see `uq/README.md`). `tests/cli.rs` runs it against `tests/fake/tailscale`.
- `src/vpn.rs` (+ `src/vpn/`: `plan.rs` routing rules and firewall openings, `dns.rs`, `guard.rs` the root service loop): Tailscale beside another VPN, `scale_tail vpn-guard`; units in `packaging/systemd/`, design and rig in `docs/vpn.md`.
- `packaging/`: desktop file, AppStream metainfo, icons (`gen_icons.py` generates them), SVGs. `packaging/aur/scale_tail/`: PKGBUILD and .SRCINFO (release tarball; regenerate .SRCINFO after edits).
- `uq/`: uQ desktop integration (quick-settings widget in `uq/widgets/`, Settings page in `uq/pages/scale-tail/`), installed to `/usr/share/uq/` by the PKGBUILD (it installs every file of each folder). Check with `uqctl integrations check --no-programs uq/` (uQ 0.3.0-rc.1 or later). Page is `uq_api = 3` (needs a uQ commit/release with it; CI pins `UQ_REV`). Tests: `node --test 'tests/uq/*.test.mjs'` (page logic and manifest) and `QT_QPA_PLATFORM=offscreen qmltestrunner -import tests/uq/stub -input tests/uq` (widget and page; `tests/uq/` holds uQ's page test kit, see its README).

## Conventions
- Rust edition 2024, MIT. Work on `main`.  `Cargo.lock` is committed.
- Version comes from `Cargo.toml`. When bumping it, also add a `<release version=... date=...>` entry in `packaging/io.github.asafelobotomy.scale_tail.metainfo.xml` (the existing releases are listed there; release notes ship in this metadata).
- CI (`ci.yml`) runs the checks on pushes to main, PRs and `v*` tags; a `v*` tag also writes the AUR files (`aur` artifact). The AUR is the only install route.
- Keep `scale_tail --version` output working.

## Gotchas
- Runtime needs: `tailscale`, `libnotify` (notify-send), `xdg-utils`, `wl-clipboard` or `xclip`, `zenity` (sending files). Controlling Tailscale without root needs `tailscale set --operator=$USER` as root: `src/operator.rs` does it on the first "Access denied" (run0, else pkexec, one polkit prompt) and retries; every change goes through `ts_change`, never plain `ts`.
