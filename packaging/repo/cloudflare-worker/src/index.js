// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
//
// NeoDesk OS Cloudflare Worker Update Server (R2-backed, zero egress fees).
// Serves the signed [neodesk] Arch/pacman repository and channel.json metadata
// over a free *.workers.dev endpoint (or optional custom domain) with global
// Cloudflare edge caching, HTTP Range requests, ETag revalidation, and clean
// cache-control rules so mutable repo databases always stay fresh while
// immutable versioned .pkg.tar.zst archives cache aggressively at the edge.

const ALLOWED_METHODS = new Set(["GET", "HEAD"]);
const IMMUTABLE_EXTS = [".pkg.tar.zst", ".pkg.tar.zst.sig", ".pkg.tar.xz", ".iso", ".iso.sha256"];
const MUTABLE_NAMES = [
  "neodesk.db",
  "neodesk.db.sig",
  "neodesk.db.tar.zst",
  "neodesk.db.tar.zst.sig",
  "neodesk.files",
  "neodesk.files.sig",
  "neodesk.files.tar.zst",
  "neodesk.files.tar.zst.sig",
  "channel.json",
  "SHA512SUMS",
  "SHA512SUMS.asc",
  "SHA512SUMS.mldsa87.sig",
];

const ALLOWED_PREFIXES = ["stable/", "testing/", "iso/", "keys/"];

function sanitizeKey(pathname) {
  let decoded;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return null;
  }
  const key = decoded.replace(/^\/+/, "");
  if (!key || key.includes("..") || key.includes("\\") || key.includes("\0")) {
    return null;
  }
  if (!ALLOWED_PREFIXES.some((prefix) => key.startsWith(prefix))) {
    return null;
  }
  return key;
}

function cacheControlFor(key) {
  const base = key.split("/").pop() || "";
  if (MUTABLE_NAMES.includes(base)) {
    return "public, max-age=60, s-maxage=60, stale-while-revalidate=30";
  }
  if (IMMUTABLE_EXTS.some((ext) => base.endsWith(ext))) {
    return "public, max-age=31536000, immutable";
  }
  return "public, max-age=300";
}

function contentTypeFor(key) {
  if (key.endsWith(".json")) return "application/json; charset=utf-8";
  if (key.endsWith(".sig") || key.endsWith(".asc")) return "application/pgp-signature";
  if (key.endsWith(".zst")) return "application/zstd";
  if (key.endsWith(".gz")) return "application/gzip";
  if (key.endsWith("SHA512SUMS") || key.endsWith(".txt")) return "text/plain; charset=utf-8";
  return "application/octet-stream";
}

export default {
  async fetch(request, env, ctx) {
    if (!ALLOWED_METHODS.has(request.method)) {
      return new Response("Method Not Allowed", {
        status: 405,
        headers: { Allow: "GET, HEAD" },
      });
    }

    const url = new URL(request.url);
    if (url.pathname === "/" || url.pathname === "/health") {
      return new Response(
        JSON.stringify({ service: "neodesk-updates", status: "ok" }),
        { status: 200, headers: { "Content-Type": "application/json", "Cache-Control": "no-store" } }
      );
    }

    const key = sanitizeKey(url.pathname);
    if (!key) {
      return new Response("Bad Request", { status: 400 });
    }

    const rangeHeader = request.headers.get("range");
    const isCacheable = request.method === "GET" && !rangeHeader;
    const cache = typeof caches !== "undefined" && caches?.default ? caches.default : null;
    const cacheKey = new Request(url.toString(), { method: "GET" });

    if (isCacheable && cache) {
      const cached = await cache.match(cacheKey);
      if (cached) return cached;
    }

    const opts = { onlyIf: request.headers };
    if (rangeHeader) {
      opts.range = request.headers;
    }

    const object = request.method === "HEAD"
      ? await env.REPO_BUCKET.head(key)
      : await env.REPO_BUCKET.get(key, opts);

    if (object === null) {
      return new Response("Not Found", { status: 404 });
    }

    const headers = new Headers();
    object.writeHttpMetadata(headers);
    headers.set("etag", object.httpEtag);
    headers.set("Accept-Ranges", "bytes");
    headers.set("Cache-Control", cacheControlFor(key));
    if (!headers.has("Content-Type")) {
      headers.set("Content-Type", contentTypeFor(key));
    }
    headers.set("X-Content-Type-Options", "nosniff");

    if (request.method === "HEAD") {
      headers.set("Content-Length", String(object.size));
      return new Response(null, { status: 200, headers });
    }

    // Conditional 304 Not Modified when R2 returned metadata without body.
    if (!("body" in object) || object.body === null) {
      return new Response(null, { status: 304, headers });
    }

    let status = 200;
    if (object.range) {
      const offset = object.range.offset ?? 0;
      const length = object.range.length ?? (object.size - offset);
      const end = offset + length - 1;
      headers.set("Content-Range", `bytes ${offset}-${end}/${object.size}`);
      headers.set("Content-Length", String(length));
      status = 206;
    } else {
      headers.set("Content-Length", String(object.size));
    }

    const response = new Response(object.body, { status, headers });
    if (isCacheable && cache && status === 200) {
      ctx.waitUntil(cache.put(cacheKey, response.clone()));
    }
    return response;
  },
};
