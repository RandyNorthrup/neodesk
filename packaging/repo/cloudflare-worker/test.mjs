// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
// End-to-end verification suite for the NeoDesk Cloudflare Workers + R2 update server.
import assert from "node:assert/strict";
import worker from "./src/index.js";

function makeMockBucket(objects) {
  function entry(key) {
    const raw = objects[key];
    if (!raw) return null;
    const bytes = raw.body instanceof Uint8Array ? raw.body : new TextEncoder().encode(raw.body);
    return {
      key,
      bytes,
      size: bytes.byteLength,
      httpEtag: raw.etag || `"etag-${key}"`,
      httpMetadata: raw.httpMetadata || {},
    };
  }
  return {
    async head(key) {
      const e = entry(key);
      if (!e) return null;
      return {
        size: e.size,
        httpEtag: e.httpEtag,
        writeHttpMetadata(h) {
          if (e.httpMetadata.contentType) h.set("Content-Type", e.httpMetadata.contentType);
        },
      };
    },
    async get(key, opts = {}) {
      const e = entry(key);
      if (!e) return null;
      const ifNoneMatch = opts.onlyIf?.get?.("if-none-match");
      if (ifNoneMatch && ifNoneMatch === e.httpEtag) {
        return {
          size: e.size,
          httpEtag: e.httpEtag,
          body: null,
          writeHttpMetadata() {},
        };
      }
      const rangeHeader = opts.range?.get?.("range");
      if (rangeHeader) {
        const m = /^bytes=(\d+)-(\d*)$/.exec(rangeHeader);
        if (m) {
          const offset = Number(m[1]);
          const end = m[2] ? Math.min(Number(m[2]), e.size - 1) : e.size - 1;
          const slice = e.bytes.slice(offset, end + 1);
          return {
            size: e.size,
            httpEtag: e.httpEtag,
            range: { offset, length: slice.byteLength },
            body: slice,
            writeHttpMetadata() {},
          };
        }
      }
      return {
        size: e.size,
        httpEtag: e.httpEtag,
        body: e.bytes,
        writeHttpMetadata(h) {
          if (e.httpMetadata.contentType) h.set("Content-Type", e.httpMetadata.contentType);
        },
      };
    },
  };
}

const env = {
  REPO_BUCKET: makeMockBucket({
    "stable/x86_64/channel.json": {
      body: JSON.stringify({ channel: "stable", version: "0.1.0", packages: {} }),
      etag: '"v1-chan"',
    },
    "stable/x86_64/neodesk.db": {
      body: new Uint8Array([0x28, 0xb5, 0x2f, 0xfd, 1, 2, 3, 4, 5, 6]),
      etag: '"v1-db"',
    },
    "stable/x86_64/neodesk-0.1.0-1-x86_64.pkg.tar.zst": {
      body: new Uint8Array(Array.from({ length: 64 }, (_, i) => i)),
      etag: '"v1-pkg"',
    },
  }),
};
const ctx = { waitUntil() {} };

// 1. Health endpoint
{
  const r = await worker.fetch(new Request("https://neodesk-updates.objectipy.workers.dev/health"), env, ctx);
  assert.equal(r.status, 200);
  const body = await r.json();
  assert.equal(body.service, "neodesk-updates");
  assert.equal(body.status, "ok");
}

// 2. Method restriction
{
  const r = await worker.fetch(new Request("https://neodesk-updates.objectipy.workers.dev/stable/x86_64/channel.json", { method: "PUT" }), env, ctx);
  assert.equal(r.status, 405);
  assert.equal(r.headers.get("allow"), "GET, HEAD");
}

// 3. Path traversal, unauthorized prefixes, & malformed percent-encoding rejection
for (const badPath of ["/stable/../etc/passwd", "/%2e%2e/secret", "/%E0%A4%A", "/stable/foo%5cbar"]) {
  const r = await worker.fetch(new Request("https://neodesk-updates.objectipy.workers.dev" + badPath), env, ctx);
  assert.equal(r.status, 400, `Expected 400 for ${badPath}, got ${r.status}`);
}

// 4. Mutable channel.json gets short edge cache & JSON content-type
{
  const r = await worker.fetch(new Request("https://neodesk-updates.objectipy.workers.dev/stable/x86_64/channel.json"), env, ctx);
  assert.equal(r.status, 200);
  assert.match(r.headers.get("cache-control"), /max-age=60/);
  assert.match(r.headers.get("content-type"), /application\/json/);
  assert.equal(r.headers.get("x-content-type-options"), "nosniff");
}

// 5. Immutable .pkg.tar.zst gets 1-year immutable cache
{
  const r = await worker.fetch(new Request("https://neodesk-updates.objectipy.workers.dev/stable/x86_64/neodesk-0.1.0-1-x86_64.pkg.tar.zst"), env, ctx);
  assert.equal(r.status, 200);
  assert.equal(r.headers.get("cache-control"), "public, max-age=31536000, immutable");
  assert.equal(r.headers.get("content-length"), "64");
}

// 6. HEAD request returns size without body
{
  const r = await worker.fetch(new Request("https://neodesk-updates.objectipy.workers.dev/stable/x86_64/neodesk.db", { method: "HEAD" }), env, ctx);
  assert.equal(r.status, 200);
  assert.equal(r.headers.get("content-length"), "10");
  assert.equal((await r.arrayBuffer()).byteLength, 0);
}

// 7. HTTP Range (resumable pacman download) returns 206 Partial Content
{
  const r = await worker.fetch(
    new Request("https://neodesk-updates.objectipy.workers.dev/stable/x86_64/neodesk-0.1.0-1-x86_64.pkg.tar.zst", {
      headers: { Range: "bytes=10-19" },
    }),
    env,
    ctx,
  );
  assert.equal(r.status, 206);
  assert.equal(r.headers.get("content-range"), "bytes 10-19/64");
  assert.equal(r.headers.get("content-length"), "10");
  const buf = new Uint8Array(await r.arrayBuffer());
  assert.deepEqual(Array.from(buf), [10, 11, 12, 13, 14, 15, 16, 17, 18, 19]);
}

// 8. Conditional If-None-Match returns 304 Not Modified
{
  const r = await worker.fetch(
    new Request("https://neodesk-updates.objectipy.workers.dev/stable/x86_64/channel.json", {
      headers: { "If-None-Match": '"v1-chan"' },
    }),
    env,
    ctx,
  );
  assert.equal(r.status, 304);
}

// 9. Missing object returns 404
{
  const r = await worker.fetch(new Request("https://neodesk-updates.objectipy.workers.dev/stable/x86_64/missing.pkg.tar.zst"), env, ctx);
  assert.equal(r.status, 404);
}

console.log("PASS: all 9 Cloudflare Worker update server verification tests succeeded!");
