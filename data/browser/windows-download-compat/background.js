// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

'use strict';

const DEFAULT_DOMAINS = [
  'adobe.com',
  'adobe.io',
  'adobelogin.com',
  'microsoft.com',
  'office.com',
  'office365.com',
  'autodesk.com',
  'affinity.serif.com',
  'corel.com',
  'coreldraw.com',
  'intuit.com',
  'native-instruments.com',
  'steinberg.net',
  'magix.com',
  'daybreakgames.com',
  'mtgo.com',
];

const RESOURCE_TYPES = [
  'main_frame',
  'sub_frame',
  'xmlhttprequest',
  'script',
  'other',
];

const STATIC_RULESET_ID = 'win_compat_static';

function computeWindowsHeaders() {
  const rawUa = self.navigator && self.navigator.userAgent ? self.navigator.userAgent : '';
  const match = rawUa.match(/Chrome\/([\d.]+)/);
  const fullVer = match ? match[1] : '140.0.0.0';
  const majorVer = fullVer.split('.')[0] || '140';
  return {
    ua: `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${majorVer}.0.0.0 Safari/537.36`,
    platform: '"Windows"',
    platformVersion: '"15.0.0"',
    arch: '"x86"',
    bitness: '"64"',
  };
}

async function syncAll() {
  const stored = await chrome.storage.local.get({ enabled: true, domains: DEFAULT_DOMAINS });
  const existing = await chrome.declarativeNetRequest.getDynamicRules();
  const removeRuleIds = existing.map((r) => r.id);

  if (!stored.enabled) {
    await chrome.declarativeNetRequest.updateEnabledRulesets({
      disableRulesetIds: [STATIC_RULESET_ID],
    });
    await chrome.declarativeNetRequest.updateDynamicRules({ removeRuleIds, addRules: [] });
    return;
  }

  // Upgrade the static fallback headers to the exact running Chrome major version with higher priority.
  await chrome.declarativeNetRequest.updateEnabledRulesets({
    enableRulesetIds: [STATIC_RULESET_ID],
  });

  const domains = Array.isArray(stored.domains) && stored.domains.length > 0
    ? stored.domains
    : DEFAULT_DOMAINS;
  const hdrs = computeWindowsHeaders();

  const addRules = [
    {
      id: 2,
      priority: 2,
      action: {
        type: 'modifyHeaders',
        requestHeaders: [
          { header: 'User-Agent', operation: 'set', value: hdrs.ua },
          { header: 'Sec-CH-UA-Platform', operation: 'set', value: hdrs.platform },
          { header: 'Sec-CH-UA-Platform-Version', operation: 'set', value: hdrs.platformVersion },
          { header: 'Sec-CH-UA-Arch', operation: 'set', value: hdrs.arch },
          { header: 'Sec-CH-UA-Bitness', operation: 'set', value: hdrs.bitness },
        ],
      },
      condition: {
        requestDomains: domains,
        resourceTypes: RESOURCE_TYPES,
      },
    },
  ];

  await chrome.declarativeNetRequest.updateDynamicRules({ removeRuleIds, addRules });
}

chrome.runtime.onInstalled.addListener(() => {
  syncAll().catch(() => {});
});

chrome.runtime.onStartup.addListener(() => {
  syncAll().catch(() => {});
});

chrome.storage.onChanged.addListener(() => {
  syncAll().catch(() => {});
});

syncAll().catch(() => {});
