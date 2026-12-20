// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

'use strict';

const statusEl = document.getElementById('status');
const toggleBtn = document.getElementById('toggle');

function render(enabled) {
  statusEl.textContent = enabled ? 'Active (Windows 11)' : 'Paused';
  toggleBtn.textContent = enabled ? 'Pause' : 'Enable';
  toggleBtn.classList.toggle('off', !enabled);
}

chrome.storage.local.get({ enabled: true }).then(({ enabled }) => render(enabled));

toggleBtn.addEventListener('click', async () => {
  const { enabled } = await chrome.storage.local.get({ enabled: true });
  const next = !enabled;
  await chrome.storage.local.set({ enabled: next });
  render(next);
});
