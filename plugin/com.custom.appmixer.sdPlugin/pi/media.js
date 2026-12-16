let websocket = null;
let piUuid = "";
let actionUuid = "com.custom.appmixer.playpause";
let knownSessions = [];
let typingTimer = null;

let currentSettings = {
  target: "auto",
  seekSeconds: 10,
  seekFallback: "smtc_only",
  knobMode: "seek"
};

const playerSelect = document.getElementById("playerSelect");
const playersGroup = document.getElementById("playersGroup");
const customPlayerInput = document.getElementById("customPlayer");
const seekSelect = document.getElementById("seekSelect");
const fallbackSelect = document.getElementById("fallbackSelect");
const knobModeSelect = document.getElementById("knobModeSelect");
const knobModeRow = document.getElementById("knobModeRow");
const refreshBtn = document.getElementById("refreshBtn");
const statusBox = document.getElementById("statusBox");

function normalizeTarget(raw) {
  const trimmed = (raw || "").trim();
  if (!trimmed) return "auto";
  const lower = trimmed.toLowerCase();
  if (lower === "auto" || lower === "current") return "auto";
  return lower;
}

function normalizeSeekSeconds(raw) {
  const n = parseInt(raw, 10);
  const presets = [2, 5, 10, 15, 30];
  if (!Number.isFinite(n) || n <= 0) return 10;
  let best = 10;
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
  const seekFallback = ["smtc_only", "arrow_keys", "youtube_jl"].includes(obj.seekFallback)
    ? obj.seekFallback
    : "smtc_only";
  const knobMode = ["seek", "track_skip"].includes(obj.knobMode)
    ? obj.knobMode
    : "seek";
  return {
    target: normalizeTarget(obj.target),
    seekSeconds: normalizeSeekSeconds(obj.seekSeconds),
    seekFallback,
    knobMode
  };
}

function populatePlayerOptions() {
  while (playersGroup.firstChild) {
    playersGroup.removeChild(playersGroup.firstChild);
  }

  const seen = new Set();
  for (const s of knownSessions) {
    const id = normalizeTarget(s.sourceId);
    if (!id || seen.has(id)) continue;
    seen.add(id);

    const opt = document.createElement("option");
    opt.value = id;
    const seekNote = s.canSeek ? "seekable" : "no-seek";
    const track = s.title ? ` — ${s.title}` : "";
    opt.textContent = `${s.label} [${s.status}, ${seekNote}]${track}`;
    playersGroup.appendChild(opt);
  }

  const t = currentSettings.target;
  if (t !== "auto" && !seen.has(t)) {
    const savedOpt = document.createElement("option");
    savedOpt.value = t;
    savedOpt.textContent = `${t} (saved filter)`;
    playersGroup.appendChild(savedOpt);
  }
}

function syncUiFromSettings() {
  populatePlayerOptions();

  const t = currentSettings.target;
  const hasOption = Array.from(playerSelect.options).some((opt) => opt.value === t);
  playerSelect.value = hasOption ? t : "__custom__";
  customPlayerInput.value = t === "auto" ? "" : t;

  seekSelect.value = String(currentSettings.seekSeconds);
  fallbackSelect.value = currentSettings.seekFallback;
  knobModeSelect.value = currentSettings.knobMode;

  if (knobModeRow) {
    knobModeRow.style.display = actionUuid.endsWith(".playpause") ? "flex" : "none";
  }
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

function requestMediaSessions() {
  if (!websocket || websocket.readyState !== WebSocket.OPEN || !piUuid) {
    return;
  }
  websocket.send(JSON.stringify({
    action: actionUuid,
    event: "sendToPlugin",
    context: piUuid,
    payload: { type: "getMediaSessions" }
  }));
}

function escapeHtml(text) {
  return String(text)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function setStatus(html) {
  if (statusBox) {
    statusBox.innerHTML = html;
  }
}

playerSelect.addEventListener("change", () => {
  const val = playerSelect.value;
  if (val === "__custom__") {
    customPlayerInput.focus();
    const typed = normalizeTarget(customPlayerInput.value);
    if (typed !== "auto") {
      currentSettings.target = typed;
      saveSettings();
    }
    return;
  }
  currentSettings.target = normalizeTarget(val);
  customPlayerInput.value = currentSettings.target === "auto" ? "" : currentSettings.target;
  saveSettings();
});

customPlayerInput.addEventListener("input", () => {
  clearTimeout(typingTimer);
  typingTimer = setTimeout(() => {
    const raw = customPlayerInput.value.trim();
    currentSettings.target = raw ? normalizeTarget(raw) : "auto";
    const hasOption = Array.from(playerSelect.options).some(
      (opt) => opt.value === currentSettings.target
    );
    playerSelect.value = hasOption ? currentSettings.target : "__custom__";
    saveSettings();
  }, 250);
});

customPlayerInput.addEventListener("change", () => {
  clearTimeout(typingTimer);
  const raw = customPlayerInput.value.trim();
  currentSettings.target = raw ? normalizeTarget(raw) : "auto";
  syncUiFromSettings();
  saveSettings();
});

seekSelect.addEventListener("change", () => {
  currentSettings.seekSeconds = normalizeSeekSeconds(seekSelect.value);
  saveSettings();
});

fallbackSelect.addEventListener("change", () => {
  currentSettings.seekFallback = fallbackSelect.value || "smtc_only";
  saveSettings();
});

knobModeSelect.addEventListener("change", () => {
  currentSettings.knobMode = knobModeSelect.value || "seek";
  saveSettings();
});

refreshBtn.addEventListener("click", () => {
  setStatus("Refreshing Windows media sessions...");
  requestMediaSessions();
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
    setStatus("Connected. Loading media sessions...");
    requestMediaSessions();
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
      if (p.type === "mediaSessionsList") {
        knownSessions = Array.isArray(p.sessions) ? p.sessions : [];
        syncUiFromSettings();
        if (knownSessions.length === 0) {
          setStatus("No active SMTC media sessions yet (hardware media keys still work in Auto mode).");
        } else {
          const first = knownSessions[0];
          const track = first.title ? ` — ${escapeHtml(first.title)}` : "";
          setStatus(
            `<strong>Sessions:</strong> ${knownSessions.length} &bull; ` +
            `<strong>Top:</strong> ${escapeHtml(first.label)} (${escapeHtml(first.status)})${track}`
          );
        }
      } else if (p.type === "mediaSessionsError") {
        setStatus(`Media query error: ${escapeHtml(p.error || "unknown error")}`);
      }
    }
  };

  websocket.onerror = () => {
    setStatus("WebSocket connection error.");
  };
}
