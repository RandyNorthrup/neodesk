// SPDX-License-Identifier: MIT
// NeoDesk OS Interactive Compatibility Index (zero-dependency vanilla ES2022)
// Displays both the deep-certified Flagship Stress Showcase (data.json) and the
// multi-thousand bare-metal Fleet Verified Catalog (fleet-catalog.json), showing ONLY
// the hardware devices each app has actually been tested on.

const REPO = "RandyNorthrup/neodesk";
const PAGE_SIZE = 100;

const STATUS_META = {
  high_confidence: { label: "High Confidence · Working", cls: "badge-perfect", color: "#34d399", rank: 0 },
  launch_verified: { label: "Launch & UI Verified", cls: "badge-launch", color: "#38bdf8", rank: 1 },
  playable: { label: "Playable / Partial", cls: "badge-playable", color: "#60a5fa", rank: 2 },
  workaround: { label: "Needs Workaround", cls: "badge-workaround", color: "#fbbf24", rank: 3 },
  issue: { label: "Known Issue", cls: "badge-issue", color: "#f87171", rank: 4 },
};

const DEVICE_META = {
  uhd617:   { short: "UHD 617",    option: "Intel UHD 617 (MacBook Air T2)",             full: "Apple MacBook Air T2 · Intel Core i5-8210Y · Intel UHD 617 (2x Retina)" },
  irisxe:   { short: "Iris Xe",    option: "Intel Iris Xe (ThinkPad L14 Gen 2)",         full: "Lenovo ThinkPad L14 Gen 2 · Intel Core i5-1135G7 · Intel Iris Xe" },
  gtx1650:  { short: "GTX 1650",   option: "NVIDIA GTX 1650 4 GB (Acer TC-865)",         full: "Acer Aspire TC-865 · Intel Core i5-8400 · NVIDIA GeForce GTX 1650 4 GB" },
  l40s:     { short: "L40S 48GB",  option: "NVIDIA L40S 48 GB (EPYC Workstation)",       full: "AMD EPYC 9124 (15 vCPU) · NVIDIA L40S 48 GB (CUDA / Vulkan)" },
};
const DEVICE_ORDER = ["uhd617", "irisxe", "gtx1650", "l40s"];
const TESTED_STATUSES = new Set(["stress", "certified", "launch_ui", "issue"]);

function testedDevicesForEntry(entry) {
  const devices = entry?.devices;
  if (!devices) return [];
  return DEVICE_ORDER
    .filter((key) => {
      const rec = devices[key];
      return rec && TESTED_STATUSES.has(rec.status);
    })
    .map((key) => [key, devices[key]]);
}

function activeTestedDevices() {
  const counts = new Map();
  for (const entry of state.allEntries) {
    for (const [key] of testedDevicesForEntry(entry)) {
      counts.set(key, (counts.get(key) || 0) + 1);
    }
  }
  return DEVICE_ORDER.filter((key) => (counts.get(key) || 0) > 0).map((key) => ({
    key,
    count: counts.get(key) || 0,
    meta: DEVICE_META[key],
  }));
}

const state = {
  featured: [],
  fleet: [],
  allEntries: [],
  summary: {},
  fleetSummary: {},
  view: "all",
  query: "",
  category: "All",
  platform: "all",
  device: "all",
  status: "all",
  sort: "featured",
  page: 1,
};

function el(tag, attrs = {}, children = []) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") node.className = v;
    else if (k === "text") node.textContent = v;
    else if (v !== undefined && v !== null) node.setAttribute(k, String(v));
  }
  for (const child of children) {
    if (typeof child === "string") node.appendChild(document.createTextNode(child));
    else if (child) node.appendChild(child);
  }
  return node;
}

function buildGithubIssueUrl(template, paramsObj) {
  const base = `https://github.com/${REPO}/issues/new`;
  const params = new URLSearchParams({ template });
  for (const [k, v] of Object.entries(paramsObj)) {
    if (v !== undefined && v !== null && String(v).trim() !== "") {
      params.set(k, String(v).trim().slice(0, 5500));
    }
  }
  return `${base}?${params.toString()}`;
}

function mapPlatformToDropdown(platform, forRequest = false) {
  const p = (platform || "").toLowerCase();
  if (p.includes("android")) {
    return forRequest ? "Android (.apk / .xapk / .apkm / .apks / F-Droid)" : "Android (.apk / .xapk / .apkm / .apks)";
  }
  if (p.includes("macos") || p.includes("apple")) {
    return forRequest ? "macOS & Apple Ecosystem (iCloud / Time Machine / APFS / iOS)" : "macOS & Apple Ecosystem (iCloud / Time Machine / APFS / HFS+ / iOS)";
  }
  if (p.includes("linux")) return "Native Linux (Arch / Flathub / AppImage)";
  if (p.includes("console") || p.includes("handheld")) return "Console & Handheld System";
  if (p.includes("hardware") && !forRequest) return "Hardware, USB, Thunderbolt, Audio & VR";
  return "Windows (.exe / .msi / winget / choco / Scoop)";
}

function issueReportUrl(entry) {
  if (!entry) return buildGithubIssueUrl("compat-report.yml", {});
  return buildGithubIssueUrl("compat-report.yml", {
    title: `[Compat]: ${entry.name} (${entry.version || "latest"})`,
    app: entry.name,
    version: entry.version || "",
    platform: mapPlatformToDropdown(entry.platform, false),
  });
}

function screenshotCandidates(filename) {
  if (!filename) return [];
  const base = String(filename).split("/").pop();
  if (!base) return [];
  return [
    `./media/showcase/${base}`,
    `../media/showcase/${base}`,
    `https://raw.githubusercontent.com/${REPO}/main/docs/media/showcase/${base}`,
  ];
}

function normalizeFleetEntry(raw) {
  const tks = Array.isArray(raw.toolkits) && raw.toolkits.length ? raw.toolkits.join(" · ") : (raw.kind === "gui" ? "GUI" : "CLI");
  const srcLabel = {
    "scoop-extras": "Scoop Extras",
    "scoop-games": "Scoop Games",
    "scoop-main": "Scoop Main",
    "scoop-nirsoft": "Scoop NirSoft",
    "scoop-nonportable": "Scoop Nonportable",
    "scoop-versions": "Scoop Versions",
    "scoop-java": "Scoop Java",
    "scoop-php": "Scoop PHP",
    "arch-native": "Arch Linux Native",
    "flathub": "Flathub Flatpak",
    "winget": "Microsoft winget",
    "choco": "Chocolatey",
    "fdroid": "F-Droid Android APK",
    "izzyondroid": "IzzyOnDroid Android APK",
  }[raw.source] || raw.source || "Verified";
  const devKeys = testedDevicesForEntry(raw).map(([k]) => k);
  const hwNames = devKeys.map((k) => DEVICE_META[k]?.short || k).join(" / ");
  const isAndroid = (raw.platform || "").toLowerCase() === "android";
  const isLinux = (raw.platform || "").toLowerCase().includes("linux");
  const testSummary =
    raw.kind === "gui"
      ? isAndroid
        ? "real bare-metal GPU Wayland render check, zero crashes & zero translation-layer dialogs/leaks"
        : isLinux
          ? "real bare-metal Wayland GUI launch, client-interior pixel check & zero crashes"
          : "real GPU launch, client-interior pixel UI check & zero crash/translation-layer dialogs"
      : "native CLI execution check";
  return {
    id: raw.id,
    name: raw.name,
    version: raw.version || "latest",
    category: raw.category || "System & Utilities",
    platform: raw.platform || "Windows",
    status: raw.status || "launch_verified",
    runtime: `${tks} · ${srcLabel}`,
    graphics: raw.kind === "gui" ? "Native Wayland GPU Render Checked" : "Bare-Metal CLI Checked",
    hardware: hwNames || "NeoDesk OS x86_64",
    screenshot: "",
    verified: raw.verified || "2026-12-26",
    notes: `Automated bare-metal test from ${srcLabel} (${testSummary}) across ${devKeys.length} physical NeoDesk OS machine(s). Exhaustive per-button/shortcut testing is not claimed — report any edge-case issue via GitHub.`,
    devices: raw.devices || {},
    kind: raw.kind || "gui",
    source: raw.source || "",
    isFeatured: false,
  };
}

function renderDeviceFilter() {
  const select = document.getElementById("device-filter");
  if (!select) return;
  const active = activeTestedDevices();
  const prev = state.device;
  const validKeys = new Set(active.map((d) => d.key));
  if (prev !== "all" && !validKeys.has(prev)) {
    state.device = "all";
  }
  select.replaceChildren(
    el("option", { value: "all", text: `All Hardware (${active.length} GPU${active.length === 1 ? "" : "s"})` }),
    ...active.map(({ key, meta }) => el("option", { value: key, text: meta.option || meta.short }))
  );
  select.value = state.device;
}

function renderSummary() {
  const totalVerified = state.allEntries.length;
  const guiCount = state.allEntries.filter((e) => e.kind !== "cli").length;
  const activeDevs = activeTestedDevices();
  const multiGpu = state.allEntries.filter((e) => testedDevicesForEntry(e).length >= 2).length;
  const totalHwRuns = state.allEntries.reduce((acc, e) => acc + testedDevicesForEntry(e).length, 0);

  const stats = [
    { label: "Total Verified Apps", value: totalVerified.toLocaleString(), color: "#ffffff" },
    { label: "Modern GUI Verified", value: guiCount.toLocaleString(), color: STATUS_META.high_confidence.color },
    { label: "Multi-GPU Tested", value: multiGpu.toLocaleString(), color: "#38bdf8" },
    { label: `Hardware GPU Runs (${activeDevs.length} GPUs)`, value: totalHwRuns.toLocaleString(), color: "#a78bfa" },
  ];

  const cardsHost = document.getElementById("stat-cards");
  cardsHost.replaceChildren(
    ...stats.map((s) =>
      el("div", { class: "stat-card" }, [
        el("div", { class: "stat-value", style: `color: ${s.color}`, text: s.value }),
        el("div", { class: "stat-label", text: s.label }),
      ])
    )
  );

  const counts = { high_confidence: 0, launch_verified: 0, playable: 0, workaround: 0, issue: 0 };
  for (const e of state.allEntries) {
    if (counts[e.status] !== undefined) counts[e.status] += 1;
  }
  const total = totalVerified || 1;
  const barHost = document.getElementById("tier-bar");
  barHost.replaceChildren(
    ...Object.entries(counts)
      .filter(([, n]) => n > 0)
      .map(([tier, n]) => {
        const pct = ((n / total) * 100).toFixed(1);
        const meta = STATUS_META[tier];
        return el("div", {
          class: "progress-seg",
          style: `width: ${pct}%; background: ${meta.color}`,
          title: `${meta.label}: ${n} (${pct}%)`,
        });
      })
  );
}

function activePool() {
  if (state.view === "featured") return state.featured;
  if (state.view === "gui") return state.allEntries.filter((e) => e.kind !== "cli");
  if (state.view === "cli") return state.allEntries.filter((e) => e.kind === "cli");
  return state.allEntries;
}

function renderCategories() {
  const pool = activePool();
  const cats = ["All", ...Array.from(new Set(pool.map((e) => e.category))).sort()];
  if (!cats.includes(state.category)) state.category = "All";
  const host = document.getElementById("category-chips");
  host.replaceChildren(
    ...cats.map((cat) => {
      const btn = el("button", {
        type: "button",
        class: `chip${state.category === cat ? " active" : ""}`,
        text: cat,
      });
      btn.addEventListener("click", () => {
        state.category = cat;
        state.page = 1;
        renderCategories();
        renderTable();
      });
      return btn;
    })
  );
}

function deviceCertifiedOn(entry, devKey) {
  const rec = entry.devices?.[devKey];
  return Boolean(rec && TESTED_STATUSES.has(rec.status));
}

function renderDevicePills(entry) {
  const tested = testedDevicesForEntry(entry);
  if (tested.length === 0) return el("div", { class: "app-sub", text: entry.hardware || "" });
  const pills = tested.map(([key, rec]) => {
    const meta = DEVICE_META[key];
    if (rec.status === "stress") {
      return el("span", { class: "dev-pill dev-stress", title: `${meta.full} — ${rec.proof || "Stress Verified"}`, text: `${meta.short} ★` });
    }
    if (rec.status === "issue") {
      return el("span", { class: "dev-pill dev-issue", title: `${meta.full} — ${rec.proof || "Known Issue (Tested)"}`, text: `${meta.short} !` });
    }
    const fallback = rec.status === "launch_ui" ? "Launch & UI Verified" : "Verified";
    return el("span", { class: "dev-pill dev-ok", title: `${meta.full} — ${rec.proof || fallback}`, text: `${meta.short} ✓` });
  });
  return el("div", { class: "dev-pill-row" }, pills);
}

function filteredEntries() {
  const q = state.query.trim().toLowerCase();
  const list = activePool().filter((e) => {
    if (state.category !== "All" && e.category !== state.category) return false;
    if (state.platform !== "all" && e.platform !== state.platform) return false;
    if (state.device !== "all" && !deviceCertifiedOn(e, state.device)) return false;
    if (state.status !== "all" && e.status !== state.status) return false;
    if (!q) return true;
    const hay = `${e.name} ${e.version || ""} ${e.category} ${e.platform} ${e.runtime || ""} ${e.hardware || ""} ${e.source || ""}`.toLowerCase();
    return hay.includes(q);
  });

  if (state.sort === "name") {
    list.sort((a, b) => a.name.localeCompare(b.name));
  } else if (state.sort === "category") {
    list.sort((a, b) => a.category.localeCompare(b.category) || a.name.localeCompare(b.name));
  } else if (state.sort === "status") {
    list.sort((a, b) => (STATUS_META[a.status]?.rank ?? 9) - (STATUS_META[b.status]?.rank ?? 9) || a.name.localeCompare(b.name));
  }
  return list;
}

function renderTable() {
  const rows = filteredEntries();
  const totalPages = Math.max(1, Math.ceil(rows.length / PAGE_SIZE));
  if (state.page > totalPages) state.page = totalPages;
  const start = (state.page - 1) * PAGE_SIZE;
  const slice = rows.slice(start, start + PAGE_SIZE);

  const tbody = document.getElementById("compat-tbody");
  const empty = document.getElementById("empty-state");
  const pagBar = document.getElementById("pagination-bar");
  const activeGpuCount = activeTestedDevices().length;
  document.getElementById("results-count").textContent =
    rows.length === 0
      ? `0 matching entries (out of ${state.allEntries.length.toLocaleString()} verified apps)`
      : `Showing ${(start + 1).toLocaleString()}–${Math.min(start + PAGE_SIZE, rows.length).toLocaleString()} of ${rows.length.toLocaleString()} matching verified apps (${state.allEntries.length.toLocaleString()} total across ${activeGpuCount} GPU${activeGpuCount === 1 ? "" : "s"})`;

  if (rows.length === 0) {
    tbody.replaceChildren();
    const q = state.query.trim();
    document.getElementById("empty-state-title").textContent = q
      ? `"${q}" isn't in the Compatibility Index yet`
      : "No matching entries found";
    document.getElementById("empty-request-btn").textContent = q
      ? `+ Request "${q}" for Testing`
      : "+ Request This App for Testing";
    empty.hidden = false;
    pagBar.hidden = true;
    return;
  }
  empty.hidden = true;

  tbody.replaceChildren(
    ...slice.map((entry) => {
      const meta = STATUS_META[entry.status] || STATUS_META.playable;
      const reportBtn = el("button", {
        type: "button",
        class: "btn btn-ghost btn-sm",
        text: "Report Issue",
      });
      reportBtn.addEventListener("click", (ev) => {
        ev.stopPropagation();
        openSubmitModal("report", { entry });
      });

      const tr = el("tr", {}, [
        el("td", {}, [
          el("div", { class: "app-name", text: entry.name }),
          el("div", { class: "app-sub", text: entry.version || "" }),
        ]),
        el("td", { text: entry.category }),
        el("td", {}, [
          el("div", { text: entry.platform }),
          el("div", { class: "app-sub", text: entry.runtime }),
        ]),
        el("td", {}, [el("span", { class: `badge ${meta.cls}`, text: meta.label })]),
        el("td", {}, [renderDevicePills(entry)]),
        el("td", { class: "col-actions" }, [reportBtn]),
      ]);
      tr.addEventListener("click", () => openModal(entry));
      return tr;
    })
  );

  if (totalPages > 1) {
    pagBar.hidden = false;
    document.getElementById("page-info").textContent = `Page ${state.page} of ${totalPages}`;
    document.getElementById("page-prev").disabled = state.page <= 1;
    document.getElementById("page-next").disabled = state.page >= totalPages;
  } else {
    pagBar.hidden = true;
  }
}

function openModal(entry) {
  const modal = document.getElementById("detail-modal");
  const meta = STATUS_META[entry.status] || STATUS_META.playable;
  document.getElementById("modal-title").textContent = entry.name;
  document.getElementById("modal-version").textContent = entry.version ? `Verified Version: ${entry.version}` : "";
  document.getElementById("modal-badges").replaceChildren(
    el("span", { class: `badge ${meta.cls}`, text: meta.label }),
    el("span", { class: "badge badge-neutral", text: entry.category }),
    el("span", { class: "badge badge-neutral", text: entry.platform })
  );

  const shotWrap = document.getElementById("modal-shot-wrap");
  const shotImg = document.getElementById("modal-shot");
  const urls = screenshotCandidates(entry.screenshot);
  if (urls.length > 0) {
    let idx = 0;
    shotWrap.hidden = false;
    shotImg.alt = `${entry.name} verified on NeoDesk OS`;
    shotImg.onerror = () => {
      idx += 1;
      if (idx < urls.length) shotImg.src = urls[idx];
      else shotWrap.hidden = true;
    };
    shotImg.src = urls[0];
  } else {
    shotWrap.hidden = true;
    shotImg.removeAttribute("src");
  }

  const metaHost = document.getElementById("modal-meta");
  const items = [
    ["Runtime / Stack", entry.runtime],
    ["Hardware Verified", entry.hardware],
    ["Graphics / Display", entry.graphics || "Native Wayland"],
    ["Last Verified", entry.verified || "2026-12"],
  ];
  metaHost.replaceChildren(
    ...items.map(([k, v]) => el("div", {}, [el("dt", { text: k }), el("dd", { text: v })]))
  );

  const devWrap = document.getElementById("modal-devices-wrap");
  const devHost = document.getElementById("modal-devices");
  const tested = testedDevicesForEntry(entry);
  if (tested.length > 0) {
    devWrap.hidden = false;
    devHost.replaceChildren(
      ...tested.map(([key, rec]) => {
        const dmeta = DEVICE_META[key];
        const statusCls =
          rec.status === "stress" ? "dev-stress" : rec.status === "issue" ? "dev-issue" : "dev-ok";
        const statusLabel =
          rec.status === "stress"
            ? "Stress Tested ★"
            : rec.status === "issue"
              ? "Known Issue · Tested"
              : rec.status === "launch_ui"
                ? "Launch & UI Verified ✓"
                : "Observed Working ✓";
        return el("div", { class: "device-row" }, [
          el("div", { class: "device-row-head" }, [
            el("span", { class: "device-name", text: dmeta.full }),
            el("span", { class: `dev-pill ${statusCls}`, text: statusLabel }),
          ]),
          el("div", { class: "device-proof", text: rec.proof || "" }),
        ]);
      })
    );
  } else {
    devWrap.hidden = true;
    devHost.replaceChildren();
  }

  document.getElementById("modal-notes").textContent = entry.notes;
  const modalReportBtn = document.getElementById("modal-report-btn");
  modalReportBtn.onclick = () => {
    modal.close();
    openSubmitModal("report", { entry });
  };

  const copyBtn = document.getElementById("modal-copy-link");
  copyBtn.textContent = "Copy Direct Link";
  copyBtn.onclick = () => {
    const url = `${location.origin}${location.pathname}#app=${encodeURIComponent(entry.id)}`;
    navigator.clipboard?.writeText(url).catch(() => {});
    copyBtn.textContent = "Copied!";
    setTimeout(() => { copyBtn.textContent = "Copy Direct Link"; }, 1400);
  };

  history.replaceState(null, "", `#app=${encodeURIComponent(entry.id)}`);
  if (typeof modal.showModal === "function") modal.showModal();
  else modal.setAttribute("open", "");
}

function updateDiagCommands(tab, appName) {
  const cleanApp = (appName || "").replace(/["`$\\]/g, "").trim();
  const mdEl = document.getElementById("diag-cmd-md");
  const bundleEl = document.getElementById("diag-cmd-bundle");
  if (tab === "hardware") {
    mdEl.textContent = "neodesk diag --hardware --markdown --copy";
    bundleEl.textContent = "neodesk diag --hardware --bundle";
  } else if (cleanApp) {
    mdEl.textContent = `neodesk diag --app "${cleanApp}" --markdown --copy`;
    bundleEl.textContent = `neodesk diag --app "${cleanApp}" --bundle`;
  } else {
    mdEl.textContent = "neodesk diag --markdown --copy";
    bundleEl.textContent = "neodesk diag --bundle";
  }
}

function setSubmitTab(tab) {
  document.querySelectorAll("#submit-tabs .submit-tab").forEach((b) => {
    b.classList.toggle("active", b.dataset.tab === tab);
  });
  document.querySelectorAll("#submit-modal [data-panel]").forEach((panel) => {
    panel.hidden = panel.dataset.panel !== tab;
  });
  const activeApp =
    tab === "report"
      ? document.getElementById("rep-app").value
      : tab === "request"
        ? document.getElementById("req-app").value
        : "";
  updateDiagCommands(tab, activeApp);
}

function openSubmitModal(tab = "request", { entry = null, query = "" } = {}) {
  const modal = document.getElementById("submit-modal");
  const prefillName = entry ? entry.name : query.trim();
  if (tab === "request" && prefillName) {
    document.getElementById("req-app").value = prefillName;
  }
  if (tab === "report") {
    if (entry) {
      document.getElementById("rep-app").value = entry.name || "";
      document.getElementById("rep-version").value = entry.version || "";
      document.getElementById("rep-platform").value = mapPlatformToDropdown(entry.platform, false);
    } else if (prefillName) {
      document.getElementById("rep-app").value = prefillName;
    }
  }
  if (tab === "hardware" && prefillName) {
    document.getElementById("hw-device").value = prefillName;
  }
  setSubmitTab(tab);
  if (typeof modal.showModal === "function") modal.showModal();
  else modal.setAttribute("open", "");
}

function copyTextWithFeedback(btn, text) {
  const orig = btn.textContent;
  navigator.clipboard?.writeText(text).catch(() => {});
  btn.textContent = "Copied!";
  setTimeout(() => { btn.textContent = orig; }, 1400);
}

function wireControls() {
  const openWithQuery = (tab) => openSubmitModal(tab, { query: state.query });
  document.getElementById("open-request-btn").addEventListener("click", () => openWithQuery("request"));
  document.getElementById("open-report-btn").addEventListener("click", () => openWithQuery("report"));
  document.getElementById("open-hardware-btn").addEventListener("click", () => openWithQuery("hardware"));
  document.getElementById("open-diag-btn").addEventListener("click", () => openWithQuery("diag"));
  document.getElementById("empty-request-btn").addEventListener("click", () => openWithQuery("request"));
  document.getElementById("empty-report-btn").addEventListener("click", () => openWithQuery("report"));
  document.getElementById("empty-hardware-btn").addEventListener("click", () => openWithQuery("hardware"));
  document.getElementById("strip-request-btn").addEventListener("click", () => openWithQuery("request"));
  document.getElementById("strip-report-btn").addEventListener("click", () => openWithQuery("report"));
  document.getElementById("strip-hardware-btn").addEventListener("click", () => openWithQuery("hardware"));
  document.getElementById("strip-open-diag").addEventListener("click", () => openWithQuery("diag"));
  document.getElementById("strip-copy-diag").addEventListener("click", (e) => {
    copyTextWithFeedback(e.currentTarget, document.getElementById("strip-diag-cmd").textContent);
  });

  document.querySelectorAll("#submit-tabs .submit-tab").forEach((btn) => {
    btn.addEventListener("click", () => setSubmitTab(btn.dataset.tab));
  });
  document.querySelectorAll("[data-copy-target]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const target = document.getElementById(btn.dataset.copyTarget);
      if (target) copyTextWithFeedback(btn, target.textContent);
    });
  });
  document.getElementById("req-app").addEventListener("input", (e) => updateDiagCommands("request", e.target.value));
  document.getElementById("rep-app").addEventListener("input", (e) => updateDiagCommands("report", e.target.value));

  document.getElementById("form-request").addEventListener("submit", (e) => {
    e.preventDefault();
    const app = document.getElementById("req-app").value.trim();
    const url = buildGithubIssueUrl("compat-app-request.yml", {
      title: `[App Request]: ${app}`,
      app,
      platform: document.getElementById("req-platform").value,
      source: document.getElementById("req-source").value,
      workflows: document.getElementById("req-workflows").value,
      diag: document.getElementById("req-diag").value,
    });
    window.open(url, "_blank", "noopener,noreferrer");
  });

  document.getElementById("form-report").addEventListener("submit", (e) => {
    e.preventDefault();
    const app = document.getElementById("rep-app").value.trim();
    const version = document.getElementById("rep-version").value.trim();
    const url = buildGithubIssueUrl("compat-report.yml", {
      title: `[Compat]: ${app}${version ? ` (${version})` : ""}`,
      app,
      version,
      platform: document.getElementById("rep-platform").value,
      status: document.getElementById("rep-status").value,
      hardware: document.getElementById("rep-hardware").value,
      details: document.getElementById("rep-details").value,
      diag: document.getElementById("rep-diag").value,
    });
    window.open(url, "_blank", "noopener,noreferrer");
  });

  document.getElementById("form-hardware").addEventListener("submit", (e) => {
    e.preventDefault();
    const device = document.getElementById("hw-device").value.trim();
    const url = buildGithubIssueUrl("hardware-report.yml", {
      title: `[Hardware]: ${device}`,
      device,
      category: document.getElementById("hw-category").value,
      status: document.getElementById("hw-status").value,
      ids: document.getElementById("hw-ids").value,
      details: document.getElementById("hw-details").value,
      diag: document.getElementById("hw-diag").value,
    });
    window.open(url, "_blank", "noopener,noreferrer");
  });

  const submitModal = document.getElementById("submit-modal");
  document.getElementById("submit-modal-close").addEventListener("click", () => submitModal.close());
  submitModal.addEventListener("click", (e) => {
    if (e.target === submitModal) submitModal.close();
  });

  document.querySelectorAll("#view-tabs .view-tab").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.view = btn.dataset.view;
      state.page = 1;
      document.querySelectorAll("#view-tabs .view-tab").forEach((b) => b.classList.toggle("active", b === btn));
      renderCategories();
      renderTable();
    });
  });

  document.getElementById("search-input").addEventListener("input", (e) => {
    state.query = e.target.value;
    state.page = 1;
    renderTable();
  });
  document.getElementById("platform-filter").addEventListener("change", (e) => {
    state.platform = e.target.value;
    state.page = 1;
    renderTable();
  });
  document.getElementById("device-filter").addEventListener("change", (e) => {
    state.device = e.target.value;
    state.page = 1;
    renderTable();
  });
  document.getElementById("status-filter").addEventListener("change", (e) => {
    state.status = e.target.value;
    state.page = 1;
    renderTable();
  });
  document.getElementById("sort-select").addEventListener("change", (e) => {
    state.sort = e.target.value;
    state.page = 1;
    renderTable();
  });
  document.getElementById("page-prev").addEventListener("click", () => {
    if (state.page > 1) { state.page -= 1; renderTable(); window.scrollTo({ top: 0, behavior: "smooth" }); }
  });
  document.getElementById("page-next").addEventListener("click", () => {
    state.page += 1;
    renderTable();
    window.scrollTo({ top: 0, behavior: "smooth" });
  });

  const modal = document.getElementById("detail-modal");
  document.getElementById("modal-close").addEventListener("click", () => modal.close());
  modal.addEventListener("click", (e) => {
    if (e.target === modal) modal.close();
  });
  modal.addEventListener("close", () => {
    if (location.hash.startsWith("#app=")) history.replaceState(null, "", location.pathname + location.search);
  });
}

async function boot() {
  wireControls();
  try {
    const [dataResp, fleetResp] = await Promise.all([
      fetch("./data.json", { cache: "no-cache" }),
      fetch("./fleet-catalog.json", { cache: "no-cache" }).catch(() => null),
    ]);
    if (!dataResp.ok) throw new Error(`HTTP ${dataResp.status}`);
    const data = await dataResp.json();
    state.summary = data.summary || {};
    state.featured = (Array.isArray(data.entries) ? data.entries : []).map((e) => ({ ...e, kind: "gui", isFeatured: true }));

    if (fleetResp && fleetResp.ok) {
      const fleetData = await fleetResp.json();
      state.fleetSummary = fleetData.summary || {};
      const featKeys = new Set(
        state.featured.map((e) => `${(e.platform || "").toLowerCase()}::${(e.name || "").toLowerCase()}`)
      );
      state.fleet = (Array.isArray(fleetData.entries) ? fleetData.entries : [])
        .filter((e) => !featKeys.has(`${(e.platform || "").toLowerCase()}::${(e.name || "").toLowerCase()}`))
        .map(normalizeFleetEntry);
    }
    state.allEntries = [...state.featured, ...state.fleet];
    renderDeviceFilter();
    renderSummary();
    renderCategories();
    renderTable();

    if (location.hash.startsWith("#app=")) {
      const id = decodeURIComponent(location.hash.slice(5));
      const found = state.allEntries.find((e) => e.id === id);
      if (found) openModal(found);
    } else if (location.hash === "#submit" || location.hash === "#request") {
      openSubmitModal("request");
    } else if (location.hash === "#report") {
      openSubmitModal("report");
    } else if (location.hash === "#hardware") {
      openSubmitModal("hardware");
    } else if (location.hash === "#diag") {
      openSubmitModal("diag");
    }
  } catch (err) {
    document.getElementById("results-count").textContent = `Could not load compatibility data: ${err.message}`;
  }
}

boot();
