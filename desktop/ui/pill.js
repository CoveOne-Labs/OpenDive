const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

const LABELS = { idle: "Idle", connecting: "Connecting", live: "Live", error: "Error" };

let status = { phase: "idle", detail: "", notice: null, mic: true, revision: 0 };
let timerInterval = null;
let localStartedAt = null;
let expanded = false;
let resizing = Promise.resolve();

const running = () => status.phase === "connecting" || status.phase === "live";

function renderTimer() {
  const start = status.started_at_ms;
  const startedAt = typeof start === "number" && Number.isFinite(start) && start > 0 ? start : localStartedAt;
  const elapsed = Math.max(0, Math.floor((Date.now() - startedAt) / 1000));
  const hours = Math.floor(elapsed / 3600);
  const minutes = String(Math.floor(elapsed / 60) % 60).padStart(2, "0");
  const seconds = String(elapsed % 60).padStart(2, "0");
  $("timer").textContent = hours ? `${hours}:${minutes}:${seconds}` : `${minutes}:${seconds}`;
}

function syncTimer() {
  const timer = $("timer");
  if (status.phase !== "live") {
    clearInterval(timerInterval);
    timerInterval = null;
    localStartedAt = null;
    timer.hidden = true;
    timer.textContent = "00:00";
    return;
  }

  localStartedAt ??= Date.now();
  timer.hidden = false;
  renderTimer();
  timerInterval ??= setInterval(renderTimer, 1000);
}

function render(next) {
  if (typeof next.revision === "number" && next.revision < (status.revision ?? 0)) return;
  status = next;
  $("pill").dataset.phase = status.phase;
  $("label").textContent = LABELS[status.phase];
  syncTimer();
  $("detail").textContent = status.detail;
  $("detail").hidden = !status.detail;
  $("status").title = status.detail || LABELS[status.phase];

  $("instruction").placeholder = running() ? "Send an instruction…" : "Ask Skydive…";
  $("session").setAttribute("aria-label", running() ? "Stop session" : "Start session");
  $("session").title = running() ? "Stop session" : "Start session";
  $("session").classList.toggle("prominent", !running());
  $("session").classList.toggle("running", running());
  $("mic").setAttribute("aria-pressed", status.mic);
  $("mic").title = status.mic ? "Mute microphone" : "Unmute microphone";
  if (!running() || !status.mic) {
    setMicLevel(0);
  }

  if (status.notice) {
    $("notice").dataset.kind = status.notice.kind;
    $("notice-text").textContent = status.notice.text;
  }
  expand(Boolean(status.notice));
}

// One resize at a time, since each one starts from where the last one left the window.
function expand(on) {
  if (on === expanded) return;
  expanded = on;
  resizing = resizing.then(async () => {
    if (!on) $("notice").hidden = true;
    const up = await invoke("expand_pill", { expanded: on, up: $("pill").classList.contains("up") });
    $("pill").classList.toggle("up", up);
    if (on) $("notice").hidden = false;
  }).catch(console.error);
}

async function submit() {
  const text = $("instruction").value.trim();
  $("instruction").value = "";
  await invoke("submit", { text });
}

$("controls").addEventListener("submit", (e) => {
  e.preventDefault();
  if ($("instruction").value.trim()) submit();
});
// An input method uses Return to accept its suggestion.
$("instruction").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && (e.isComposing || e.keyCode === 229)) e.preventDefault();
});
$("session").addEventListener("click", () => (running() ? invoke("stop") : submit()));
$("mic").addEventListener("click", () => invoke("toggle_mic"));
$("settings").addEventListener("click", () => invoke("open_settings"));
$("dismiss").addEventListener("click", () => invoke("dismiss_notice"));
document.addEventListener("contextmenu", (e) => {
  if (e.target === $("instruction")) return;
  e.preventDefault();
  invoke("pill_menu");
});

function setMicLevel(raw) {
  const level = running() && status.mic ? Math.max(0, Math.min(1, Number(raw) || 0)) : 0;
  $("mic").style.setProperty("--mic-level", level.toFixed(2));
  $("mic").dataset.active = level >= 0.06 ? "true" : "false";
}

document.documentElement.classList.toggle("windows", navigator.userAgent.includes("Windows"));
await listen("status", (e) => render(e.payload));
await listen("mic-level", (e) => setMicLevel(e.payload));
render(await invoke("status"));
