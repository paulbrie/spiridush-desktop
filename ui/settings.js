import { WISP } from "./wisp.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
$("logo").innerHTML = WISP;
let filled = false;

const PERMS = {
  macOS: "macOS asks once for each: <b>Screen Recording</b> (to see the screen) and <b>Accessibility</b> (to click, type and read the UI), in System Settings → Privacy &amp; Security. Switch Spiridush Desktop on in both, then quit and reopen it.",
  Windows: "Windows needs nothing more. It can't control windows of programs running as administrator, nor UAC prompts or the lock screen.",
  Linux: "On Linux it works under X11; reading the UI isn't supported yet.",
};

function render(s) {
  $("dot").className = `dot ${s.status}`;
  const host = (() => { try { return new URL(s.server).host; } catch { return s.server; } })();
  $("status").textContent = !s.paired
    ? "Not paired yet"
    : s.status === "connected"
      ? `${s.paused ? "Paused" : "Connected"} to ${host} as "${s.name}"`
      : s.status === "connecting"
        ? `Connecting to ${host}…`
        : s.status === "outdated" ? `Not connected: ${host} needs a newer Spiridush Desktop` : `Offline (${host})`;
  // Refused as too old (close 4426): the card says it, with where to get the new one; the token is kept.
  $("outdated").classList.toggle("hidden", !s.outdated);
  $("outdatedText").textContent = s.outdated
    ? `${host} speaks the Remote Control protocol ${s.hubProto ?? "?"} and serves apps from protocol ${s.minProto ?? "?"}; this one (${s.version}) speaks ${s.proto}. It said: ${s.outdated}`
    : "";
  $("downloadUrl").textContent = s.download;
  $("updateHost").textContent = host || "your Spiridush";
  $("newer").classList.toggle("hidden", !!s.outdated || !(s.status === "connected" && s.hubProto > s.proto));
  const err = s.error && s.status !== "connected" && !s.outdated;
  $("error").textContent = err ? s.error : "";
  $("error").classList.toggle("hidden", !err);
  $("pairForm").classList.toggle("hidden", s.paired);
  $("paired").classList.toggle("hidden", !s.paired);
  if (!filled) {
    $("server").value = s.server || "";
    $("name").value = s.name || s.hostname || "";
    filled = true;
  }
  $("allowScreen").checked = s.allow.screen;
  $("allowInput").checked = s.allow.input;
  $("allowShell").checked = s.allow.shell;
  $("allowFiles").checked = s.allow.files;
  $("allowModels").checked = s.allow.models;
  $("modelsBox").classList.toggle("hidden", !s.allow.models);
  if (document.activeElement !== $("ollama")) $("ollama").value = s.ollama || "";
  const m = s.models;
  $("modelsText").textContent = !m
    ? ""
    : m.error
      ? `Ollama isn't answering at ${m.url}: ${m.error}`
      : m.list.length
        ? `${m.list.length} model${m.list.length === 1 ? "" : "s"} at ${m.url}: ${m.list.map((x) => x.name).join(", ")}${s.runs ? ` · answering (${s.runs})` : ""}`
        : `Ollama answers at ${m.url} but has no model yet (ollama pull …)`;
  $("paused").checked = s.paused;
  $("user").textContent = s.user || "you";
  const os = s.os.split(" ")[0];
  $("permsText").innerHTML = PERMS[os] ?? "";
  $("trayWord").textContent = os === "macOS" ? "menu bar" : "system tray";
}

const refresh = async () => render(await invoke("get_state"));
listen("bridge-state", (e) => render(e.payload));
refresh();

$("pairForm").addEventListener("submit", async (e) => {
  e.preventDefault();
  $("pairBtn").disabled = true;
  $("pairBtn").textContent = "Pairing…";
  try {
    await invoke("pair", { server: $("server").value, code: $("code").value, name: $("name").value, share: $("share").value });
    $("code").value = "";
  } catch (err) {
    // too old for that server: the outdated card says it (and the code still works once updated)
    const s = await invoke("get_state");
    if (!s.outdated) {
      $("error").textContent = String(err);
      $("error").classList.remove("hidden");
    }
  } finally {
    $("pairBtn").disabled = false;
    $("pairBtn").textContent = "Pair";
  }
});
const allow = () =>
  invoke("set_allow", {
    screen: $("allowScreen").checked,
    input: $("allowInput").checked,
    shell: $("allowShell").checked,
    files: $("allowFiles").checked,
    models: $("allowModels").checked,
  });
for (const id of ["allowScreen", "allowInput", "allowShell", "allowFiles", "allowModels"]) $(id).addEventListener("change", allow);
$("ollama").addEventListener("change", () => invoke("set_ollama", { url: $("ollama").value }));
$("checkModels").addEventListener("click", () => invoke("refresh_models"));
$("paused").addEventListener("change", () => invoke("set_paused", { paused: $("paused").checked }));
$("reconnect").addEventListener("click", () => invoke("reconnect"));
$("chat").addEventListener("click", () => invoke("show_chat"));
$("download").addEventListener("click", () => invoke("open_download"));
$("newerLink").addEventListener("click", (e) => {
  e.preventDefault();
  invoke("open_download");
});
$("unpair").addEventListener("click", async () => {
  if (!confirm("Unpair this computer? Spiridush won't see or control it until it's paired again.")) return;
  await invoke("unpair");
  filled = false;
  refresh();
});
