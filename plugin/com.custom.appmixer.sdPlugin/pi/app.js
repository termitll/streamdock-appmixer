let websocket = null;
let piUuid = "";
let actionUuid = "com.custom.appmixer.volume";
let knownSessions = [];
let typingTimer = null;

let currentSettings = {
  target: "master",
  step: 0.02,
  keyAction: "toggle_mute"
};

const targetSelect = document.getElementById("targetSelect");
const appsGroup = document.getElementById("appsGroup");
const customProcessInput = document.getElementById("customProcess");
const stepSelect = document.getElementById("stepSelect");
const keyActionSelect = document.getElementById("keyActionSelect");
const refreshBtn = document.getElementById("refreshBtn");
const statusBox = document.getElementById("statusBox");

function normalizeTarget(raw) {
  const trimmed = (raw || "").trim();
  if (!trimmed) return "master";
  const lower = trimmed.toLowerCase();
  if (lower === "master") return "master";
  if (lower === "active_window" || lower === "activewindow") return "active_window";
  return lower;
}

function normalizeStep(raw) {
  const n = Number(raw);
  if (!Number.isFinite(n) || n <= 0) return 0.02;
  const presets = [0.01, 0.02, 0.05, 0.1];
  let best = 0.02;
  let bestDiff = Infinity;
  for (const p of presets) {
    const diff = Math.abs(n - p);
    if (diff < bestDiff) {
      bestDiff = diff;
      best = p;
    }
  }
  return best;
}

function normalizeSettings(raw) {
  const obj = raw && typeof raw === "object" ? raw : {};
  const keyAction = ["toggle_mute", "volume_up", "volume_down"].includes(obj.keyAction)
    ? obj.keyAction
    : "toggle_mute";
  return {
    target: normalizeTarget(obj.target),
    step: normalizeStep(obj.step),
    keyAction
  };
}

function populateSessionOptions() {
  while (appsGroup.firstChild) {
    appsGroup.removeChild(appsGroup.firstChild);
  }

  const seen = new Set();
  for (const s of knownSessions) {
    const name = normalizeTarget(s.processName);
    if (!name || seen.has(name)) continue;
    seen.add(name);

    const opt = document.createElement("option");
    opt.value = name;
    const stateParts = [`${s.volumePercent}%`];
    if (s.muted) stateParts.push("muted");
    if (!s.isActive) stateParts.push("inactive");
    opt.textContent = `${s.processName} (${stateParts.join(", ")})`;
    appsGroup.appendChild(opt);
  }

  // If the saved target is a custom process not currently in audio sessions, keep it selectable.
  const t = currentSettings.target;
  if (t !== "master" && t !== "active_window" && !seen.has(t)) {
    const offlineOpt = document.createElement("option");
    offlineOpt.value = t;
    offlineOpt.textContent = `${t} (offline)`;
    appsGroup.appendChild(offlineOpt);
  }
}

function syncUiFromSettings() {
  populateSessionOptions();

  const t = currentSettings.target;
  const hasOption = Array.from(targetSelect.options).some((opt) => opt.value === t);
  targetSelect.value = hasOption ? t : "__custom__";

  if (t === "master" || t === "active_window") {
    customProcessInput.value = "";
  } else {
    customProcessInput.value = t;
  }

  stepSelect.value = String(currentSettings.step);
  keyActionSelect.value = currentSettings.keyAction;
}

function saveSettings() {
  if (!websocket || websocket.readyState !== WebSocket.OPEN || !piUuid) {
    return;
  }
  websocket.send(JSON.stringify({
    event: "setSettings",
    context: piUuid,
    payload: currentSettings
  }));
}

function requestSessions() {
  if (!websocket || websocket.readyState !== WebSocket.OPEN || !piUuid) {
    return;
  }
  websocket.send(JSON.stringify({
    action: actionUuid,
    event: "sendToPlugin",
    context: piUuid,
    payload: { type: "getSessions" }
  }));
}

function setStatus(htmlText) {
  if (statusBox) {
    statusBox.innerHTML = htmlText;
  }
}

function escapeHtml(text) {
  return String(text)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

targetSelect.addEventListener("change", () => {
  const val = targetSelect.value;
  if (val === "__custom__") {
    customProcessInput.focus();
    const typed = normalizeTarget(customProcessInput.value);
    if (typed !== "master" && typed !== "active_window") {
      currentSettings.target = typed;
      saveSettings();
    }
    return;
  }

  currentSettings.target = normalizeTarget(val);
  if (currentSettings.target === "master" || currentSettings.target === "active_window") {
    customProcessInput.value = "";
  } else {
    customProcessInput.value = currentSettings.target;
  }
  saveSettings();
});

customProcessInput.addEventListener("input", () => {
  clearTimeout(typingTimer);
  typingTimer = setTimeout(() => {
    const raw = customProcessInput.value.trim();
    if (!raw) {
      // Fall back to master if user clears custom process field explicitly.
      currentSettings.target = "master";
      syncUiFromSettings();
      saveSettings();
      return;
    }
    currentSettings.target = normalizeTarget(raw);
    const hasOption = Array.from(targetSelect.options).some(
      (opt) => opt.value === currentSettings.target
    );
    targetSelect.value = hasOption ? currentSettings.target : "__custom__";
    saveSettings();
  }, 250);
});

customProcessInput.addEventListener("change", () => {
  clearTimeout(typingTimer);
  const raw = customProcessInput.value.trim();
  currentSettings.target = raw ? normalizeTarget(raw) : "master";
  syncUiFromSettings();
  saveSettings();
});

stepSelect.addEventListener("change", () => {
  currentSettings.step = normalizeStep(stepSelect.value);
  saveSettings();
});

keyActionSelect.addEventListener("change", () => {
  currentSettings.keyAction = keyActionSelect.value || "toggle_mute";
  saveSettings();
});

refreshBtn.addEventListener("click", () => {
  setStatus("Refreshing audio applications...");
  requestSessions();
});

function connectElgatoStreamDeckSocket(
  inPort,
  inPropertyInspectorUUID,
  inRegisterEvent,
  inInfo,
  inActionInfo
) {
  piUuid = inPropertyInspectorUUID || "";

  try {
    const actionInfo = JSON.parse(inActionInfo || "{}");
    if (actionInfo.action) {
      actionUuid = actionInfo.action;
    }
    if (actionInfo.payload && actionInfo.payload.settings) {
      currentSettings = normalizeSettings(actionInfo.payload.settings);
    }
  } catch (err) {
    console.error("Failed to parse inActionInfo:", err);
  }

  syncUiFromSettings();

  websocket = new WebSocket("ws://127.0.0.1:" + inPort);
  websocket.onopen = () => {
    websocket.send(JSON.stringify({
      event: inRegisterEvent,
      uuid: piUuid
    }));
    setStatus("Connected. Loading audio apps...");
    requestSessions();
  };

  websocket.onmessage = (evt) => {
    let msg;
    try {
      msg = JSON.parse(evt.data);
    } catch {
      return;
    }

    if (msg.event === "didReceiveSettings" && msg.payload && msg.payload.settings) {
      currentSettings = normalizeSettings(msg.payload.settings);
      syncUiFromSettings();
      return;
    }

    if (msg.event === "sendToPropertyInspector" && msg.payload) {
      const p = msg.payload;
      if (p.type === "sessionsList") {
        knownSessions = Array.isArray(p.sessions) ? p.sessions : [];
        syncUiFromSettings();

        const masterStr = p.master
          ? `${p.master.volumePercent}%${p.master.muted ? " (muted)" : ""}`
          : "unavailable";
        const activeStr = p.activeWindow ? escapeHtml(p.activeWindow) : "none";
        setStatus(
          `<strong>Master:</strong> ${masterStr} &bull; ` +
          `<strong>Active:</strong> ${activeStr} &bull; ` +
          `<strong>Apps:</strong> ${knownSessions.length}`
        );
      } else if (p.type === "sessionsError") {
        setStatus(`Audio query error: ${escapeHtml(p.error || "unknown error")}`);
      }
    }
  };

  websocket.onerror = () => {
    setStatus("WebSocket connection error.");
  };
}
