# Spiridush Desktop: notes for agents

A Tauri 2 app (Rust, plain HTML/JS pages, no frontend build) that pairs a person's computer with a Spiridush admin
(genie-local's `admin/`) so the admin and its agents can see and drive it: screenshots, mouse and keyboard, the UI
tree, apps, clipboard, shell, files, and its local models (Ollama). One code base for macOS, Windows and Linux.
README.md says what it does for the person; this file is how to work on it.

## Layout

- `src-tauri/src/lib.rs`: the app (plugins, windows, the commands the pages call); `bridge.rs`: the one WebSocket
  to the hub, pairing, reconnecting, the state it reports; `actions.rs`: the commands the hub may send; `models.rs`:
  the `ollama` command (allowlist and streaming; its tests); `config.rs`: `config.json` in the app's config dir;
  `overlay.rs`, `tray.rs`.
- `ui/`: Settings, the chat window and the on-screen overlay (`frontendDist` is `../ui` as it is). `ui/wisp.js` is a
  hand copy of Spiridush's brand mark, not imported from the admin.
- `.github/workflows/desktop.yml`: CI, one job per OS, then the `desktop-latest` pre-release.

## Build and test

- `cd src-tauri && cargo test`, `cargo check`, `cargo tauri build --bundles deb appimage` (or
  `npx @tauri-apps/cli@2 build`, as CI does). macOS and Windows build only on their own OS (CI).
- `package.json`'s scripts (`check`, `test`, `build:linux`) do the same through `scripts/box-cargo.sh`, with the
  box's defaults: rustup's cargo even when PATH lacks `~/.cargo/bin` (the admin's runs get its service's PATH),
  cargo's output in `$CARGO_TARGET_DIR`, else `~/.cache/spiridush-desktop-target`, and 4 jobs. They are there for
  the admin's Run buttons (the admin runs them in a scope with OOMPolicy=kill, but no memory cap unless the app's
  Runs row sets one). No npm dependencies, and no `beforeBuildCommand`: the Tauri CLI builds the same with the file
  as without it (checked 2026-12-19: the same steps, the same two bundles, nothing installed, no lockfile).
- **On a shared box, keep cargo's output outside the project**: a debug and a release build make several GB, and the
  admin's project scan walks every file of the folder but `node_modules` and `.git`. Run heavy builds in a capped
  scope (`systemd-run --user --scope -p MemoryMax=6G -p OOMPolicy=kill …`); the release profile is fat LTO with one
  codegen unit, so its last step is long and single-threaded.
- Linux libraries: README.md's list. `patchelf` is needed only by the AppImage's GStreamer plugin
  (`bundleMediaFramework`, not set); linuxdeploy carries its own. Tauri keeps linuxdeploy and its plugins in
  `~/.cache/tauri` (downloaded from GitHub the first time).

## The protocol belongs to the hub

- The hub is genie-local's `admin/server/browser-bridge.mjs`, shared with the Chrome extension. It owns the frames,
  the close codes, the commands and the state's shape; the written reference is
  `admin/docs/remote-control-protocol.md` there (README's Protocol links it). Change the hub's side first, then this
  app, never the other way.
- The command names (`actions.rs`) are also used by the admin's Remote Control page (`desktop-control.tsx`) and its
  MCP tools (`browsers-mcp.mjs`, `desktop_*`): rename or remove one and they break. Adding a command or an optional
  argument is safe.
- Close codes as the app reads them (`after_close` in `bridge.rs`, tested): 4401 forgets the token (revoked,
  unknown, or a wrong pairing code), 4409 waits 5 minutes (another copy took over), 4426 keeps the token and shows
  "This server needs a newer Spiridush Desktop" (Settings, the tray), trying again after 6 hours or Reconnect,
  anything else retries with a backoff up to 30 s. A refusal the app can recover from must never use 4401.
- The protocol's version: `PROTO` in `bridge.rs` (1), sent as `proto` in the claim and the hello (`first_frame`);
  the hub's `proto` and `minProto` from its `paired`, `welcome` and `refused` frames are kept in the status (Settings
  says when the hub speaks a newer one). Raise `PROTO` only with the hub, by the doc's rule. `info.version` (the
  app's version) is sent too, and shown on the Remote Control page beside the protocol.
- Versions: a patch for what changes no capability (a fix, a field added to the state or the frames: 0.1.1, 0.3.1),
  a minor for a new capability (Linux builds 0.2.0, local models 0.3.0). Cargo.toml and tauri.conf.json together.

## Never change

- The bundle identifier `ai.teleporthq.spiridus.desktop` (tauri.conf.json): it names the config dir holding the
  pairing token and the macOS permissions (Screen Recording, Accessibility) given to the app. Changing it unpairs
  every install and asks for the permissions again.
- The crate name `spiridus-desktop` (Cargo.toml): it is the deb's package name, so its upgrade path.
- The release file names and the `desktop-latest` tag, while the admin links to them by name.
- `config.json`'s fields: add with defaults (`#[serde(default)]`), never rename.

## Releases

Every push to main builds and replaces the files of this repo's `desktop-latest` pre-release (unsigned test builds;
macOS ad-hoc signed). No updater: an installed app talks only to its server, never to GitHub; people update by
downloading again. The workflow needs no secret (only `GITHUB_TOKEN`); signing, when it comes, adds some here. A
token pushing this repo needs Workflows write, or pushes touching `.github/workflows` are refused.

## History

Split from genie-local's `admin/desktop/` at a5c37a5 (2026-12-19) with `git subtree split`: the first 6 commits are
genie-local's, and their messages name genie-local's paths and changes beyond this folder.
