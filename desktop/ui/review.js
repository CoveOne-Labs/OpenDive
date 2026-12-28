const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

const RISKS = { low: "Low risk", medium: "Medium risk", high: "High risk", critical: "Critical risk" };
// A click meant for the window underneath must not approve anything.
const ALLOW_DELAY = 500;

let review = null;
let allowTimer = 0;
let countdownTimer = 0;

function show(next, waiting) {
  $("risk").textContent = RISKS[next.risk_level] + (waiting > 1 ? ` · 1 of ${waiting}` : "");
  if (review?.id === next.id) return;
  review = next;
  // The server has already blocked these, so there is nothing to allow.
  const blocked = next.source === "server_safety";
  $("review").dataset.risk = next.risk_level;
  $("title").textContent = blocked ? "This action was blocked" : "Allow this action?";
  $("action").textContent = next.action_label;
  $("detail").textContent = next.detail;
  $("command").textContent = next.command_preview;
  $("command").hidden = !next.command_preview;
  $("alternative").textContent = next.alternative_label ?? "";
  $("alternative").hidden = !next.alternative_label;
  $("allow").hidden = blocked;
  $("allow").classList.toggle("destructive", ["high", "critical"].includes(next.risk_level));
  $("deny").textContent = blocked ? "OK" : "Deny";
  $("deny").disabled = false;
  $("alternative").disabled = $("allow").disabled = true;
  clearTimeout(allowTimer);
  allowTimer = setTimeout(() => ($("alternative").disabled = $("allow").disabled = false), ALLOW_DELAY);
  startCountdown(next);
  $("deny").focus();
}

function startCountdown(next) {
  clearInterval(countdownTimer);
  const counts = !next.require_explicit && next.countdown_ms;
  $("countdown").hidden = !counts;
  if (!counts) return;
  const end = Date.now() + next.countdown_ms;
  const tick = () => {
    const left = Math.max(0, Math.ceil((end - Date.now()) / 1000));
    $("countdown").textContent = `Continues automatically in ${left} s`;
  };
  tick();
  countdownTimer = setInterval(tick, 250);
}

function decide(choice) {
  if (!review || $("deny").disabled) return;
  for (const id of ["alternative", "allow", "deny"]) $(id).disabled = true;
  invoke("decide_review", { id: review.id, choice });
}

$("allow").addEventListener("click", () => decide("allow"));
$("alternative").addEventListener("click", () => decide("alternative"));
$("deny").addEventListener("click", () => decide("deny"));
// Return is always the default button, wherever the focus is. Space presses the focused one.
document.addEventListener("keydown", (e) => {
  if (e.key !== "Enter" && e.key !== "Escape") return;
  e.preventDefault();
  decide("deny");
});

async function refresh() {
  const list = await invoke("reviews");
  if (list.length) show(list[0], list.length);
}

await listen("reviews", refresh);
await refresh();
