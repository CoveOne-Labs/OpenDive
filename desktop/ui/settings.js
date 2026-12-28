const { invoke } = window.__TAURI__.core;
const $ = (id) => document.getElementById(id);

const PERMISSIONS = { screen: "Screen Recording", accessibility: "Accessibility", microphone: "Microphone" };
const STATES = { granted: "Allowed", missing: "Not Allowed", undecided: "Asked on First Use" };

const chosen = (name) => document.querySelector(`input[name="${name}"]:checked`).value;
const choose = (name, value) => {
  document.querySelector(`input[name="${name}"][value="${value}"]`).checked = true;
};

let saving = Promise.resolve();

function form() {
  return {
    endpoint: $("endpoint").value,
    api_key: $("api-key").value.trim() || null, // null keeps the saved key
    model: $("model").value,
    reasoning: chosen("reasoning"),
    proxy_mode: chosen("proxy"),
    proxy_url: $("proxy-url").value,
    require_confirmation: $("confirmation").checked,
  };
}

function show(config) {
  $("endpoint").value = config.endpoint;
  $("api-key").placeholder = config.key_hint ? `Saved (${config.key_hint})` : "Required";
  $("remove-key").hidden = !config.key_hint;
  $("model").value = config.model;
  choose("reasoning", config.reasoning);
  choose("proxy", config.proxy_mode);
  $("proxy-url").value = config.proxy_url;
  $("confirmation").checked = config.require_confirmation;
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
    // There is nothing to save before the URL is filled in.
    if (chosen("proxy") === "custom" && !$("proxy-url").value) return $("proxy-url").focus();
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

$("restart").addEventListener("click", () => invoke("restart"));

show(await invoke("config"));
$("proxy-row").hidden = chosen("proxy") !== "custom";
if ($("api-key").placeholder === "Required") $("api-key").focus();
await showPermissions();
setInterval(showPermissions, 2000);
