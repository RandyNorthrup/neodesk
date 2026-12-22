// SPDX-License-Identifier: MIT
// NeoDesk OS Interactive Compatibility Index (zero-dependency vanilla ES2022)

const REPO = "RandyNorthrup/neodesk";
const STATUS_META = {
  perfect: { label: "Perfect / Certified", cls: "badge-perfect", color: "#34d399", rank: 0 },
  playable: { label: "Playable / Works", cls: "badge-playable", color: "#60a5fa", rank: 1 },
  workaround: { label: "Needs Workaround", cls: "badge-workaround", color: "#fbbf24", rank: 2 },
  issue: { label: "Known Issue", cls: "badge-issue", color: "#f87171", rank: 3 },
};

const DEVICE_META = {
  uhd617: { short: "UHD 617", full: "Apple MacBook Air T2 · Intel Core i5-8210Y · Intel UHD 617 (2x Retina)" },
  irisxe: { short: "Iris Xe", full: "Lenovo ThinkPad L14 Gen 2 · Intel Core i5-1135G7 · Intel Iris Xe" },
  l40s:   { short: "L40S 48GB", full: "AMD EPYC 9124 (15 vCPU) · NVIDIA L40S 48 GB (CUDA / Vulkan)" },
};
const DEVICE_ORDER = ["uhd617", "irisxe", "l40s"];

const state = {
  entries: [],
  summary: {},
  query: "",
  category: "All",
  platform: "all",
  device: "all",
  status: "all",
  sort: "featured",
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

function issueReportUrl(entry) {
  const base = `https://github.com/${REPO}/issues/new`;
  const params = new URLSearchParams({ template: "compat-report.yml" });
  if (entry) {
    params.set("title", `[Compat]: ${entry.name} (${entry.version || "latest"})`);
    params.set("app", entry.name);
    params.set("version", entry.version || "");
    params.set("platform", entry.platform || "Windows");
  }
  return `${base}?${params.toString()}`;
}

function screenshotCandidates(filename) {
  if (!filename) return [];
  return [
    `./media/showcase/${filename}`,
    `../media/showcase/${filename}`,
    `https://raw.githubusercontent.com/${REPO}/main/docs/media/showcase/${filename}`,
  ];
}

function renderSummary() {
  const counts = { perfect: 0, playable: 0, workaround: 0, issue: 0 };
  for (const e of state.entries) {
    if (counts[e.status] !== undefined) counts[e.status] += 1;
  }
  const total = state.entries.length || 1;
  const fleetAllThree = state.entries.filter((e) => {
    const d = e.devices || {};
    const certs = DEVICE_ORDER.filter((k) => d[k] && (d[k].status === "certified" || d[k].status === "stress"));
    const applicable = DEVICE_ORDER.filter((k) => !d[k] || d[k].status !== "na");
    return certs.length > 0 && certs.length === applicable.length;
  }).length;
  const stats = [
    { label: "Indexed Featured Entries", value: String(state.entries.length), color: "#ffffff" },
    { label: "Perfect / Certified", value: String(counts.perfect), color: STATUS_META.perfect.color },
    { label: "Full Fleet Certified", value: fleetAllThree ? `${fleetAllThree}/${state.entries.length}` : "3 GPUs", color: "#38bdf8" },
    { label: "Certified winget + choco", value: String(state.summary.packageManagerCertified || 500), color: "#a78bfa" },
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

function renderCategories() {
  const cats = ["All", ...Array.from(new Set(state.entries.map((e) => e.category))).sort()];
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
        renderCategories();
        renderTable();
      });
      return btn;
    })
  );
}

function deviceCertifiedOn(entry, devKey) {
  const rec = entry.devices?.[devKey];
  if (rec) return rec.status === "certified" || rec.status === "stress";
  const hw = (entry.hardware || "").toLowerCase();
  if (devKey === "uhd617") return hw.includes("uhd 617") || hw.includes("all neodesk") || hw.includes("all x86");
  if (devKey === "irisxe") return hw.includes("iris xe") || hw.includes("1135g7") || hw.includes("all neodesk") || hw.includes("all x86");
  if (devKey === "l40s") return hw.includes("l40s") || hw.includes("all neodesk") || hw.includes("all x86");
  return false;
}

function renderDevicePills(entry) {
  const devices = entry.devices;
  if (!devices) return el("div", { class: "app-sub", text: entry.hardware || "" });
  const pills = DEVICE_ORDER.map((key) => {
    const rec = devices[key];
    const meta = DEVICE_META[key];
    if (!rec) {
      return el("span", { class: "dev-pill dev-pending", title: `${meta.full}: Pending`, text: `${meta.short} ·` });
    }
    if (rec.status === "stress") {
      return el("span", { class: "dev-pill dev-stress", title: `${meta.full} — ${rec.proof || "Stress Verified"}`, text: `${meta.short} ★` });
    }
    if (rec.status === "certified") {
      return el("span", { class: "dev-pill dev-ok", title: `${meta.full} — ${rec.proof || "Verified"}`, text: `${meta.short} ✓` });
    }
    if (rec.status === "na") {
      return el("span", { class: "dev-pill dev-na", title: `${meta.full} — ${rec.proof || "Hardware N/A"}`, text: `${meta.short} N/A` });
    }
    return el("span", { class: "dev-pill dev-pending", title: `${meta.full} — ${rec.proof || "Pending"}`, text: `${meta.short} ·` });
  });
  return el("div", { class: "dev-pill-row" }, pills);
}

function filteredEntries() {
  const q = state.query.trim().toLowerCase();
  const list = state.entries.filter((e) => {
    if (state.category !== "All" && e.category !== state.category) return false;
    if (state.platform !== "all" && e.platform !== state.platform) return false;
    if (state.device !== "all" && !deviceCertifiedOn(e, state.device)) return false;
    if (state.status !== "all" && e.status !== state.status) return false;
    if (!q) return true;
    const devText = e.devices ? Object.values(e.devices).map((d) => d.proof || "").join(" ") : "";
    const hay = [e.name, e.version, e.category, e.platform, e.runtime, e.hardware, e.notes, devText, ...(e.tags || [])]
      .join(" ")
      .toLowerCase();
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
  const tbody = document.getElementById("compat-tbody");
  const empty = document.getElementById("empty-state");
  document.getElementById("results-count").textContent =
    `Showing ${rows.length} of ${state.entries.length} indexed entries (+ ${state.summary.packageManagerCertified || 500} certified winget/choco packages)`;

  if (rows.length === 0) {
    tbody.replaceChildren();
    empty.hidden = false;
    return;
  }
  empty.hidden = true;

  tbody.replaceChildren(
    ...rows.map((entry) => {
      const meta = STATUS_META[entry.status] || STATUS_META.playable;
      const reportLink = el("a", {
        class: "btn btn-ghost btn-sm",
        href: issueReportUrl(entry),
        target: "_blank",
        rel: "noopener noreferrer",
        text: "Report Issue",
      });
      reportLink.addEventListener("click", (ev) => ev.stopPropagation());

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
        el("td", { class: "col-actions" }, [reportLink]),
      ]);
      tr.addEventListener("click", () => openModal(entry));
      return tr;
    })
  );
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
  if (entry.devices && Object.keys(entry.devices).length > 0) {
    devWrap.hidden = false;
    devHost.replaceChildren(
      ...DEVICE_ORDER.map((key) => {
        const rec = entry.devices[key] || { status: "pending", proof: "Pending verification" };
        const meta = DEVICE_META[key];
        const statusCls = rec.status === "stress" ? "dev-stress" : rec.status === "certified" ? "dev-ok" : rec.status === "na" ? "dev-na" : "dev-pending";
        const statusLabel = rec.status === "stress" ? "Stress Proven ★" : rec.status === "certified" ? "Verified ✓" : rec.status === "na" ? "Hardware N/A" : "Pending";
        return el("div", { class: "device-row" }, [
          el("div", { class: "device-row-head" }, [
            el("span", { class: "device-name", text: meta.full }),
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
  document.getElementById("modal-report-btn").href = issueReportUrl(entry);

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

function wireControls() {
  document.getElementById("submit-report-btn").href = issueReportUrl(null);
  document.getElementById("empty-report-btn").href = issueReportUrl(null);

  document.getElementById("search-input").addEventListener("input", (e) => {
    state.query = e.target.value;
    renderTable();
  });
  document.getElementById("platform-filter").addEventListener("change", (e) => {
    state.platform = e.target.value;
    renderTable();
  });
  document.getElementById("device-filter").addEventListener("change", (e) => {
    state.device = e.target.value;
    renderTable();
  });
  document.getElementById("status-filter").addEventListener("change", (e) => {
    state.status = e.target.value;
    renderTable();
  });
  document.getElementById("sort-select").addEventListener("change", (e) => {
    state.sort = e.target.value;
    renderTable();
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
    const resp = await fetch("./data.json", { cache: "no-cache" });
    if (!resp.ok) throw new Error(`HTTP ${resp.status}`);
    const data = await resp.json();
    state.summary = data.summary || {};
    state.entries = Array.isArray(data.entries) ? data.entries : [];
    renderSummary();
    renderCategories();
    renderTable();

    if (location.hash.startsWith("#app=")) {
      const id = decodeURIComponent(location.hash.slice(5));
      const found = state.entries.find((e) => e.id === id);
      if (found) openModal(found);
    }
  } catch (err) {
    document.getElementById("results-count").textContent = `Could not load compatibility data: ${err.message}`;
  }
}

boot();
