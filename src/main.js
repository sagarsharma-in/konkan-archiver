const { revealItemInDir } = window.__TAURI__.opener;
const { invoke } = window.__TAURI__.core;
const { open, save } = window.__TAURI__.dialog;
const { getCurrentWebview } = window.__TAURI__.webview;
const { listen } = window.__TAURI__.event;

const PAGE_SIZE = 300;
const MAX_THUMB_CACHE = 180;
const MAX_CONCURRENT_THUMBS = 2;
const MAX_NATIVE_ICON_CACHE = 256;
const nativeIconCache = new Map();
let nativeIconBusy = false;
let nativeIconPending = false;

const IMAGE_EXTENSIONS = new Set(["jpg", "jpeg", "png", "webp", "gif", "bmp"]);
const DANGEROUS_EXTENSIONS = new Set([
  "exe", "msi", "msp", "bat", "cmd", "com", "ps1", "vbs", "vbe",
  "js", "jse", "wsf", "wsh", "scr", "pif", "hta", "reg", "lnk",
  "cpl", "msc", "jar", "dll", "psm1", "psd1", "url", "website", "scf", "inf", "sct", "chm",
  "appref-ms", "application", "msix", "appx", "msixbundle", "appxbundle", "iso", "img", "vhd", "vhdx",
  "docm", "xlsm", "pptm", "dotm", "xlam", "xltm", "ppam", "potm", "ppsm",
]);

function escapeHtml(str) {
  return String(str)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function formatBytes(bytes) {
  if (!bytes || bytes <= 0) return "0 B";
  const k = 1024;
  const sizes = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log(bytes) / Math.log(k)), sizes.length - 1);
  return `${parseFloat((bytes / Math.pow(k, i)).toFixed(1))} ${sizes[i]}`;
}

function formatDate(unixSec) {
  if (unixSec === null || unixSec === undefined || !Number.isFinite(unixSec)) {
    return "—";
  }
  const d = new Date(unixSec * 1000);
  if (Number.isNaN(d.getTime())) return "—";
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function formatEta(seconds) {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds)) return "";
  if (seconds < 60) return `ETA ${seconds}s`;
  const mins = Math.floor(seconds / 60);
  const secs = seconds % 60;
  if (mins < 60) return `ETA ${mins}m ${secs}s`;
  const hrs = Math.floor(mins / 60);
  return `ETA ${hrs}h ${mins % 60}m`;
}

function normalizePath(raw) {
  let s = String(raw || "").replace(/\\/g, "/");
  while (s.startsWith("./")) s = s.slice(2);
  return s.replace(/^\/+|\/+$/g, "");
}

function getExtension(name) {
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return "";
  return name.slice(dot + 1).toLowerCase();
}

function getFileType(name, isDir) {
  if (isDir) return "Folder";
  const ext = getExtension(name);
  return ext ? ext.toUpperCase().slice(0, 10) : "File";
}

function getFileGlyph(name, isDir, large = false) {
  const ext = getExtension(name);
  const icon = isDir ? "folder" : isSupportedArchivePath(name) ? "archive" : "file";
  const key = isDir ? "@folder" : /^[a-z0-9]{1,24}$/.test(ext) ? ext : "";
  // The permanent archive icon is never replaced by an installed app's icon.
  if (icon === "archive" || !key) return `<img src="assets/${icon}.svg" alt="" draggable="false"/>`;
  const cacheKey = `${large ? "l" : "s"}:${key}`;
  const url = nativeIconCache.get(cacheKey) || `assets/${icon}.svg`;
  return `<img src="${url}" data-native-icon="${cacheKey}" alt="" draggable="false"/>`;
}

async function refreshNativeIcons() {
  if (nativeIconBusy) { nativeIconPending = true; return; }
  nativeIconBusy = true;
  try {
    do {
      nativeIconPending = false;
      const nodes = [...document.querySelectorAll("img[data-native-icon]")];
      const keys = [...new Set(nodes.map(el => el.dataset.nativeIcon))];
      for (const large of [false, true]) {
        const prefix = large ? "l:" : "s:";
        // Cap each render's work and IPC payload. Missing types keep their fallback.
        const missing = keys.filter(k => k.startsWith(prefix) && !nativeIconCache.has(k)).slice(0, 96);
        for (let i = 0; i < missing.length; i += 24) {
          const batch = missing.slice(i, i + 24);
          let results = null;
          try { results = await invoke("read_native_icons", { keys: batch.map(k => k.slice(2)), large }); } catch { /* non-Windows fallback */ }
          for (const [j, k] of batch.entries()) {
            const value = results?.[j];
            const safe = typeof value === "string" && value.length <= 180000 && /^data:image\/png;base64,[A-Za-z0-9+/]+={0,2}$/.test(value) ? value : null;
            nativeIconCache.set(k, safe);
            while (nativeIconCache.size > MAX_NATIVE_ICON_CACHE) nativeIconCache.delete(nativeIconCache.keys().next().value);
          }
        }
      }
      for (const el of document.querySelectorAll("img[data-native-icon]")) {
        const value = nativeIconCache.get(el.dataset.nativeIcon);
        if (value) el.src = value;
      }
    } while (nativeIconPending);
  } finally { nativeIconBusy = false; }
}

function isDangerousFile(name) {
  const leaf = String(name).split(/[\\/]/).pop();
  const dot = leaf.lastIndexOf(".");
  return dot >= 0 && DANGEROUS_EXTENSIONS.has(leaf.slice(dot + 1).toLowerCase());
}

function isPreviewableImage(name) {
  return IMAGE_EXTENSIONS.has(getExtension(name));
}

function isSupportedArchivePath(path) {
  const lower = String(path || "").toLowerCase();
  return [
    ".zip", ".7z", ".rar", ".wim", ".iso",
    ".tar.zst", ".tzst", ".zst",
    ".tar.gz", ".tgz", ".gz",
    ".tar.bz2", ".tbz2", ".bz2",
    ".tar.xz", ".txz", ".xz",
    ".tar",
  ].some((ext) => lower.endsWith(ext));
}

function isEditableArchivePath(path) {
  const lower = String(path || "").toLowerCase();
  return lower.endsWith(".zip") || lower.endsWith(".7z");
}

// Header Privacy / Updates Dropdown
const infoBtn = document.getElementById("btn-info-menu");
const infoDropdown = document.getElementById("info-dropdown");

infoBtn.onclick = (e) => {
  e.stopPropagation();
  infoDropdown.classList.toggle("hidden");
};
document.addEventListener("click", (e) => {
  if (!infoDropdown.contains(e.target) && e.target !== infoBtn) {
    infoDropdown.classList.add("hidden");
  }
});

document.getElementById("menu-privacy").onclick = () => {
  infoDropdown.classList.add("hidden");
  showActionModal({
    title: "Privacy and local processing",
    desc: "Konkan has no telemetry, advertising or analytics. Archive processing is local. The update check and an approved update download use the network. Previewing files opens your chosen external app, which has its own privacy settings. Previews and native Windows drag-out may create local temporary copies; normal exit attempts cleanup, but crashes or locked files may leave temporary copies. Network-backed locations and Windows/WebView2 may use the network independently. The app uses Tauri/WebView2, Rust and local archive libraries (zip, sevenz-rust2, rar-reader, tar, zstd, flate2, bzip2, xz2); see README.md for details. WIM browsing and extraction use the local Windows Imaging API. File-type icons use local Windows icon resources; ZIP image thumbnails are decoded locally, can be disabled, and are not saved to disk. The website policy is available at sagarsharma.in/privacy#konkan-archiver.",
    buttons: [{ label: "Close", value: "close", cls: "btn" }],
  });
};
listen("update-progress", (event) => {
  if (!operationActive) return;
  const { downloaded, total } = event.payload;
  const pct = total ? Math.min(100, (downloaded / total) * 100) : 100;
  progressPhase.textContent = total
    ? `Downloading update... ${pct.toFixed(1)}%`
    : "Downloading update...";
  progressBarFill.style.width = `${pct}%`;
  progressFile.textContent = "Verifying signature & installing...";
  progressStats.textContent = total
    ? `${formatBytes(downloaded)} / ${formatBytes(total)}`
    : formatBytes(downloaded);
});

document.getElementById("menu-updates").onclick = async () => {
  infoDropdown.classList.add("hidden");
  if (operationActive) return;

  showStatus("Checking for updates...", false);
  try {
    const update = await invoke("check_for_update");
    if (!update) {
      showStatus("Konkan Archiver is already up to date.", false);
      return;
    }

    const res = await showActionModal({
      title: `Update Available (v${update.version})`,
      desc: `Konkan Archiver v${update.version} is available (you have v${update.current_version}). Download, install, and restart automatically?`,
      buttons: [
        { label: "Later", value: "cancel", cls: "btn btn-ghost" },
        {
          label: "Update & Restart",
          value: "install",
          cls: "primary",
          style: "width: auto; padding: 8px 16px;",
        },
      ],
    });

    if (res.choice !== "install") {
      statusBox.className = "status";
      return;
    }

    startProgressUI("Downloading update");
    btnCancelOp.classList.add("hidden");
    await invoke("install_update");
  } catch (err) {
    showStatus(String(err), true);
  } finally {
    btnCancelOp.classList.remove("hidden");
    stopProgressUI();
  }
};

// Theme Switcher
const themeButtons = document.querySelectorAll(".theme-btn");
function applyTheme(mode) {
  if (mode === "light" || mode === "dark") {
    document.documentElement.setAttribute("data-theme", mode);
  } else {
    document.documentElement.removeAttribute("data-theme");
  }
  themeButtons.forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.themeVal === mode);
  });
}

const savedTheme = localStorage.getItem("konkan-theme") || "system";
applyTheme(savedTheme);

themeButtons.forEach((btn) => {
  btn.onclick = () => {
    const chosen = btn.dataset.themeVal;
    localStorage.setItem("konkan-theme", chosen);
    applyTheme(chosen);
  };
});

// Password Show/Hide Toggles
document.querySelectorAll("[data-toggle-pass]").forEach((btn) => {
  btn.onclick = () => {
    const input = document.getElementById(btn.dataset.togglePass);
    input.type = input.type === "password" ? "text" : "password";
  };
});

// Format Change Guardrails (.tar.zst and .tar do not support passwords; .7z optional header encryption)
const formatSelect = document.getElementById("format-select");
const levelSelect = document.getElementById("level-select");
const compressPassInput = document.getElementById("compress-pass");
const encryptHeaderRow = document.getElementById("encrypt-header-row");
const chkEncryptHeader = document.getElementById("chk-encrypt-header");
const NO_PASSWORD_FORMATS = new Set([
  "tar.zst", "zst", "tar.gz", "gz", "tar.bz2", "bz2", "tar.xz", "xz", "tar", "iso",
]);

function syncCompressOptions() {
  const fmt = formatSelect.value;
  if (NO_PASSWORD_FORMATS.has(fmt)) {
    compressPassInput.value = "";
    compressPassInput.disabled = true;
    compressPassInput.placeholder = "Not supported";
  } else {
    compressPassInput.disabled = false;
    compressPassInput.placeholder = "Optional";
  }
  levelSelect.disabled = fmt === "tar" || fmt === "iso";
  if (fmt === "7z") {
    encryptHeaderRow.classList.remove("hidden");
  } else {
    encryptHeaderRow.classList.add("hidden");
    chkEncryptHeader.checked = false;
  }
}

formatSelect.onchange = syncCompressOptions;
syncCompressOptions();

// Status Banner & Open File Location
const statusBox = document.getElementById("status-box");
const statusText = document.getElementById("status-text");
const openOutputBtn = document.getElementById("btn-open-output");
let lastOutputTarget = null;

function showStatus(msg, isError = false, revealPath = null) {
  statusText.textContent = msg;
  statusBox.className = isError ? "status err" : "status ok";
  lastOutputTarget = revealPath;
  if (revealPath && !isError) {
    openOutputBtn.classList.remove("hidden");
  } else {
    openOutputBtn.classList.add("hidden");
  }
}

openOutputBtn.onclick = () => {
  if (lastOutputTarget) {
    revealItemInDir(lastOutputTarget);
  }
};

// Live Progress & Cancel Controls
const progressCard = document.getElementById("progress-card");
const progressPhase = document.getElementById("progress-phase");
const progressBarFill = document.getElementById("progress-bar-fill");
const progressFile = document.getElementById("progress-file");
const progressStats = document.getElementById("progress-stats");
const btnCancelOp = document.getElementById("btn-cancel-op");

let operationActive = false;

function startProgressUI(phaseLabel) {
  operationActive = true;
  statusBox.className = "status";
  progressPhase.textContent = `${phaseLabel}... 0%`;
  progressBarFill.style.width = "0%";
  progressFile.textContent = "Preparing...";
  progressStats.textContent = "0 B";
  btnCancelOp.disabled = false;
  btnCancelOp.textContent = "Cancel";
  progressCard.classList.remove("hidden");
}

function stopProgressUI() {
  operationActive = false;
  progressCard.classList.add("hidden");
}

btnCancelOp.onclick = async () => {
  if (!operationActive) return;
  btnCancelOp.disabled = true;
  btnCancelOp.textContent = "Cancelling...";
  await invoke("cancel_operation");
};

listen("operation-progress", (event) => {
  if (!operationActive) return;
  const p = event.payload;
  if (isDraggingOut) btnCancelOp.classList.remove("hidden");
  const hasKnownTotal = p.total_bytes > 0 || p.total_files > 0;
  const pct = hasKnownTotal ? `${p.percent.toFixed(1)}%` : "Streaming...";
  progressPhase.textContent = `${p.phase}... ${pct}`;
  progressBarFill.style.width = `${hasKnownTotal ? p.percent : 100}%`;
  progressFile.textContent = p.current_file || "Working...";
  progressFile.title = p.current_file || "";

  const sizePart =
    p.total_bytes > 0
      ? `${formatBytes(p.processed_bytes)} / ${formatBytes(p.total_bytes)}`
      : formatBytes(p.processed_bytes);
  const speedPart = p.speed_bps > 0 ? `${formatBytes(p.speed_bps)}/s` : "";
  const etaPart = formatEta(p.eta_seconds);

  progressStats.textContent = [sizePart, speedPart, etaPart].filter(Boolean).join(" • ");
});

// Modals (Password Prompt & Generic Action Modal)
const passwordModal = document.getElementById("password-modal");
const pwModalTitle = document.getElementById("pw-modal-title");
const pwModalDesc = document.getElementById("pw-modal-desc");
const pwModalInput = document.getElementById("pw-modal-input");
const btnPwCancel = document.getElementById("btn-pw-cancel");
const btnPwOk = document.getElementById("btn-pw-ok");

function askPasswordModal(title, desc) {
  return new Promise((resolve) => {
    pwModalTitle.textContent = title;
    pwModalDesc.textContent = desc;
    pwModalInput.value = "";
    pwModalInput.type = "password";
    passwordModal.classList.remove("hidden");
    setTimeout(() => pwModalInput.focus(), 20);

    const cleanup = (val) => {
      passwordModal.classList.add("hidden");
      pwModalInput.onkeydown = null;
      resolve(val);
    };

    btnPwCancel.onclick = () => cleanup(null);
    btnPwOk.onclick = () => cleanup(pwModalInput.value);
    pwModalInput.onkeydown = (e) => {
      if (e.key === "Enter") cleanup(pwModalInput.value);
      if (e.key === "Escape") cleanup(null);
    };
  });
}

const actionModal = document.getElementById("action-modal");
const actionModalTitle = document.getElementById("action-modal-title");
const actionModalDesc = document.getElementById("action-modal-desc");
const actionModalInput = document.getElementById("action-modal-input");
const actionModalActions = document.getElementById("action-modal-actions");

function showActionModal({ title, desc, inputValue = null, buttons }) {
  return new Promise((resolve) => {
    actionModalTitle.textContent = title;
    actionModalDesc.textContent = desc;

    if (inputValue !== null) {
      actionModalInput.value = inputValue;
      actionModalInput.classList.remove("hidden");
      setTimeout(() => {
        actionModalInput.focus();
        const dot = inputValue.lastIndexOf(".");
        if (dot > 0) {
          actionModalInput.setSelectionRange(0, dot);
        } else {
          actionModalInput.select();
        }
      }, 20);
    } else {
      actionModalInput.classList.add("hidden");
    }

    actionModalActions.innerHTML = buttons
      .map(
        (b, i) =>
          `<button type="button" class="${b.cls}" data-act-idx="${i}" ${b.style ? `style="${b.style}"` : ""}>${escapeHtml(b.label)}</button>`
      )
      .join("");

    actionModal.classList.remove("hidden");

    const finish = (choice) => {
      actionModal.classList.add("hidden");
      actionModalInput.onkeydown = null;
      resolve({ choice, value: actionModalInput.value });
    };

    actionModalActions.querySelectorAll("[data-act-idx]").forEach((btn) => {
      const idx = Number(btn.dataset.actIdx);
      btn.onclick = () => finish(buttons[idx].value);
    });

    actionModalInput.onkeydown = (e) => {
      if (e.key === "Enter") finish(buttons[buttons.length - 1].value);
      if (e.key === "Escape") finish("cancel");
    };
  });
}

// Tab Switching
const tabCompress = document.getElementById("tab-compress");
const tabExtract = document.getElementById("tab-extract");
const panelCompress = document.getElementById("panel-compress");
const panelExtract = document.getElementById("panel-extract");

const newArchiveShade = document.getElementById("new-archive-shade");
function setNewArchiveOpen(openDialog) {
  if (operationActive) return;
  panelCompress.classList.toggle("hidden", !openDialog);
  newArchiveShade.classList.toggle("hidden", !openDialog);
  panelExtract.inert = openDialog;
  document.querySelector(".command-bar").inert = openDialog;
  document.querySelector(".header").inert = openDialog;
  if (openDialog) document.getElementById("btn-add-files").focus();
  else tabCompress.focus();
}
tabCompress.onclick = () => setNewArchiveOpen(true);
tabExtract.onclick = () => setNewArchiveOpen(false);
document.getElementById("btn-close-new").onclick = () => setNewArchiveOpen(false);
newArchiveShade.onclick = () => setNewArchiveOpen(false);
document.addEventListener("keydown", e => {
  if (e.key === "Escape" && !panelCompress.classList.contains("hidden") && !operationActive && !document.querySelector(".modal-backdrop:not(.hidden)")) setNewArchiveOpen(false);
});

// Compress File Selection
let selectedInputs = [];
const listEl = document.getElementById("selected-list");

function renderList() {
  if (selectedInputs.length === 0) {
    listEl.innerHTML = `
      <div class="empty-hint">
        <strong>Drop files or folders here</strong>
        <span>or click + Add Files / + Add Folder above</span>
      </div>`;
    return;
  }
  listEl.innerHTML = selectedInputs
    .map(
      (p, idx) => `
      <div class="file-item">
        <span class="file-path" title="${escapeHtml(p)}">${escapeHtml(p)}</span>
        <button type="button" class="remove-item" data-remove-idx="${idx}" title="Remove">&times;</button>
      </div>`
    )
    .join("");

  listEl.querySelectorAll("[data-remove-idx]").forEach((btn) => {
    btn.onclick = () => {
      selectedInputs.splice(Number(btn.dataset.removeIdx), 1);
      renderList();
    };
  });
}

function addUniquePaths(paths) {
  for (const p of paths) {
    if (!selectedInputs.includes(p)) {
      selectedInputs.push(p);
    }
  }
  renderList();
}

document.getElementById("btn-add-files").onclick = async () => {
  const files = await open({ multiple: true, directory: false });
  if (files) {
    addUniquePaths(Array.isArray(files) ? files : [files]);
  }
};

document.getElementById("btn-add-folder").onclick = async () => {
  const folder = await open({ multiple: false, directory: true });
  if (folder) {
    addUniquePaths([folder]);
  }
};

document.getElementById("btn-clear").onclick = () => {
  selectedInputs = [];
  renderList();
};

// Compress Action
const SINGLE_FILE_TO_TAR = {
  gz: "tar.gz",
  bz2: "tar.bz2",
  xz: "tar.xz",
  zst: "tar.zst",
};
const btnRunCompress = document.getElementById("btn-run-compress");

btnRunCompress.onclick = async () => {
  if (selectedInputs.length === 0) {
    return showStatus("Select at least one file or folder first.", true);
  }
  let format = formatSelect.value;

  if (SINGLE_FILE_TO_TAR[format]) {
    const isSingleFile = await invoke("check_single_file_input", {
      inputs: selectedInputs,
    });
    if (!isSingleFile) {
      const tarFmt = SINGLE_FILE_TO_TAR[format];
      formatSelect.value = tarFmt;
      syncCompressOptions();
      showStatus(
        `.${format} only compresses a single file. Switched automatically to .${tarFmt} for multiple files/folders.`,
        false
      );
      format = tarFmt;
    }
  }

  const level = Number(levelSelect.value);
  const password = compressPassInput.value;
  const encryptHeader = format === "7z" && chkEncryptHeader.checked;

  const outputPath = await save({
    defaultPath: `archive.${format}`,
    filters: [{ name: format.toUpperCase(), extensions: [format.split(".").pop()] }],
  });
  if (!outputPath) return;

  btnRunCompress.disabled = true;
  btnRunCompress.textContent = "Compressing...";
  startProgressUI("Compressing");
  try {
    const savedPath = await invoke("compress_items", {
      inputs: selectedInputs,
      outputPath,
      format,
      password: password || null,
      level,
      encryptHeader,
    });
    stopProgressUI();
    setNewArchiveOpen(false);
    compressPassInput.value = "";
    chkEncryptHeader.checked = false;
    showStatus(`Archive created: ${savedPath}`, false, savedPath);
  } catch (err) {
    showStatus(String(err), true);
  } finally {
    stopProgressUI();
    btnRunCompress.disabled = false;
    btnRunCompress.textContent = "Create Archive...";
  }
};

// ============================================================================
// EXPLORER-LIKE ARCHIVE BROWSER, GRID THUMBNAILS, DOUBLE-CLICK OPEN & DRAG-OUT
// ============================================================================
const explorerCard = document.getElementById("explorer-card");
const previewSummary = document.getElementById("preview-summary");
const previewBadge = document.getElementById("preview-badge");
const explorerEditBar = document.getElementById("explorer-edit-bar");
const btnArchAddFiles = document.getElementById("btn-arch-add-files");
const btnArchAddFolder = document.getElementById("btn-arch-add-folder");
const btnArchRename = document.getElementById("btn-arch-rename");
const btnArchDelete = document.getElementById("btn-arch-delete");
const btnNavUp = document.getElementById("btn-nav-up");
const btnNavBack = document.getElementById("btn-nav-back");
const btnNavForward = document.getElementById("btn-nav-forward");
const treeEl = document.getElementById("folder-tree");
const contextMenu = document.getElementById("archive-context-menu");
const treeMenu = document.getElementById("tree-context-menu");
let treeMenuPath = null;
const breadcrumbsEl = document.getElementById("explorer-breadcrumbs");
const filterInput = document.getElementById("explorer-filter");
const searchScopeBtn = document.getElementById("btn-search-scope");
const archiveAddress = document.getElementById("archive-address");
const editAddressBtn = document.getElementById("btn-edit-address");
const refreshArchiveBtn = document.getElementById("btn-refresh-archive");
const closeArchiveBtn = document.getElementById("btn-close-archive");
const archiveTabTitle = document.getElementById("archive-tab-title");
const toggleTreeBtn = document.getElementById("btn-toggle-tree");
let searchAll = false;
function globalSearchActive() { return !!filterInput.value.trim(); }
function searchAreaLabel() { return searchAll ? "archive" : "this folder and subfolders"; }
function archiveName() { return currentArchivePath.split(/[\\/]/).pop() || "Archive explorer"; }
function setSearchScope(all) {
  searchAll = all;
  searchScopeBtn.setAttribute("aria-pressed", String(all));
  filterInput.placeholder = all ? "Search entire archive" : "Search folder & subfolders";
}
function finishAddressEdit() {
  archiveAddress.classList.add("hidden");
  breadcrumbsEl.classList.remove("hidden");
}
function beginAddressEdit() {
  if (!folderMap || operationActive) return;
  archiveAddress.value = currentFolder ? "/" + currentFolder : "/";
  breadcrumbsEl.classList.add("hidden");
  archiveAddress.classList.remove("hidden");
  archiveAddress.focus(); archiveAddress.select();
}
editAddressBtn.disabled = true;
editAddressBtn.onclick = beginAddressEdit;
archiveAddress.addEventListener("blur", finishAddressEdit);
archiveAddress.addEventListener("keydown", e => {
  if (e.key === "Escape") { e.preventDefault(); finishAddressEdit(); explorerList.focus(); }
  if (e.key === "Enter") {
    e.preventDefault();
    const path = normalizePath(archiveAddress.value.trim());
    if (!folderMap?.has(path)) { showStatus("Folder not found in this archive.", true); return; }
    finishAddressEdit(); navigateToFolder(path); explorerList.focus();
  }
});
refreshArchiveBtn.onclick = () => { if (!operationActive && currentArchivePath) loadArchivePreview(currentArchivePath, currentFolder, true); };
closeArchiveBtn.onclick = () => {
  if (operationActive) return;
  ++previewRequest; ++thumbSessionId; thumbCache.clear();
  currentArchivePath = ""; currentArchiveEncrypted = false;
  updateThumbnailButton();
  document.getElementById("extract-source").value = "";
  extractPassInput.value = "";
  document.getElementById("archive-options").open = false;
  archiveTabTitle.textContent = "Archive explorer"; archiveTabTitle.removeAttribute("title");
  previewSummary.textContent = "Archive Explorer"; previewBadge.textContent = "No file loaded"; previewBadge.className = "preview-badge";
  closeArchiveBtn.disabled = refreshArchiveBtn.disabled = true;
  statusBox.className = "status";
  resetExplorerUI("Choose or drop an archive file to browse folders, preview files, and extract.");
};
toggleTreeBtn.onclick = () => {
  const hidden = treeEl.classList.toggle("hidden");
  toggleTreeBtn.setAttribute("aria-pressed", String(!hidden));
};
searchScopeBtn.onclick = () => {
  if (!folderMap || operationActive) return;
  setSearchScope(!searchAll);
  selectedPaths.clear(); selectionAnchor = focusedPath = null; renderLimit = PAGE_SIZE;
  explorerList.scrollTop = 0; renderExplorerRows(); filterInput.focus();
};
document.addEventListener("keydown", e => {
  const ctrl = e.ctrlKey || e.metaKey;
  const blocked = operationActive || !panelCompress.classList.contains("hidden") || document.querySelector(".modal-backdrop:not(.hidden)");
  // Never let browser refresh/history shortcuts unload the desktop workspace.
  if (e.key === "F5" || (ctrl && e.key.toLowerCase() === "r")) {
    e.preventDefault(); if (!blocked && currentArchivePath) refreshArchiveBtn.click(); return;
  }
  if (e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
    e.preventDefault(); if (!blocked) (e.key === "ArrowLeft" ? btnNavBack : btnNavForward).click(); return;
  }
  if (blocked) return;
  if (ctrl && e.key.toLowerCase() === "l" && folderMap) { e.preventDefault(); beginAddressEdit(); }
  else if (ctrl && e.key.toLowerCase() === "f" && folderMap) { e.preventDefault(); filterInput.focus(); filterInput.select(); }
  else if (ctrl && e.key.toLowerCase() === "o") { e.preventDefault(); document.getElementById("btn-pick-archive").click(); }
  else if (ctrl && e.key.toLowerCase() === "w" && currentArchivePath) { e.preventDefault(); closeArchiveBtn.click(); }
});
const btnViewList = document.getElementById("btn-view-list");
const btnViewGrid = document.getElementById("btn-view-grid");
const explorerCols = document.getElementById("explorer-cols");
const chkSelectAll = document.getElementById("chk-select-all");
const explorerList = document.getElementById("explorer-list");
const explorerStatus = document.getElementById("explorer-status");
const btnClearSelection = document.getElementById("btn-clear-selection");
const extractActionsWrap = document.getElementById("extract-actions");
const btnExtractSelected = document.getElementById("btn-extract-selected");
const btnRunExtract = document.getElementById("btn-run-extract");
const chkExtractSubfolder = document.getElementById("chk-extract-subfolder");
const extractPassInput = document.getElementById("extract-pass");


let currentArchivePath = "";
let currentArchiveEncrypted = false;
let folderMap = null;
let currentFolder = "";
let selectedPaths = new Set();
let visibleRows = [];
let renderLimit = PAGE_SIZE;
let sortField = "name"; // "name" | "type" | "modified" | "size"
let sortAsc = true;
let selectionAnchor = null;
let focusedPath = null;
let folderHistory = [];
let historyIndex = -1;
let previewRequest = 0;
let viewMode = localStorage.getItem("konkan-view-mode") || "list";
let thumbnailsEnabled = localStorage.getItem("konkan-thumbnails") !== "off";
const btnThumbnails = document.getElementById("btn-thumbnails");
function updateThumbnailButton() {
  btnThumbnails.classList.toggle("hidden", viewMode !== "grid");
  btnThumbnails.disabled = !currentArchivePath.toLowerCase().endsWith(".zip");
  btnThumbnails.setAttribute("aria-pressed", String(thumbnailsEnabled));
  btnThumbnails.classList.toggle("active", thumbnailsEnabled);
}
btnThumbnails.onclick = () => {
  thumbnailsEnabled = !thumbnailsEnabled;
  localStorage.setItem("konkan-thumbnails", thumbnailsEnabled ? "on" : "off");
  ++thumbSessionId; thumbCache.clear(); updateThumbnailButton();
  if (folderMap) renderExplorerRows();
};

// Thumbnail state (lazy, bounded memory)
let thumbSessionId = 0;
let thumbCache = new Map(); // cacheKey -> downscaled data URL (or null if unavailable)
let thumbObserver = null;
let thumbQueue = [];
let thumbInFlight = 0;

// Drag-out state
let leftMouseDown = false;
let pendingRowDrag = null;
let isDraggingOut = false;

// Inspect only a bounded header before asking the browser to decode an image.
// Unknown or malformed dimensions fall back to the normal file icon.
function thumbnailDimensions(url) {
  try {
    const comma = url.indexOf(","); if (comma < 0) return null;
    const raw = atob(url.slice(comma + 1, comma + 1 + 1398100));
    const a = Uint8Array.from(raw, c => c.charCodeAt(0));
    const d = new DataView(a.buffer);
    const ascii = (i, n) => String.fromCharCode(...a.subarray(i, i+n));
    const le24 = i => a[i] + a[i+1]*256 + a[i+2]*65536;
    if (a.length >= 24 && a[0] === 137 && ascii(1,3) === "PNG" && ascii(12,4) === "IHDR") return [d.getUint32(16), d.getUint32(20)];
    if (a.length >= 10 && (ascii(0,6) === "GIF87a" || ascii(0,6) === "GIF89a")) return [d.getUint16(6,true),d.getUint16(8,true)];
    if (a.length >= 26 && ascii(0,2) === "BM") {
      if (d.getUint32(14,true) === 12) return [d.getUint16(18,true),d.getUint16(20,true)];
      if (d.getUint32(14,true) >= 40) return [d.getInt32(18,true),Math.abs(d.getInt32(22,true))];
    }
    if (a.length >= 30 && ascii(0,4) === "RIFF" && ascii(8,4) === "WEBP") {
      const type = ascii(12,4);
      if (type === "VP8X") return [1+le24(24),1+le24(27)];
      if (type === "VP8L" && a[20] === 47) { const bits = d.getUint32(21,true); return [1+(bits&16383),1+((bits>>>14)&16383)]; }
      if (type === "VP8 " && a[23]===157 && a[24]===1 && a[25]===42) return [d.getUint16(26,true)&16383,d.getUint16(28,true)&16383];
    }
    if (a[0]===255 && a[1]===216) {
      let i=2;
      while(i+3<a.length) {
        if(a[i++]!==255) return null;
        while(a[i]===255) i++;
        const marker=a[i++];
        if(marker===217||marker===218) break;
        if(marker===1||(marker>=208&&marker<=215)) continue;
        const len=d.getUint16(i); if(len<2||i+len>a.length) break;
        if([192,193,194,195,197,198,199,201,202,203,205,206,207].includes(marker)&&len>=7) return [d.getUint16(i+5),d.getUint16(i+3)];
        i+=len;
      }
    }
  } catch { /* unsupported or truncated image */ }
  return null;
}

function thumbnailWithinLimits(url) {
  if (typeof url !== "string" || !/^data:image\/(jpeg|png|gif|bmp|webp);base64,/.test(url)) return false;
  const dims = thumbnailDimensions(url);
  return !!dims && dims.every(n => Number.isInteger(n) && n > 0 && n <= 12000) && dims[0]*dims[1] <= 24000000;
}

function downscaleImageDataUrl(dataUrl, maxDim = 220) {
  return new Promise((resolve) => {
    if (!thumbnailWithinLimits(dataUrl)) { resolve(null); return; }
    const img = new Image();
    img.onload = () => {
      try {
        if (!img.naturalWidth || !img.naturalHeight || img.naturalWidth * img.naturalHeight > 24000000) { resolve(null); return; }
        const scale = Math.min(1, maxDim / Math.max(img.width || 1, img.height || 1));
        const w = Math.max(1, Math.round(img.width * scale));
        const h = Math.max(1, Math.round(img.height * scale));
        const canvas = document.createElement("canvas");
        canvas.width = w;
        canvas.height = h;
        const ctx = canvas.getContext("2d");
        ctx.drawImage(img, 0, 0, w, h);
        resolve(canvas.toDataURL("image/jpeg", 0.78));
      } catch {
        resolve(null);
      }
    };
    img.onerror = () => resolve(null);
    img.src = dataUrl;
  });
}

function setThumbCache(key, value) {
  if (thumbCache.has(key)) thumbCache.delete(key);
  thumbCache.set(key, value);
  while (thumbCache.size > MAX_THUMB_CACHE) {
    const oldest = thumbCache.keys().next().value;
    thumbCache.delete(oldest);
  }
}

function applyThumbToElement(boxEl, url) {
  if (!boxEl || !boxEl.isConnected || !url || boxEl.querySelector(".grid-thumb-img")) return;
  const img = document.createElement("img");
  img.className = "grid-thumb-img";
  img.src = url;
  img.alt = "";
  const glyph = boxEl.querySelector(".grid-glyph");
  if (glyph) glyph.remove();
  boxEl.prepend(img);
}

function pumpThumbQueue() {
  while (thumbInFlight < MAX_CONCURRENT_THUMBS && thumbQueue.length > 0) {
    const task = thumbQueue.shift();
    if (task.session !== thumbSessionId || !task.el.isConnected) continue;

    const cacheKey = `${task.archivePath}::${task.entryPath}`;
    if (thumbCache.has(cacheKey)) {
      const cached = thumbCache.get(cacheKey);
      if (cached) applyThumbToElement(task.el, cached);
      continue;
    }

    thumbInFlight++;
    invoke("read_archive_thumbnail", {
      archivePath: task.archivePath,
      entryPath: task.entryPath,
    })
      .then(async (rawUrl) => {
        if (task.session !== thumbSessionId) return;
        if (!rawUrl) {
          setThumbCache(cacheKey, null);
          return;
        }
        const smallUrl = await downscaleImageDataUrl(rawUrl, 220);
        if (task.session !== thumbSessionId) return;
        setThumbCache(cacheKey, smallUrl);
        if (smallUrl) {
          applyThumbToElement(task.el, smallUrl);
        }
      })
      .catch(() => {
        if (task.session === thumbSessionId) setThumbCache(cacheKey, null);
      })
      .finally(() => {
        thumbInFlight--;
        pumpThumbQueue();
      });
  }
}

function disconnectThumbObserver() {
  ++thumbSessionId;
  if (thumbObserver) {
    thumbObserver.disconnect();
    thumbObserver = null;
  }
  thumbQueue = [];
}

function setupGridThumbnails() {
  disconnectThumbObserver();
  if (!thumbnailsEnabled || viewMode !== "grid" || !currentArchivePath.toLowerCase().endsWith(".zip")) {
    return;
  }

  const session = ++thumbSessionId;
  const targets = explorerList.querySelectorAll(".grid-thumb-box[data-thumb-path]");
  if (targets.length === 0) return;

  const observer = new IntersectionObserver(
    (entries) => {
      if (session !== thumbSessionId) return;
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const el = entry.target;
        observer.unobserve(el);
        const entryPath = el.dataset.thumbPath;
        if (!entryPath) continue;
        const cacheKey = `${currentArchivePath}::${entryPath}`;
        if (thumbCache.has(cacheKey)) {
          const cached = thumbCache.get(cacheKey);
          if (cached) applyThumbToElement(el, cached);
        } else {
          thumbQueue.push({
            session,
            archivePath: currentArchivePath,
            entryPath,
            el,
          });
        }
      }
      pumpThumbQueue();
    },
    { root: explorerList, rootMargin: "120px" }
  );

  thumbObserver = observer;
  targets.forEach((el) => observer.observe(el));
}

function applyViewMode(mode) {
  viewMode = mode === "grid" ? "grid" : "list";
  updateThumbnailButton();
  localStorage.setItem("konkan-view-mode", viewMode);
  btnViewList.classList.toggle("active", viewMode === "list");
  btnViewGrid.classList.toggle("active", viewMode === "grid");
  explorerList.classList.toggle("grid-view", viewMode === "grid");
  explorerCols.classList.toggle("hidden", viewMode === "grid");
  if (folderMap) {
    renderExplorerRows();
  }
}

btnViewList.onclick = () => applyViewMode("list");
btnViewGrid.onclick = () => applyViewMode("grid");
applyViewMode(viewMode);

function createFolderNode(path, name) {
  return {
    path,
    name,
    folders: new Map(),
    files: [],
    totalSize: 0,
    fileCount: 0,
    modified: null,
    encrypted: false,
  };
}

function buildFolderTree(items) {
  const map = new Map();
  const root = createFolderNode("", "Root");
  map.set("", root);

  function ensureFolder(folderPath) {
    if (map.has(folderPath)) return map.get(folderPath);
    const parts = folderPath.split("/");
    let curPath = "";
    let parent = root;
    for (const part of parts) {
      curPath = curPath ? `${curPath}/${part}` : part;
      let node = map.get(curPath);
      if (!node) {
        node = createFolderNode(curPath, part);
        map.set(curPath, node);
        parent.folders.set(part, node);
      }
      parent = node;
    }
    return parent;
  }

  for (const item of items) {
    const norm = normalizePath(item.name);
    if (!norm) continue;
    const mod = item.modified ?? null;

    if (item.is_dir) {
      const node = ensureFolder(norm);
      if (item.encrypted) node.encrypted = true;
      if (mod !== null && (node.modified === null || mod > node.modified)) {
        node.modified = mod;
      }
      continue;
    }

    const slash = norm.lastIndexOf("/");
    const parentPath = slash === -1 ? "" : norm.slice(0, slash);
    const fileName = slash === -1 ? norm : norm.slice(slash + 1);
    const parent = ensureFolder(parentPath);

    parent.files.push({
      path: norm,
      name: fileName,
      size: item.size || 0,
      modified: mod,
      isDir: false,
      encrypted: !!item.encrypted,
      type: getFileType(fileName, false),
    });

    let cursor = parentPath;
    while (true) {
      const ancestor = map.get(cursor);
      if (ancestor) {
        ancestor.totalSize += item.size || 0;
        ancestor.fileCount += 1;
        if (item.encrypted) ancestor.encrypted = true;
        if (mod !== null && (ancestor.modified === null || mod > ancestor.modified)) {
          ancestor.modified = mod;
        }
      }
      if (!cursor) break;
      const idx = cursor.lastIndexOf("/");
      cursor = idx === -1 ? "" : cursor.slice(0, idx);
    }
  }

  return map;
}

function resetExplorerUI(emptyMessage, showEditBar = false) {
  disconnectThumbObserver();
  folderMap = null;
  folderHistory = [];
  historyIndex = -1;
  treeEl.innerHTML = '<div class="tree-empty">No archive open</div>';
  btnNavBack.disabled = btnNavForward.disabled = true;
  currentFolder = "";
  selectedPaths.clear();
  visibleRows = [];
  selectionAnchor = focusedPath = null;
  filterInput.value = "";
  filterInput.disabled = true;
  searchScopeBtn.disabled = editAddressBtn.disabled = true;
  setSearchScope(false); finishAddressEdit();
  btnNavUp.disabled = true;
  chkSelectAll.checked = false;
  chkSelectAll.indeterminate = false;
  chkSelectAll.disabled = true;
  explorerEditBar.classList.toggle("hidden", !showEditBar);
  breadcrumbsEl.innerHTML = `<span style="padding: 2px 6px;">Root</span>`;
  explorerList.innerHTML = `<div class="preview-empty">${emptyMessage}</div>`;
  updateSelectionUI();
}

function updateSortIndicators() {
  for (const field of ["name", "type", "modified", "size"]) {
    const el = document.getElementById(`sort-ind-${field}`);
    if (!el) continue;
    if (field === sortField) {
      el.innerHTML = sortAsc ? "&#9650;" : "&#9660;";
    } else {
      el.textContent = "";
    }
  }
}

function renderBreadcrumbs() {
  const parts = currentFolder ? currentFolder.split("/") : [];
  let html = `<button type="button" class="crumb-btn ${parts.length === 0 ? "current" : ""}" data-crumb="" title="${escapeHtml(currentArchivePath)}">${escapeHtml(archiveName())}</button>`;
  let accum = "";
  parts.forEach((part, idx) => {
    accum = accum ? `${accum}/${part}` : part;
    const isLast = idx === parts.length - 1;
    html += `<span class="crumb-sep">&#8250;</span>`;
    html += `<button type="button" class="crumb-btn ${isLast ? "current" : ""}" data-crumb="${escapeHtml(accum)}">${escapeHtml(part)}</button>`;
  });
  breadcrumbsEl.innerHTML = html;
  breadcrumbsEl.scrollLeft = breadcrumbsEl.scrollWidth;
}

function computeVisibleRows() {
  if (!folderMap) return [];
  const node = folderMap.get(currentFolder);
  if (!node) return [];

  const q = filterInput.value.trim().toLowerCase();
  const rows = [];

  if (globalSearchActive()) {
    for (const folder of folderMap.values()) {
      if (!searchAll && currentFolder && folder.path !== currentFolder && !folder.path.startsWith(currentFolder + "/")) continue;
      for (const sub of folder.folders.values()) {
        if (sub.name.toLowerCase().includes(q)) rows.push({path:sub.path,name:sub.name,size:sub.totalSize,fileCount:sub.fileCount,modified:sub.modified,isDir:true,encrypted:sub.encrypted,type:"Folder"});
      }
      for (const f of folder.files) if (f.name.toLowerCase().includes(q)) rows.push(f);
    }
  } else {
  for (const sub of node.folders.values()) {
    if (q && !sub.name.toLowerCase().includes(q)) continue;
    rows.push({
      path: sub.path,
      name: sub.name,
      size: sub.totalSize,
      fileCount: sub.fileCount,
      modified: sub.modified,
      isDir: true,
      encrypted: sub.encrypted,
      type: "Folder",
    });
  }

  for (const f of node.files) {
    if (q && !f.name.toLowerCase().includes(q)) continue;
    rows.push(f);
  }
  }

  rows.sort((a, b) => {
    if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
    let cmp = 0;
    if (sortField === "name") {
      cmp = a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
    } else if (sortField === "type") {
      cmp = a.type.localeCompare(b.type);
      if (cmp === 0) {
        cmp = a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
      }
    } else if (sortField === "modified") {
      cmp = (a.modified || 0) - (b.modified || 0);
    } else if (sortField === "size") {
      cmp = a.size - b.size;
    }
    return sortAsc ? cmp : -cmp;
  });

  return rows;
}

/** Updates selection classes & checkboxes IN PLACE so double-clicks and drags never reset */
function syncSelectionDOM() {
  explorerList.querySelectorAll(".exp-row, .grid-card").forEach((el) => {
    const isSel = selectedPaths.has(el.dataset.path);
    el.classList.toggle("selected", isSel);
    el.classList.toggle("keyboard-focus", el.dataset.path === focusedPath);
    el.setAttribute("aria-selected", String(isSel));
    const cb = el.querySelector(".row-check");
    if (cb) cb.checked = isSel;
  });
  updateSelectionUI();
}

function updateSelectionUI() {
  const count = selectedPaths.size;
  const editable = isEditableArchivePath(currentArchivePath) && folderMap !== null;

  btnRunExtract.disabled = !folderMap || operationActive;
  btnExtractSelected.disabled = !folderMap || !count || operationActive;
  btnArchRename.disabled = !editable || count !== 1 || operationActive;
  btnArchDelete.disabled = !editable || count === 0 || operationActive;
  btnArchAddFiles.disabled = !editable || operationActive;
  btnArchAddFolder.disabled = !editable || operationActive;

  if (!folderMap || visibleRows.length === 0) {
    chkSelectAll.checked = false;
    chkSelectAll.indeterminate = false;
    chkSelectAll.disabled = true;
  } else {
    chkSelectAll.disabled = false;
    let visibleSelected = 0;
    for (const r of visibleRows) {
      if (selectedPaths.has(r.path)) visibleSelected++;
    }
    chkSelectAll.checked = visibleSelected > 0 && visibleSelected === visibleRows.length;
    chkSelectAll.indeterminate = visibleSelected > 0 && visibleSelected < visibleRows.length;
  }

  if (count > 0) {
    let selBytes = 0;
    for (const row of visibleRows) if (selectedPaths.has(row.path)) selBytes += row.size;
    explorerStatus.textContent = `${count} item${count === 1 ? "" : "s"} selected (${formatBytes(selBytes)})${globalSearchActive() ? " • Extract Selected to preserve archive paths" : " • Drag out to Explorer or Extract Selected"}`;
    btnClearSelection.classList.remove("hidden");
    btnExtractSelected.textContent = `Extract Selected (${count})...`;
    btnExtractSelected.classList.remove("hidden");
    extractActionsWrap.classList.remove("single");
    btnRunExtract.className = "btn";
    btnRunExtract.textContent = "Extract All...";
  } else {
    const folderItems = visibleRows.length;
    explorerStatus.textContent = folderMap
      ? `${folderItems} item${folderItems === 1 ? "" : "s"}${globalSearchActive() ? ` found in ${searchAreaLabel()} • Double-click to open` : " in this folder • Double-click to open • Drag items out to Explorer"}`
      : "Double-click a folder to open or a file to preview • Drag items out to Explorer";
    btnClearSelection.classList.add("hidden");
    btnExtractSelected.classList.add("hidden");
    extractActionsWrap.classList.add("single");
    btnRunExtract.className = "primary";
    btnRunExtract.textContent = "Extract All...";
  }
}

function renderExplorerRows() {
  if (!folderMap) return;
  disconnectThumbObserver();
  visibleRows = computeVisibleRows();
  btnNavUp.disabled = currentFolder === "";
  renderBreadcrumbs();
  renderFolderTree();
  updateSortIndicators();

  if (visibleRows.length === 0) {
    const msg = filterInput.value.trim()
      ? (globalSearchActive() ? `No matching items in ${searchAreaLabel()}.` : "No matching items in this folder.")
      : "This folder is empty.";
    explorerList.innerHTML = `<div class="preview-empty">${msg}</div>`;
    updateSelectionUI();
    void refreshNativeIcons();
    return;
  }

  const slice = visibleRows.slice(0, renderLimit);
  const isZip = currentArchivePath.toLowerCase().endsWith(".zip");
  updateThumbnailButton();
  let html = "";

  if (viewMode === "grid") {
    html = slice
      .map((row, idx) => {
        const checked = selectedPaths.has(row.path);
        const canThumb = thumbnailsEnabled && isZip && !row.isDir && !row.encrypted && isPreviewableImage(row.name);
        const titleText = row.isDir
          ? `${row.path} (${row.fileCount} files, ${formatBytes(row.size)})`
          : `${row.path} • ${formatBytes(row.size)} • ${formatDate(row.modified)}`;

        return `
          <div class="grid-card ${checked ? "selected" : ""}" role="option" aria-selected="${checked}" data-idx="${idx}" data-path="${escapeHtml(row.path)}" data-dir="${row.isDir ? "1" : "0"}" title="${escapeHtml(titleText)}">
            <span class="grid-check-wrap"><input type="checkbox" class="row-check" ${checked ? "checked" : ""} /></span>
            <div class="grid-thumb-box" ${canThumb ? `data-thumb-path="${escapeHtml(row.path)}"` : ""}>
              <span class="grid-glyph">${getFileGlyph(row.name, row.isDir, true)}</span>
              ${!row.isDir ? `<span class="grid-ext-badge">${escapeHtml(row.type)}</span>` : ""}
            </div>
            <div class="grid-title">${escapeHtml(globalSearchActive() ? row.path : row.name)}${row.encrypted ? " &#128274;" : ""}</div>
            <div class="grid-sub">
              <span>${row.isDir ? `${row.fileCount} items` : formatBytes(row.size)}</span>
              <span>${row.modified ? formatDate(row.modified).slice(0, 10) : ""}</span>
            </div>
          </div>`;
      })
      .join("");
  } else {
    html = slice
      .map((row, idx) => {
        const checked = selectedPaths.has(row.path);
        const titleText = row.isDir
          ? `${row.path} (${row.fileCount} file${row.fileCount === 1 ? "" : "s"}, ${formatBytes(row.size)}) — Double-click to open`
          : `${row.path} (${formatBytes(row.size)}) — Double-click to preview`;

        return `
          <div class="exp-row ${checked ? "selected" : ""}" role="option" aria-selected="${checked}" data-idx="${idx}" data-path="${escapeHtml(row.path)}" data-dir="${row.isDir ? "1" : "0"}" title="${escapeHtml(titleText)}">
            <input type="checkbox" class="row-check" ${checked ? "checked" : ""} />
            <div class="exp-name ${row.isDir ? "folder" : ""}">
              <span>${getFileGlyph(row.name, row.isDir)}</span>
              <span class="exp-name-text">${escapeHtml(globalSearchActive() ? row.path : row.name)}</span>
              ${row.encrypted ? "<span>&#128274;</span>" : ""}
            </div>
            <div class="exp-type">${escapeHtml(row.type)}</div>
            <div class="exp-date">${formatDate(row.modified)}</div>
            <div class="exp-size">${formatBytes(row.size)}</div>
          </div>`;
      })
      .join("");
  }

  if (visibleRows.length > renderLimit) {
    const remaining = visibleRows.length - renderLimit;
    html += `
      <div class="load-more-wrap">
        <button type="button" class="btn" id="btn-load-more">Show more (${remaining} remaining)</button>
      </div>`;
  }

  explorerList.innerHTML = html;
  syncSelectionDOM();
  setupGridThumbnails();
  void refreshNativeIcons();
}

function renderFolderTree() {
  if (!folderMap) return;
  // Show ancestors and their immediate children, not every folder in a huge archive.
  const ancestors = new Set([""]);
  let cursor = currentFolder;
  while (cursor) {
    ancestors.add(cursor);
    cursor = cursor.includes("/") ? cursor.slice(0, cursor.lastIndexOf("/")) : "";
  }
  const rows = [];
  function add(node, depth) {
    rows.push(`<button type="button" class="tree-row ${node.path === currentFolder ? "current" : ""}" data-tree-path="${escapeHtml(node.path)}" style="padding-left:${Math.min(depth, 12) * 12 + 8}px" title="${escapeHtml(node.path || 'Archive root')}">${ancestors.has(node.path) && node.folders.size ? '▾' : node.folders.size ? '▸' : ' '} <span class="tree-folder">${getFileGlyph(node.path ? node.name : archiveName(), !!node.path)}</span> ${escapeHtml(node.path ? node.name : archiveName())}</button>`);
    if (ancestors.has(node.path)) {
      const children = [...node.folders.values()].sort((a,b) => a.name.localeCompare(b.name, undefined, {numeric:true}));
      // Bound DOM size; the full list remains available in the main pane.
      const shown = children.slice(0, 300);
      for (const child of children.slice(300)) if (ancestors.has(child.path)) shown.push(child);
      for (const child of shown) add(child, depth + 1);
      if (children.length > 300) rows.push('<div class="tree-note">More folders in the file list</div>');
    }
  }
  add(folderMap.get(""), 0);
  treeEl.innerHTML = rows.join("");
  btnNavBack.disabled = historyIndex <= 0;
  btnNavForward.disabled = historyIndex >= folderHistory.length - 1;
}

function navigateToFolder(folderPath, record = true) {
  if (operationActive || !folderMap || !folderMap.has(folderPath)) return;
  if (folderPath === currentFolder) {
    if (globalSearchActive()) { filterInput.value = ""; setSearchScope(false); selectedPaths.clear(); selectionAnchor = focusedPath = null; renderLimit = PAGE_SIZE; renderExplorerRows(); }
    return;
  }
  if (record) {
    folderHistory = folderHistory.slice(0, historyIndex + 1);
    folderHistory.push(folderPath);
    historyIndex = folderHistory.length - 1;
  }
  currentFolder = folderPath;
  selectedPaths.clear();
  selectionAnchor = focusedPath = null;
  renderLimit = PAGE_SIZE;
  filterInput.value = "";
  setSearchScope(false);
  explorerList.scrollTop = 0;
  renderExplorerRows();
}

btnNavBack.onclick = () => {
  if (!operationActive && historyIndex > 0) navigateToFolder(folderHistory[--historyIndex], false);
};
btnNavForward.onclick = () => {
  if (!operationActive && historyIndex < folderHistory.length - 1) navigateToFolder(folderHistory[++historyIndex], false);
};
treeEl.addEventListener("click", e => {
  const row = e.target.closest("[data-tree-path]");
  if (row) navigateToFolder(row.dataset.treePath);
});

function navigateUp() {
  if (!currentFolder) return;
  const slash = currentFolder.lastIndexOf("/");
  navigateToFolder(slash === -1 ? "" : currentFolder.slice(0, slash));
}

btnNavUp.onclick = navigateUp;

breadcrumbsEl.addEventListener("click", (e) => {
  const btn = e.target.closest("[data-crumb]");
  if (btn) {
    navigateToFolder(btn.dataset.crumb);
  }
});

filterInput.addEventListener("input", () => {
  selectedPaths.clear();
  selectionAnchor = focusedPath = null;
  renderLimit = PAGE_SIZE;
  renderExplorerRows();
});

document.querySelectorAll(".col-sort").forEach((btn) => {
  btn.onclick = () => {
    const field = btn.dataset.sort;
    if (sortField === field) {
      sortAsc = !sortAsc;
    } else {
      sortField = field;
      sortAsc = true;
    }
    renderExplorerRows();
  };
});

chkSelectAll.onchange = () => {
  if (!folderMap) return;
  if (chkSelectAll.checked) {
    for (const r of visibleRows) selectedPaths.add(r.path);
  } else {
    for (const r of visibleRows) selectedPaths.delete(r.path);
  }
  syncSelectionDOM();
};

btnClearSelection.onclick = () => {
  selectedPaths.clear();
  selectionAnchor = focusedPath = null;
  syncSelectionDOM();
};

// ============================================================================
// DOUBLE-CLICK TO OPEN FILE (WITH EXECUTABLE SAFETY WARNING)
// ============================================================================
async function openFileFromArchive(entryPath) {
  if (!currentArchivePath || operationActive) return;
  const fileName = entryPath.includes("/")
    ? entryPath.slice(entryPath.lastIndexOf("/") + 1)
    : entryPath;

  if (isDangerousFile(fileName)) {
    const warn = await showActionModal({
      title: "Security Warning: Potentially Unsafe File",
      desc: `"${fileName}" may run code, open a link, or contain active content. Only open files from archives you completely trust. Do you want to extract and launch it?`,
      buttons: [
        { label: "Cancel", value: "cancel", cls: "btn btn-ghost" },
        { label: "Open Anyway", value: "open", cls: "btn btn-danger" },
      ],
    });
    if (warn.choice !== "open") return;
  }

  let password = extractPassInput.value;
  if (currentArchiveEncrypted && !password) {
    const entered = await askPasswordModal(
      "Password Required",
      `Enter the password to open "${fileName}":`
    );
    if (entered === null) return;
    password = entered;
    extractPassInput.value = password;
  }

  startProgressUI("Opening file");
  try {
    await invoke("open_archive_entry", {
      archivePath: currentArchivePath,
      entryPath,
      password: password || null,
      confirmedRisky: isDangerousFile(fileName),
    });
    showStatus(`Opened "${fileName}" in default app (cleaned up on exit).`, false);
  } catch (err) {
    showStatus(String(err), true);
  } finally {
    stopProgressUI();
  }
}

// ============================================================================
// NATIVE VIRTUAL-FILE DRAG-OUT TO WINDOWS EXPLORER
// ============================================================================
function collectDragEntries(selection) {
  const items = [];
  const seen = new Set();
  function add(path, size, isDir) {
    if (seen.has(path)) throw new Error("Duplicate archive filename. Use Extract Selected.");
    if (items.length >= 50000) throw new Error("Too many items to drag. Use Extract Selected.");
    seen.add(path);
    items.push({path, size, is_dir: isDir});
  }
  function walk(node) {
    add(node.path, 0, true);
    for (const child of node.folders.values()) walk(child);
    for (const file of node.files) add(file.path, file.size, false);
  }
  const node = folderMap?.get(currentFolder);
  if (!node) return items;
  for (const folder of node.folders.values()) if (selection.has(folder.path)) walk(folder);
  for (const file of node.files) if (selection.has(file.path)) add(file.path, file.size, false);
  return items;
}

async function initiateDragOut(originPath) {
  if (!currentArchivePath || operationActive || isDraggingOut) return;
  if (globalSearchActive()) { showStatus("Use Extract Selected for search results, or open the containing folder to drag files.", false); return; }
  if (!selectedPaths.has(originPath)) {
    selectedPaths.clear();
    selectedPaths.add(originPath);
    syncSelectionDOM();
  }
  const password = extractPassInput.value;
  if (currentArchiveEncrypted && !password) {
    const entered = await askPasswordModal("Password Required", "Enter the archive password, then drag the selected items again.");
    if (entered !== null) extractPassInput.value = entered;
    return; // A modal ends the original mouse gesture; never start a stale drag.
  }
  let items;
  try { items = collectDragEntries(selectedPaths); }
  catch (err) { showStatus(String(err), true); return; }
  if (!items.length || !leftMouseDown) return;
  isDraggingOut = true;
  startProgressUI("Drag to destination");
  progressFile.textContent = "Drop the selection into Windows Explorer. Press Esc to cancel the drag.";
  btnCancelOp.classList.add("hidden");
  try {
    const result = await invoke("drag_archive_items", {
      archivePath: currentArchivePath,
      selectedPaths: Array.from(selectedPaths),
      stripPrefix: currentFolder || null,
      password: password || null,
      items,
    });
    if (result === "dropped") showStatus("Windows accepted the drop.", false);
  } catch (err) {
    showStatus(String(err), true);
  } finally {
    leftMouseDown = false;
    pendingRowDrag = null;
    isDraggingOut = false;
    btnCancelOp.classList.remove("hidden");
    stopProgressUI();
  }
}

document.addEventListener("mousedown", (e) => {
  if (e.button === 0) leftMouseDown = true;
});

document.addEventListener("mouseup", () => {
  leftMouseDown = false;
  pendingRowDrag = null;
});

window.addEventListener("blur", () => {
  leftMouseDown = false;
  pendingRowDrag = null;
});

let suppressRowClick = false;
let marquee = null;
const marqueeBox = document.createElement("div");
marqueeBox.className = "selection-marquee hidden";
document.body.append(marqueeBox);
function finishMarquee() {
  if (!marquee) return;
  if (marquee.moved) suppressRowClick = true;
  marquee = null;
  marqueeBox.classList.add("hidden");
}
document.addEventListener("mouseup", finishMarquee);
window.addEventListener("blur", finishMarquee);

function selectPath(path, {range = false, additive = false, toggle = false} = {}) {
  const idx = visibleRows.findIndex(r => r.path === path);
  if (idx < 0) return;
  const anchorIdx = visibleRows.findIndex(r => r.path === selectionAnchor);
  if (range && anchorIdx >= 0) {
    if (!additive) selectedPaths.clear();
    for (let i = Math.min(idx, anchorIdx); i <= Math.max(idx, anchorIdx); i++) selectedPaths.add(visibleRows[i].path);
  } else {
    if (!additive && !toggle) selectedPaths.clear();
    if (toggle && selectedPaths.has(path)) selectedPaths.delete(path);
    else selectedPaths.add(path);
    selectionAnchor = path;
  }
  focusedPath = path;
  syncSelectionDOM();
}

explorerList.addEventListener("mousedown", (e) => {
  suppressRowClick = false;
  if (e.button !== 0 || operationActive || isDraggingOut || e.target.closest("button, input")) return;
  const itemEl = e.target.closest(".exp-row, .grid-card");
  explorerList.focus({preventScroll:true});
  if (itemEl) {
    // Modifier clicks must never initiate native drag-out or clear earlier selections.
    if (e.shiftKey || e.ctrlKey || e.metaKey) return;
    pendingRowDrag = {startX:e.clientX, startY:e.clientY, path:itemEl.dataset.path};
  } else {
    marquee = {x:e.clientX, y:e.clientY, moved:false, base:new Set(e.ctrlKey || e.metaKey ? selectedPaths : [])};
  }
});

document.addEventListener("mousemove", (e) => {
  if (!leftMouseDown || operationActive) return;
  if (marquee) {
    const x = Math.min(e.clientX, marquee.x), y = Math.min(e.clientY, marquee.y);
    const right = Math.max(e.clientX, marquee.x), bottom = Math.max(e.clientY, marquee.y);
    if (!marquee.moved && Math.hypot(right-x,bottom-y) < 5) return;
    marquee.moved = true;
    const bounds = explorerList.getBoundingClientRect();
    const l = Math.max(x,bounds.left), t = Math.max(y,bounds.top), r = Math.min(right,bounds.right), b = Math.min(bottom,bounds.bottom);
    Object.assign(marqueeBox.style,{left:`${l}px`,top:`${t}px`,width:`${Math.max(0,r-l)}px`,height:`${Math.max(0,b-t)}px`});
    marqueeBox.classList.remove("hidden");
    selectedPaths = new Set(marquee.base);
    explorerList.querySelectorAll(".exp-row, .grid-card").forEach(el => {
      const rect = el.getBoundingClientRect();
      if (r>l && b>t && rect.left<r && rect.right>l && rect.top<b && rect.bottom>t) selectedPaths.add(el.dataset.path);
    });
    syncSelectionDOM();
    return;
  }
  if (!pendingRowDrag) return;
  if (Math.hypot(e.clientX-pendingRowDrag.startX,e.clientY-pendingRowDrag.startY) >= 12) {
    const originPath = pendingRowDrag.path;
    pendingRowDrag = null;
    suppressRowClick = true;
    initiateDragOut(originPath);
  }
});

explorerList.addEventListener("click", (e) => {
  if (operationActive || suppressRowClick) { suppressRowClick = false; return; }
  if (e.target.id === "btn-load-more") {
    renderLimit += PAGE_SIZE;
    renderExplorerRows();
    return;
  }
  const itemEl = e.target.closest(".exp-row, .grid-card");
  if (!itemEl) {
    if (!e.ctrlKey && !e.metaKey && !e.shiftKey) btnClearSelection.click();
    return;
  }
  const path = itemEl.dataset.path;
  if (e.target.classList.contains("row-check")) {
    if (e.target.checked) selectedPaths.add(path); else selectedPaths.delete(path);
    selectionAnchor = focusedPath = path;
    syncSelectionDOM();
    return;
  }
  const additive = e.ctrlKey || e.metaKey;
  selectPath(path, {range:e.shiftKey, additive, toggle:additive && !e.shiftKey});
});

function openSelectedPath(path) {
  if (folderMap?.has(path)) navigateToFolder(path);
  else openFileFromArchive(path);
}
explorerList.addEventListener("dblclick", (e) => {
  if (operationActive || suppressRowClick || e.target.closest("input") || e.ctrlKey || e.shiftKey || e.metaKey) return;
  const itemEl = e.target.closest(".exp-row, .grid-card");
  if (itemEl) openSelectedPath(itemEl.dataset.path);
});

explorerList.addEventListener("keydown", (e) => {
  if (!folderMap || operationActive || e.target.matches("input")) return;
  const ctrl = e.ctrlKey || e.metaKey;
  if (e.key === "Backspace" || (e.altKey && e.key === "ArrowUp")) { e.preventDefault(); navigateUp(); }
  else if (e.altKey && e.key === "ArrowLeft") { e.preventDefault(); btnNavBack.click(); }
  else if (e.altKey && e.key === "ArrowRight") { e.preventDefault(); btnNavForward.click(); }
  else if (ctrl && e.key.toLowerCase() === "a") { e.preventDefault(); for (const r of visibleRows) selectedPaths.add(r.path); syncSelectionDOM(); }
  else if (e.key === "Escape") { e.preventDefault(); btnClearSelection.click(); }
  else if (e.key === "F2" && !btnArchRename.disabled) { e.preventDefault(); btnArchRename.click(); }
  else if (e.key === "Delete" && !btnArchDelete.disabled) { e.preventDefault(); btnArchDelete.click(); }
  else if (e.key === "Enter" && selectedPaths.size === 1) { e.preventDefault(); openSelectedPath([...selectedPaths][0]); }
  else if (e.key === " " && focusedPath) { e.preventDefault(); selectPath(focusedPath,{additive:true,toggle:true}); }
  else if (["ArrowUp","ArrowDown","ArrowLeft","ArrowRight","Home","End"].includes(e.key) && visibleRows.length) {
    e.preventDefault();
    let idx = visibleRows.findIndex(r => r.path === focusedPath);
    const step = viewMode === "grid" && ["ArrowUp","ArrowDown"].includes(e.key) ? Math.max(1, Math.floor(explorerList.clientWidth / 128)) : 1;
    if (e.key === "Home") idx = 0;
    else if (e.key === "End") idx = visibleRows.length-1;
    else idx = Math.max(0,Math.min(visibleRows.length-1,idx + (["ArrowUp","ArrowLeft"].includes(e.key)?-step:step)));
    const path = visibleRows[idx].path;
    if (idx >= renderLimit) { renderLimit = Math.ceil((idx+1)/PAGE_SIZE)*PAGE_SIZE; renderExplorerRows(); }
    if (ctrl && !e.shiftKey) { focusedPath = path; syncSelectionDOM(); }
    else selectPath(path,{range:e.shiftKey,additive:ctrl});
    explorerList.querySelector(`[data-idx="${idx}"]`)?.scrollIntoView({block:"nearest"});
  }
});

// Suppress the WebView browser menu on application surfaces.
document.addEventListener("contextmenu", e => { if (!e.target.closest("input, textarea, [contenteditable=true]")) e.preventDefault(); });
function positionMenu(menu, e) {
  menu.classList.remove("hidden");
  menu.style.left = `${Math.max(0,Math.min(e.clientX,innerWidth-menu.offsetWidth-4))}px`;
  menu.style.top = `${Math.max(0,Math.min(e.clientY,innerHeight-menu.offsetHeight-4))}px`;
}
treeEl.addEventListener("contextmenu", e => {
  e.preventDefault(); contextMenu.classList.add("hidden");
  if (operationActive || !folderMap) return;
  treeMenuPath = e.target.closest("[data-tree-path]")?.dataset.treePath ?? currentFolder;
  treeMenu.querySelector('[data-tree-command="back"]').disabled = btnNavBack.disabled;
  treeMenu.querySelector('[data-tree-command="forward"]').disabled = btnNavForward.disabled;
  positionMenu(treeMenu,e);
});
treeMenu.addEventListener("click", e => {
  const cmd = e.target.closest("[data-tree-command]")?.dataset.treeCommand;
  treeMenu.classList.add("hidden");
  if (cmd === "open") navigateToFolder(treeMenuPath);
  else if (cmd === "back") btnNavBack.click();
  else if (cmd === "forward") btnNavForward.click();
  else if (cmd === "refresh") refreshArchiveBtn.click();
});
explorerList.addEventListener("contextmenu", e => {
  e.preventDefault();
  treeMenu.classList.add("hidden");
  if (!folderMap || operationActive) return;
  const item = e.target.closest(".exp-row, .grid-card");
  if (item && !selectedPaths.has(item.dataset.path)) selectPath(item.dataset.path);
  const one = selectedPaths.size === 1;
  contextMenu.querySelector('[data-command="open"]').disabled = !one;
  contextMenu.querySelector('[data-command="location"]').disabled = !one || (!globalSearchActive() && [...selectedPaths][0]?.split("/").slice(0,-1).join("/") === currentFolder);
  contextMenu.querySelector('[data-command="extract"]').disabled = !selectedPaths.size;
  contextMenu.querySelector('[data-command="rename"]').disabled = btnArchRename.disabled;
  contextMenu.querySelector('[data-command="delete"]').disabled = btnArchDelete.disabled;
  positionMenu(contextMenu,e);
});
contextMenu.addEventListener("click", e => {
  const cmd = e.target.closest("[data-command]")?.dataset.command;
  contextMenu.classList.add("hidden");
  if (cmd === "open" && selectedPaths.size === 1) openSelectedPath([...selectedPaths][0]);
  else if (cmd === "location" && selectedPaths.size === 1) {
    const path = [...selectedPaths][0];
    const parent = path.includes("/") ? path.slice(0,path.lastIndexOf("/")) : "";
    if (parent !== currentFolder) navigateToFolder(parent);
    else { filterInput.value = ""; setSearchScope(false); renderLimit = PAGE_SIZE; renderExplorerRows(); }
    const idx = visibleRows.findIndex(row => row.path === path);
    if (idx >= renderLimit) { renderLimit = Math.ceil((idx+1)/PAGE_SIZE)*PAGE_SIZE; renderExplorerRows(); }
    selectPath(path); explorerList.querySelector(`[data-idx="${idx}"]`)?.scrollIntoView({block:"nearest"}); explorerList.focus();
  }
  else if (cmd === "extract") btnExtractSelected.click();
  else if (cmd === "rename") btnArchRename.click();
  else if (cmd === "delete") btnArchDelete.click();
  else if (cmd === "all") { for (const r of visibleRows) selectedPaths.add(r.path); syncSelectionDOM(); }
});
document.addEventListener("click", e => { if (!contextMenu.contains(e.target)) contextMenu.classList.add("hidden"); if (!treeMenu.contains(e.target)) treeMenu.classList.add("hidden"); });
document.addEventListener("keydown", e => { if (e.key === "Escape") { contextMenu.classList.add("hidden"); treeMenu.classList.add("hidden"); } });

async function loadArchivePreview(archivePath, preserveFolder = null, preserveHistory = false) {
  const savedHistory = preserveHistory ? [...folderHistory] : [];
  const savedIndex = historyIndex;
  const request = ++previewRequest;
  ++thumbSessionId; thumbCache.clear();
  if (archivePath !== currentArchivePath) {
    extractPassInput.value = "";
    document.getElementById("archive-options").open = false;
  }
  currentArchivePath = archivePath;
  updateThumbnailButton();
  currentArchiveEncrypted = false;
  document.getElementById("extract-source").value = archivePath;
  archiveTabTitle.textContent = archiveName(); archiveTabTitle.title = archivePath;
  closeArchiveBtn.disabled = refreshArchiveBtn.disabled = false;
  previewSummary.textContent = "Inspecting archive...";
  previewBadge.textContent = "Reading";
  previewBadge.className = "preview-badge";
  resetExplorerUI("Scanning archive contents...", false);

  const password = extractPassInput.value;
  try {
    const preview = await invoke("list_archive_contents", {
      archivePath,
      password: password || null,
    });

    if (request !== previewRequest) return;
    const isRar = archivePath.toLowerCase().endsWith(".rar");
    currentArchiveEncrypted = !!preview.requires_password && !isRar;

    if (!isRar && preview.requires_password && preview.items.length === 0) {
      previewSummary.textContent = "Encrypted Header (.7z)";
      previewBadge.textContent = "Filenames Hidden";
      previewBadge.className = "preview-badge locked";
      resetExplorerUI(
        "This .7z archive was created with <strong>Encrypt file names</strong> enabled. Enter the password below and press <strong>Unlock</strong>.",
        false
      );
      document.getElementById("archive-options").open = true;
      extractPassInput.focus();
      return;
    }

    previewSummary.textContent = `${preview.total_files.toLocaleString()} file${preview.total_files === 1 ? "" : "s"} (${formatBytes(preview.total_size)} uncompressed)`;
    if (isRar && preview.requires_password) {
      previewBadge.textContent = "Encrypted RAR entries unsupported";
      previewBadge.className = "preview-badge locked";
    } else if (preview.requires_password) {
      document.getElementById("archive-options").open = true;
      previewBadge.textContent = "AES-256 Encrypted";
      previewBadge.className = "preview-badge locked";
    } else {
      previewBadge.textContent = "Ready to Extract";
      previewBadge.className = "preview-badge";
    }

    const editable = isEditableArchivePath(archivePath);
    explorerEditBar.classList.toggle("hidden", !editable);

    folderMap = buildFolderTree(preview.items);
    currentFolder =
      preserveFolder && folderMap.has(preserveFolder) ? preserveFolder : "";
    folderHistory = [currentFolder];
    historyIndex = 0;
    if (preserveHistory && savedHistory[savedIndex] === currentFolder && savedHistory.every(p => folderMap.has(p))) { folderHistory = savedHistory; historyIndex = savedIndex; }
    selectedPaths.clear();
    selectionAnchor = focusedPath = null;
    renderLimit = PAGE_SIZE;
    filterInput.disabled = false;
    searchScopeBtn.disabled = editAddressBtn.disabled = false;

    if (preview.items.length === 0) {
      renderBreadcrumbs();
      renderFolderTree();
      explorerList.innerHTML = `<div class="preview-empty">This archive is empty. Drop files here to add them.</div>`;
      updateSelectionUI();
      return;
    }

    renderExplorerRows();
  } catch (err) {
    if (request !== previewRequest) return;
    previewSummary.textContent = "Preview unavailable";
    previewBadge.textContent = "Error";
    previewBadge.className = "preview-badge locked";
    resetExplorerUI(escapeHtml(String(err)), false);
  }
}

document.getElementById("btn-pick-archive").onclick = async () => {
  if (operationActive) return;
  const archive = await open({
    multiple: false,
    filters: [{ name: "Archives", extensions: ["zip", "7z", "rar", "wim", "iso", "zst", "tzst", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "tar"] }],
  });
  if (archive) {
    extractPassInput.value = "";
    loadArchivePreview(archive);
  }
};

document.getElementById("btn-unlock-preview").onclick = () => {
  if (!operationActive && currentArchivePath) {
    loadArchivePreview(currentArchivePath, currentFolder);
  }
};

extractPassInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !operationActive && currentArchivePath) {
    loadArchivePreview(currentArchivePath, currentFolder);
  }
});

// ============================================================================
// SAFE ARCHIVE EDITING ACTIONS (ADD / RENAME / DELETE)
// ============================================================================
async function ensurePasswordForEncryptedEdit(actionLabel) {
  let pw = extractPassInput.value;
  if (currentArchiveEncrypted && !pw) {
    const entered = await askPasswordModal(
      "Password Required",
      `This archive is encrypted. Enter its password to ${actionLabel}:`
    );
    if (entered === null) return null;
    pw = entered;
    extractPassInput.value = pw;
  }
  return pw;
}

let addPending = false;
async function addPathsToMountedArchive(paths) {
  if (addPending || operationActive) return;
  if (!currentArchivePath || !paths || paths.length === 0) return;
  if (!isEditableArchivePath(currentArchivePath)) {
    return showStatus(
      "Adding files into an existing archive is supported for .zip and .7z archives.",
      true
    );
  }

  addPending = true;
  const archivePath = currentArchivePath;
  const stayFolder = currentFolder;
  let started = false;
  try {
    const pw = await ensurePasswordForEncryptedEdit("add files into it");
    if (pw === null) return;
    const conflicts = await invoke("check_add_conflicts", {archivePath, inputs:paths, targetFolder:stayFolder || null, password:pw || null});
    if (conflicts.length) {
      const names = conflicts.slice(0, 5).join(", ") + (conflicts.length > 5 ? `, and ${conflicts.length - 5} more` : "");
      const choice = await showActionModal({title:"Replace files in archive?", desc:`${conflicts.length} existing file(s) will be replaced: ${names}. Replace these files or cancel without changing the archive.`, buttons:[{label:"Cancel",value:"cancel",cls:"btn btn-ghost"},{label:"Replace",value:"replace",cls:"btn btn-danger"}]});
      if (choice.choice !== "replace") return;
    }
    if (archivePath !== currentArchivePath || stayFolder !== currentFolder || operationActive) return;
    startProgressUI("Adding to archive"); started = true;
    updateSelectionUI();
    await invoke("add_to_archive", {
      archivePath,
      approvedReplacements: conflicts,
      inputs: paths,
      targetFolder: stayFolder || null,
      password: pw || null,
      level: 6,
      encryptHeader: false,
    });
    thumbCache.clear();
    const destLabel = stayFolder ? `/${stayFolder}` : "archive root";
    showStatus(
      `Updated ${destLabel}: ${paths.length} input item(s), ${conflicts.length} existing file(s) replaced.`,
      false,
      currentArchivePath
    );
    await loadArchivePreview(currentArchivePath, stayFolder);
  } catch (err) {
    showStatus(String(err), true);
  } finally {
    addPending = false;
    if (started) stopProgressUI();
    updateSelectionUI();
  }
}

btnArchAddFiles.onclick = async () => {
  const files = await open({ multiple: true, directory: false });
  if (files) {
    await addPathsToMountedArchive(Array.isArray(files) ? files : [files]);
  }
};

btnArchAddFolder.onclick = async () => {
  const folder = await open({ multiple: false, directory: true });
  if (folder) {
    await addPathsToMountedArchive([folder]);
  }
};

btnArchRename.onclick = async () => {
  if (selectedPaths.size !== 1 || !currentArchivePath) return;
  const oldPath = Array.from(selectedPaths)[0];
  const oldBase = oldPath.includes("/") ? oldPath.slice(oldPath.lastIndexOf("/") + 1) : oldPath;

  const res = await showActionModal({
    title: "Rename Item in Archive",
    desc: `Enter a new name for "${oldBase}":`,
    inputValue: oldBase,
    buttons: [
      { label: "Cancel", value: "cancel", cls: "btn btn-ghost" },
      { label: "Rename", value: "ok", cls: "primary", style: "width: auto; padding: 8px 18px;" },
    ],
  });

  if (res.choice !== "ok") return;
  const newName = (res.value || "").trim();
  if (!newName || newName === oldBase) return;

  let pw = extractPassInput.value;
  if (currentArchivePath.toLowerCase().endsWith(".7z") && currentArchiveEncrypted && !pw) {
    pw = await ensurePasswordForEncryptedEdit("rename items inside this .7z archive");
    if (pw === null) return;
  }

  const stayFolder = currentFolder;
  startProgressUI("Renaming");
  updateSelectionUI();
  try {
    await invoke("rename_in_archive", {
      archivePath: currentArchivePath,
      oldPath,
      newName,
      password: pw || null,
      level: 6,
    });
    thumbCache.clear();
    showStatus(`Renamed "${oldBase}" to "${newName}".`, false, currentArchivePath);
    await loadArchivePreview(currentArchivePath, stayFolder);
  } catch (err) {
    showStatus(String(err), true);
  } finally {
    stopProgressUI();
    updateSelectionUI();
  }
};

btnArchDelete.onclick = async () => {
  if (selectedPaths.size === 0 || !currentArchivePath) return;
  const targets = Array.from(selectedPaths);
  const count = targets.length;

  const res = await showActionModal({
    title: `Delete ${count} item${count === 1 ? "" : "s"} from archive?`,
    desc:
      count === 1
        ? `Remove "${targets[0]}" from this archive? The archive will be safely rebuilt via a temporary file.`
        : `Remove ${count} selected items from this archive? The archive will be safely rebuilt via a temporary file.`,
    buttons: [
      { label: "Cancel", value: "cancel", cls: "btn btn-ghost" },
      { label: "Delete", value: "delete", cls: "btn btn-danger" },
    ],
  });
  if (res.choice !== "delete") return;

  let pw = extractPassInput.value;
  if (currentArchivePath.toLowerCase().endsWith(".7z") && currentArchiveEncrypted && !pw) {
    pw = await ensurePasswordForEncryptedEdit("delete items from this .7z archive");
    if (pw === null) return;
  }

  const stayFolder = currentFolder;
  startProgressUI("Removing items");
  updateSelectionUI();
  try {
    await invoke("delete_from_archive", {
      archivePath: currentArchivePath,
      targetPaths: targets,
      password: pw || null,
      level: 6,
    });
    thumbCache.clear();
    showStatus(
      `Removed ${count} item${count === 1 ? "" : "s"} from archive.`,
      false,
      currentArchivePath
    );
    await loadArchivePreview(currentArchivePath, stayFolder);
  } catch (err) {
    showStatus(String(err), true);
  } finally {
    stopProgressUI();
    updateSelectionUI();
  }
};

// ============================================================================
// CONFLICT MODAL & EXTRACTION RUNNER
// ============================================================================
const conflictModal = document.getElementById("conflict-modal");
const conflictTitle = document.getElementById("conflict-title");
const conflictDesc = document.getElementById("conflict-desc");
const conflictListEl = document.getElementById("conflict-list");

function askConflictAction(conflicts) {
  return new Promise((resolve) => {
    const count = conflicts.length;
    conflictTitle.textContent =
      count === 1
        ? `"${conflicts[0]}" already exists`
        : `${count} files already exist in destination`;
    conflictDesc.textContent =
      count === 1
        ? "A file with this name already exists in the selected folder. How would you like to proceed?"
        : "The destination folder already contains files with matching names:";

    conflictListEl.innerHTML = conflicts
      .slice(0, 50)
      .map((name) => `<div>&#128196; ${escapeHtml(name)}</div>`)
      .join("");

    conflictModal.classList.remove("hidden");

    const cleanup = (choice) => {
      conflictModal.classList.add("hidden");
      resolve(choice);
    };

    document.getElementById("btn-conflict-replace").onclick = () => cleanup("replace");
    document.getElementById("btn-conflict-skip").onclick = () => cleanup("skip");
    document.getElementById("btn-conflict-cancel").onclick = () => cleanup("cancel");
  });
}

async function runExtraction(selective) {
  const archivePath = currentArchivePath || document.getElementById("extract-source").value;
  if (!archivePath) {
    return showStatus("Browse and select an archive file first.", true);
  }
  if (selective && selectedPaths.size === 0) {
    return showStatus("Select at least one file or folder first.", true);
  }

  let password = extractPassInput.value;
  if (currentArchiveEncrypted && !password) {
    const entered = await askPasswordModal(
      "Archive Password Required",
      "Enter the password to extract files from this encrypted archive:"
    );
    if (entered === null) return;
    password = entered;
    extractPassInput.value = password;
  }

  const outputDir = await open({
    directory: true,
    title: selective ? "Select Folder for Selected Items" : "Select Destination Folder",
  });
  if (!outputDir) return;

  const extractToSubfolder = chkExtractSubfolder.checked;
  const selList = selective ? Array.from(selectedPaths) : null;
  const stripPrefix = selective && currentFolder && !globalSearchActive() ? currentFolder : null;

  btnRunExtract.disabled = true;
  btnExtractSelected.disabled = true;
  const activeBtn = selective ? btnExtractSelected : btnRunExtract;
  const prevLabel = activeBtn.textContent;
  activeBtn.textContent = "Checking destination...";

  try {
    const conflicts = await invoke("check_extract_conflicts", {
      archivePath,
      outputDir,
      password: password || null,
      extractToSubfolder,
      selectedPaths: selList,
      stripPrefix,
    });

    let overwrite = true;
    if (conflicts.length > 0) {
      btnRunExtract.disabled = false;
      btnExtractSelected.disabled = false;
      activeBtn.textContent = prevLabel;
      const choice = await askConflictAction(conflicts);
      if (choice === "cancel") return;
      overwrite = choice === "replace";
      btnRunExtract.disabled = true;
      btnExtractSelected.disabled = true;
    }

    activeBtn.textContent = "Extracting...";
    startProgressUI(selective ? "Extracting selected" : "Extracting");
    const extractedDir = await invoke("extract_archive", {
      archivePath,
      outputDir,
      password: password || null,
      overwrite,
      extractToSubfolder,
      selectedPaths: selList,
      stripPrefix,
    });

    const prefixNote = selective
      ? `Extracted ${selList.length} selected item${selList.length === 1 ? "" : "s"} to ${extractedDir}`
      : `Extracted safely to ${extractedDir}`;
    const skipNote =
      conflicts.length > 0 && !overwrite
        ? ` (skipped ${conflicts.length} existing file${conflicts.length === 1 ? "" : "s"})`
        : "";
    showStatus(`${prefixNote}${skipNote}`, false, extractedDir);
  } catch (err) {
    showStatus(String(err), true);
  } finally {
    stopProgressUI();
    btnRunExtract.disabled = false;
    btnExtractSelected.disabled = false;
    updateSelectionUI();
  }
}

btnRunExtract.onclick = () => runExtraction(false);
btnExtractSelected.onclick = () => runExtraction(true);

// ============================================================================
// CONTEXT-AWARE DRAG & DROP (IGNORE SELF-DROPS FROM OUTGOING DRAG)
// ============================================================================
getCurrentWebview().onDragDropEvent(async (event) => {
  if (operationActive || isDraggingOut) return;
  const onExtractTab = panelCompress.classList.contains("hidden");

  if (event.payload.type === "over") {
    if (onExtractTab && currentArchivePath) {
      explorerCard.classList.add("dragover");
    } else {
      listEl.classList.add("dragover");
    }
    return;
  }

  if (event.payload.type === "leave") {
    listEl.classList.remove("dragover");
    explorerCard.classList.remove("dragover");
    return;
  }

  if (event.payload.type === "drop") {
    listEl.classList.remove("dragover");
    explorerCard.classList.remove("dragover");
    const paths = event.payload.paths || [];
    if (paths.length === 0) return;

    const singleArchive = paths.length === 1 && isSupportedArchivePath(paths[0]);

    if (onExtractTab) {
      if (currentArchivePath && folderMap !== null) {
        if (singleArchive) {
          if (paths[0].toLowerCase() === currentArchivePath.toLowerCase()) {
            return;
          }
          if (!isEditableArchivePath(currentArchivePath)) {
            extractPassInput.value = "";
            loadArchivePreview(paths[0]);
            return;
          }
          const choice = await showActionModal({
            title: "Dropped Archive File",
            desc: "An archive is already open. Do you want to add this file inside the current archive, or open it instead?",
            buttons: [
              { label: "Cancel", value: "cancel", cls: "btn btn-ghost" },
              { label: "Open Archive", value: "open", cls: "btn" },
              {
                label: "Add Into Current",
                value: "add",
                cls: "primary",
                style: "width: auto; padding: 8px 16px;",
              },
            ],
          });
          if (choice.choice === "open") {
            extractPassInput.value = "";
            loadArchivePreview(paths[0]);
          } else if (choice.choice === "add") {
            await addPathsToMountedArchive(paths);
          }
        } else if (isEditableArchivePath(currentArchivePath)) {
          await addPathsToMountedArchive(paths);
        } else {
          tabCompress.click();
          addUniquePaths(paths);
        }
        return;
      }

      if (singleArchive) {
        extractPassInput.value = "";
        loadArchivePreview(paths[0]);
      } else {
        tabCompress.click();
        addUniquePaths(paths);
      }
      return;
    }

    if (singleArchive && selectedInputs.length === 0) {
      tabExtract.click();
      extractPassInput.value = "";
      loadArchivePreview(paths[0]);
    } else {
      addUniquePaths(paths);
    }
  }
});

// ============================================================================
// STARTUP HANDLER (DOUBLE-CLICK ARCHIVE OR COMPACT RIGHT-CLICK PROGRESS MODE)
// ============================================================================
const btnCompactClose = document.getElementById("btn-compact-close");
btnCompactClose.onclick = () => invoke("close_app_window");

function enterCompactMode(phaseLabel, initialDetail) {
  document.body.classList.add("compact-mode");
  startProgressUI(phaseLabel);
  if (initialDetail) {
    progressFile.textContent = initialDetail;
  }
}

async function finishCompactSuccess(doneLabel) {
  operationActive = false;
  progressPhase.textContent = `${doneLabel} • 100%`;
  progressBarFill.style.width = "100%";
  progressFile.textContent = "Complete";
  btnCancelOp.classList.add("hidden");
  await new Promise((r) => setTimeout(r, 550));
  await invoke("close_app_window");
}

async function showCompactError(errMsg) {
  stopProgressUI();
  showStatus(String(errMsg), true);
  btnCompactClose.classList.remove("hidden");
  await invoke("resize_compact_window", { height: 155 });
}

async function runCompactContextExtract(archivePath, outputDir, extractToSubfolder) {
  const fileName = archivePath.split(/[\\/]/).pop() || archivePath;
  enterCompactMode("Extracting", `Inspecting ${fileName}...`);
  await invoke("resize_compact_window", { height: 145 });

  try {
    let password = null;
    const lower = archivePath.toLowerCase();

    // Check encryption metadata for formats that support passwords
    if (lower.endsWith(".zip") || lower.endsWith(".7z")) {
      const preview = await invoke("list_archive_contents", {
        archivePath,
        password: null,
      });

      if (preview.requires_password) {
        await invoke("resize_compact_window", { height: 240 });
        const entered = await askPasswordModal(
          "Archive Password Required",
          `Enter the password to extract "${fileName}":`
        );
        if (entered === null) {
          await invoke("close_app_window");
          return;
        }
        password = entered;
        await invoke("resize_compact_window", { height: 145 });
      }
    }

    progressFile.textContent = "Checking destination...";
    const conflicts = await invoke("check_extract_conflicts", {
      archivePath,
      outputDir,
      password: password || null,
      extractToSubfolder,
      selectedPaths: null,
      stripPrefix: null,
    });

    let overwrite = true;
    if (conflicts.length > 0) {
      await invoke("resize_compact_window", { height: 340 });
      const choice = await askConflictAction(conflicts);
      if (choice === "cancel") {
        await invoke("close_app_window");
        return;
      }
      overwrite = choice === "replace";
      await invoke("resize_compact_window", { height: 145 });
    }

    startProgressUI("Extracting");
    progressFile.textContent = fileName;

    await invoke("extract_archive", {
      archivePath,
      outputDir,
      password: password || null,
      overwrite,
      extractToSubfolder,
      selectedPaths: null,
      stripPrefix: null,
    });

    await finishCompactSuccess("Extracted");
  } catch (err) {
    await showCompactError(err);
  }
}

async function runCompactContextCompress(inputPath, outputPath, format) {
  const targetName = outputPath.split(/[\\/]/).pop() || outputPath;
  enterCompactMode("Compressing", targetName);
  await invoke("resize_compact_window", { height: 145 });

  try {
    await invoke("compress_items", {
      inputs: [inputPath],
      outputPath,
      format,
      password: null,
      level: 6,
      encryptHeader: false,
    });

    await finishCompactSuccess("Archived");
  } catch (err) {
    await showCompactError(err);
  }
}

invoke("get_startup_action").then(async (startup) => {
  if (!startup) {
    invoke("show_main_window");
    return;
  }

  if (startup.action === "open") {
    invoke("show_main_window");
    tabExtract.click();
    loadArchivePreview(startup.path);
  } else if (startup.action === "extract-here" && startup.output_path) {
    await runCompactContextExtract(startup.path, startup.output_path, false);
  } else if (startup.action === "extract-to-folder" && startup.output_path) {
    await runCompactContextExtract(startup.path, startup.output_path, true);
  } else if (startup.action === "compress-zip" && startup.output_path) {
    await runCompactContextCompress(startup.path, startup.output_path, "zip");
  } else if (startup.action === "compress-7z" && startup.output_path) {
    await runCompactContextCompress(startup.path, startup.output_path, "7z");
  } else {
    invoke("show_main_window");
  }
});