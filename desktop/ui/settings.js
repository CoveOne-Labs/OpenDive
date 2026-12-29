const { invoke } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);

const PERMISSIONS = { screen: "Screen Recording", accessibility: "Accessibility", microphone: "Microphone" };
const STATES = { granted: "Allowed", missing: "Not Allowed", undecided: "Asked on First Use" };

const MEDIA_FOOTNOTES = {
  builtin: "Built-in mode uses Rust WebRTC, Opus, and Windows Media Foundation H.264 with no external dependencies.",
  legacy_dll: "Uses official SkydiveRTC.dll (Codex Desktop, app folder, or SKYDIVE_RTC_DIR) and ffmpeg.exe (app folder, PATH, or FFMPEG_PATH).",
};

const chosen = (name) => document.querySelector(`input[name="${name}"]:checked`).value;
const choose = (name, value) => {
  const input = document.querySelector(`input[name="${name}"][value="${value}"]`);
  if (input) input.checked = true;
};

let saving = Promise.resolve();

function form() {
  return {
    endpoint: $("endpoint").value,
    api_key: $("api-key").value.trim() || null,
    model: $("model").value,
    reasoning: chosen("reasoning"),
    proxy_mode: chosen("proxy"),
    proxy_url: $("proxy-url").value,
    rtc_backend: chosen("rtc-backend"),
    require_confirmation: $("confirmation").checked,
  };
}

function syncMediaEngineUi() {
  const backend = chosen("rtc-backend");
  const isLegacy = backend === "legacy_dll";
  $("dep-skydive-row").hidden = !isLegacy;
  $("dep-ffmpeg-row").hidden = !isLegacy;
  $("dep-actions-row").hidden = !isLegacy;
  $("media-engine-footnote").textContent = MEDIA_FOOTNOTES[backend] || MEDIA_FOOTNOTES.builtin;
}

function show(config) {
  $("endpoint").value = config.endpoint;
  $("api-key").placeholder = config.key_hint ? `Saved (${config.key_hint})` : "Required";
  $("remove-key").hidden = !config.key_hint;
  $("model").value = config.model;
  choose("reasoning", config.reasoning);
  choose("proxy", config.proxy_mode);
  $("proxy-url").value = config.proxy_url;
  choose("rtc-backend", config.rtc_backend || "builtin");
  $("confirmation").checked = config.require_confirmation;
  syncMediaEngineUi();
}

function say(id, level, text) {
  $(id).dataset.level = level;
  $(id).textContent = text;
}

function save(changes = {}) {
  const sent = { ...form(), ...changes };
  saving = saving.then(async () => {
    try {
      const config = await invoke("save_config", { form: sent });
      say("save-result", "", "");
      $("api-key").placeholder = config.key_hint ? `Saved (${config.key_hint})` : "Required";
      $("remove-key").hidden = !config.key_hint;
      if (sent.api_key && $("api-key").value.trim() === sent.api_key) $("api-key").value = "";
    } catch (e) {
      say("save-result", "error", `Not saved. ${e}`);
    }
  });
}

document.addEventListener("change", (e) => {
  if (e.target.name === "proxy") {
    $("proxy-row").hidden = chosen("proxy") !== "custom";
    if (chosen("proxy") === "custom" && !$("proxy-url").value) return $("proxy-url").focus();
  }
  if (e.target.name === "rtc-backend") {
    syncMediaEngineUi();
    if (chosen("rtc-backend") === "legacy_dll") {
      refreshWindowsMediaStatus();
    }
  }
  save();
});
$("remove-key").addEventListener("click", () => {
  $("api-key").value = "";
  save({ api_key: "" });
});

$("test").addEventListener("click", async () => {
  $("test").disabled = true;
  say("test-result", "", "Testing…");
  await saving;
  try {
    const report = await invoke("test_connection", { form: form() });
    say("test-result", report.level, report.text);
  } catch (e) {
    say("test-result", "error", String(e));
  }
  $("test").disabled = false;
});

async function showPermissions() {
  const list = await invoke("permissions");
  $("permissions").hidden = list.length === 0;
  const key = JSON.stringify(list);
  if ($("permission-rows").dataset.key === key) return;
  $("permission-rows").dataset.key = key;
  $("permission-rows").replaceChildren(...list.map(({ id, state }) => {
    const row = document.createElement("div");
    row.className = "row";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = PERMISSIONS[id];
    const value = document.createElement("span");
    value.className = "state end";
    value.textContent = STATES[state];
    const open = document.createElement("button");
    open.className = "button";
    open.type = "button";
    open.textContent = "Open System Settings";
    open.setAttribute("aria-label", `Open System Settings for ${PERMISSIONS[id]}`);
    open.addEventListener("click", () => invoke("open_permission", { id }).catch((e) => say("save-result", "error", String(e))));
    row.append(name, value, open);
    return row;
  }));
}

function renderDependency(id, status) {
  const el = $(id);
  el.textContent = status.available ? "Found" : "Not found";
  el.classList.toggle("ok", status.available);
  el.classList.toggle("missing", !status.available);
  el.title = status.detail;
}

async function refreshWindowsMediaStatus() {
  const button = $("recheck-deps");
  button.disabled = true;
  try {
    const status = await invoke("windows_media_status");
    $("media-engine").hidden = !status;
    if (!status) return;
    renderDependency("dep-skydive-state", status.skydive_rtc);
    renderDependency("dep-ffmpeg-state", status.ffmpeg);
    if (status.skydive_rtc.available && status.ffmpeg.available) {
      say("dep-summary", "ok", "Ready for SkydiveRTC.dll + ffmpeg.");
    } else {
      const missing = [];
      if (!status.skydive_rtc.available) missing.push("SkydiveRTC.dll");
      if (!status.ffmpeg.available) missing.push("ffmpeg.exe");
      say("dep-summary", "warn", `Missing ${missing.join(" and ")}.`);
    }
  } catch (e) {
    say("dep-summary", "error", String(e));
  } finally {
    button.disabled = false;
  }
}

$("recheck-deps").addEventListener("click", () => refreshWindowsMediaStatus());
$("restart").addEventListener("click", () => invoke("restart"));

show(await invoke("config"));
$("proxy-row").hidden = chosen("proxy") !== "custom";
if ($("api-key").placeholder === "Required") $("api-key").focus();
await Promise.all([showPermissions(), refreshWindowsMediaStatus()]);
setInterval(showPermissions, 2000);
