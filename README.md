# Spiridush Desktop

A small app (Tauri 2, Rust) that lets Spiridush and its agents see and drive a whole computer, as the
Spiridush Bridge extension (genie-local's `admin/extension`) does a Chrome tab. One code base for macOS, Windows
and Linux.

- **Pairing**: the same one-time codes as the extension (Spiridush → Remote Control → Pair a browser or computer).
  The app connects to `<spiridus>/browser-ws` (the hub, genie-local's `admin/server/browser-bridge.mjs`) with
  `kind: "desktop"`, keeps the token in its config dir (`config.json`, mode 600), reconnects by itself and starts
  at login.
- **Commands** (`src-tauri/src/actions.rs`): screenshots per display, mouse and keyboard (enigo), the front
  window's UI elements (macOS Accessibility via JXA, Windows UI Automation via PowerShell), apps, clipboard,
  shell commands, files. Coordinates are a display's logical points from its top-left corner.
- **On screen**: a click-through overlay per display (`ui/overlay.html`): "Spiridush can control this computer"
  while connected, and the actor's cursor, a line and a glow when it acts. The tray/menu bar icon shows the
  state and pauses it; Settings switches off input, commands or files; the chat window talks to Spiridush's
  terminals (the extension's `/api/browsers/ext/*` routes, with the pairing token).

## Local models only

A pairing can share this computer's Ollama and nothing else: pick **Only my local models** when pairing (or switch
the others off later; `allow.screen` covers screenshots, the UI tree and the apps list). The app refuses every
other command on the Mac side, whatever the hub asks, and the overlay's badge says "Spiridush can ask your local
models". The hub reaches Ollama through the app's `ollama` command (`src-tauri/src/models.rs`): only the calls that
list, describe and answer (`/api/tags`, `/api/show`, `/api/chat`, `/api/generate`, `/api/embed`, the `/v1`
OpenAI-shaped ones; never pull, create, copy or delete), only at the one address in Settings
(`http://127.0.0.1:11434` by default), the answer streamed back in pieces (`{t:"chunk", head | data}`, then the
result) so a chat arrives as the model writes it; the tray and the settings page count the calls under way. On
Spiridush, `<admin>/api/browsers/<id>/ollama/…` is that computer's Ollama: the Remote Control page lists the models
and tries one, agents have `desktop_models` and `desktop_models_chat` (browsers-mcp), and any Ollama client pointed
at that address, with the session or the agents' key, talks to it. Marked **Serve as this server's Ollama** in that
panel, the computer's models are the box's own Ollama too: `http://127.0.0.1:11434` on the server
(genie-local's `admin/server/ollama-gateway.mjs`), where agents, the ollama CLI and the apps running there find them
with no key and no configuration.

## Protocol

The hub in genie-local owns the protocol, and this app follows it: the frames (`claim`, `hello`, `state`, `cmd`,
`chunk`, `result`, the close codes), the commands and their arguments, and the state it reports. It is written down
in genie-local's [`admin/docs/remote-control-protocol.md`](https://github.com/paulbrie/genie-local/blob/main/admin/docs/remote-control-protocol.md),
with its rules for changing it; here, `src-tauri/src/bridge.rs`, `actions.rs` and `models.rs` follow it. The
command names are also used by the admin's Remote Control page (`admin/src/components/browsers/desktop-control.tsx`)
and its agents' MCP tools (`admin/scripts/browsers-mcp.mjs`, `desktop_*`): a command renamed or removed here breaks
them. Change the hub's side first, then this app.

**Its version.** From 0.3.1 the app says the protocol it speaks (`proto: 1`, `PROTO` in bridge.rs) in its claim and
hello; before, it said none, which the hub reads as 1. The hub answers with the one it speaks and the oldest it
serves (`proto`, `minProto` in `paired` and `welcome`). An app older than that minimum is refused with close code
4426, never 4401: it keeps its token, Settings says "This server needs a newer Spiridush Desktop" with the download
address, and it tries again only after 6 hours or Reconnect; installed, the new one says hello with the same token.
Apps before 0.3.1 keep their token too, and retry every 30 s with the reason as their error.

## Build

```sh
cd src-tauri
cargo test                        # the unit tests (models.rs: the Ollama allowlist and addresses)
cargo build                       # a debug build for this OS
npx @tauri-apps/cli@2 build       # this OS's installers (dmg; nsis; AppImage and deb)
```

On a shared Linux box, `npm run test`, `npm run check` and `npm run build:linux` do the same with cargo's output
outside this folder (`~/.cache/spiridush-desktop-target` unless `CARGO_TARGET_DIR` says) and 4 jobs
(`scripts/box-cargo.sh`); there are no npm dependencies.

Linux needs `libwebkit2gtk-4.1-dev libgtk-3-dev libxdo-dev libayatana-appindicator3-dev librsvg2-dev
libxcb1-dev libxrandr-dev libdbus-1-dev libpipewire-0.3-dev libegl-dev libgbm-dev libclang-dev` (CI also installs
`patchelf`, which only the AppImage's GStreamer plugin needs: `bundleMediaFramework`, off here).

CI (`.github/workflows/desktop.yml`) builds macOS (arm64, x64), Windows and Linux (x64: AppImage and deb) on every
push to main, each on its own OS since Tauri doesn't cross-compile, and attaches them to this repo's
`desktop-latest` pre-release under fixed names (`Spiridush-Desktop-<macos-arm64|macos-x64>.dmg`,
`-windows-x64-setup.exe`, `-linux-x64.AppImage`, `-linux-x64.deb`) for the Remote Control page's download links
(genie-local's `DESKTOP_RELEASE` in `admin/src/components/browsers/browsers-panel.tsx`, this repo's from the admin
that writes down the protocol on; older admins link to genie-local's own `desktop-latest`, kept frozen for them).

## Where it came from

Until 2026-12-19 this app lived in genie-local as `admin/desktop/` (last there at genie-local a5c37a5). It was
split out with `git subtree split --prefix=admin/desktop`, keeping its 6 commits; their messages describe the whole
change each made in genie-local, of which this folder was one part, and the paths they name are genie-local's. The
workflow came from genie-local's `.github/workflows/desktop.yml`, whose own 3 commits stay there.

## Unsigned test builds

- **macOS**: ad-hoc signed only. The first time: right-click → Open (or System Settings → Privacy & Security
  → Open Anyway). Then allow **Screen Recording** and **Accessibility** for it and reopen it. Each new build is a
  new app to macOS: allow both again after updating.
- **Windows**: SmartScreen → More info → Run anyway. It can't drive windows of programs running as
  administrator, UAC prompts or the lock screen.
- **Linux**: the AppImage runs as is once executable (`chmod +x`); the deb pulls in webkit2gtk, the tray's
  appindicator, libxdo and wmctrl. An X11 session works best: on Wayland the screen comes through the desktop
  portal (a prompt, once) and input through xdo reaches X11 windows only. The tray needs an app indicator
  (GNOME: the AppIndicator extension); without one the app still runs, and a second launch opens Settings.
  Switching to an app and listing them use `wmctrl`; reading the UI (`ui_tree`) isn't there yet, so agents work
  from screenshots and coordinates.
- Nothing works at the login or lock screen: someone has to be logged in.
