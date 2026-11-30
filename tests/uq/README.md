# uQ integration tests

- `tst_widget.qml` loads the quick-settings tile (`uq/widgets/scale-tail`) with a fake `ctx`.
- `tst_page.qml` loads the Tailscale settings page (`uq/pages/scale-tail/Page.qml`) with the
  stub `org.uq.settings` module in `stub/` and `FakeContext.qml`.
- `tst_components.qml` checks the stub itself.
- `logic.test.mjs` tests `uq/pages/scale-tail/logic.js` and `page.toml` with Node (`load-logic.mjs`
  loads the logic without Qt, `toml-lite.mjs` reads the manifest).

`stub/`, `FakeContext.qml`, `tst_components.qml`, `load-logic.mjs` and `toml-lite.mjs` are uQ's kit
uq-pagetest, unchanged, at the version pinned in `uq/native.toml` (`scripts/check-uq-native.sh` checks it;
`--sync UQ_DIR` updates it).

From the repository root:

```
node --test 'tests/uq/*.test.mjs'
QT_QPA_PLATFORM=offscreen qmltestrunner -import tests/uq/stub -input tests/uq
```

(`/usr/lib/qt6/bin/qmltestrunner` on Arch.) Nothing under `tests/` is installed.
