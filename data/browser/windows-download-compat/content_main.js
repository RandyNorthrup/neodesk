// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

(() => {
  'use strict';

  // Derive the running Chromium version cleanly so sites never flag an outdated browser.
  const rawUa = navigator.userAgent || '';
  const chromeMatch = rawUa.match(/Chrome\/([\d.]+)/);
  const fullVersion = chromeMatch ? chromeMatch[1] : '140.0.0.0';
  const majorVersion = fullVersion.split('.')[0] || '140';
  const winUa = `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${majorVersion}.0.0.0 Safari/537.36`;
  const winAppVersion = `5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/${majorVersion}.0.0.0 Safari/537.36`;

  const defineProp = (obj, prop, getter) => {
    try {
      Object.defineProperty(obj, prop, {
        get: getter,
        configurable: true,
        enumerable: true,
      });
    } catch (_) {
      // Ignore if host environment locked the property.
    }
  };

  const navProto = Object.getPrototypeOf(navigator);
  defineProp(navProto, 'platform', () => 'Win32');
  defineProp(navProto, 'userAgent', () => winUa);
  defineProp(navProto, 'appVersion', () => winAppVersion);
  defineProp(navProto, 'oscpu', () => 'Windows NT 10.0; Win64; x64');

  const origUad = navigator.userAgentData;
  const baseBrands = origUad && Array.isArray(origUad.brands) && origUad.brands.length > 0
    ? origUad.brands.map((b) => ({ brand: b.brand, version: b.version }))
    : [
        { brand: 'Chromium', version: majorVersion },
        { brand: 'Google Chrome', version: majorVersion },
        { brand: 'Not-A.Brand', version: '99' },
      ];
  const fullVersionList = baseBrands.map((b) => ({
    brand: b.brand,
    version: b.brand.includes('Not') ? '99.0.0.0' : fullVersion,
  }));

  const winUserAgentData = {
    brands: baseBrands,
    mobile: false,
    platform: 'Windows',
    toJSON() {
      return {
        brands: this.brands,
        mobile: false,
        platform: 'Windows',
      };
    },
    async getHighEntropyValues(hints) {
      const requested = Array.isArray(hints) ? hints : [];
      const result = {
        brands: baseBrands,
        mobile: false,
        platform: 'Windows',
      };
      const highEntropy = {
        architecture: 'x86',
        bitness: '64',
        formFactors: ['Desktop'],
        fullVersionList,
        model: '',
        platformVersion: '15.0.0',
        uaFullVersion: fullVersion,
        wow64: false,
      };
      for (const key of requested) {
        if (Object.prototype.hasOwnProperty.call(highEntropy, key)) {
          result[key] = highEntropy[key];
        }
      }
      return result;
    },
  };

  defineProp(navProto, 'userAgentData', () => winUserAgentData);
})();
