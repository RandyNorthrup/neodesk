#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
"""Multipart uploader (>300 MiB) for Cloudflare R2 via an ephemeral authenticated Worker.

Wrangler's `r2 object put` enforces a 300 MiB single-request ceiling. For multi-gigabyte
NeoDesk OS ISOs when S3 API keys are absent, this utility deploys a short-lived Cloudflare
Worker bound to the target R2 bucket and protected by a fresh 256-bit Bearer token, streams
50 MiB multipart chunks over HTTPS, optionally copies versioned objects to canonical
`latest/` keys inside Cloudflare R2 (zero double upload), and deletes the ephemeral Worker
unconditionally on exit.
"""

from __future__ import annotations

import argparse
import hashlib
import http.client
import json
import logging
import os
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
from dataclasses import dataclass
from pathlib import Path

CHUNK_BYTES = 50 * 1024 * 1024  # 50 MiB (safely below 100 MiB Worker body limit)
WORKER_PREFIX = "neodesk-iso-mp"
HTTP_FATAL_CODES = frozenset({400, 403, 404})
HTTP_OK_MIN = 200
HTTP_OK_MAX = 300
SPEC_PARTS = 4
READY_POLL_ATTEMPTS = 12
LOG = logging.getLogger("neodesk.r2_multipart")

WORKER_JS = r"""
async function authOk(req, expected) {
  const header = req.headers.get("Authorization") || "";
  if (!header.startsWith("Bearer ")) return false;
  const enc = new TextEncoder();
  const a = enc.encode(header.slice(7));
  const b = enc.encode(expected);
  if (a.byteLength !== b.byteLength) return false;
  return crypto.subtle.timingSafeEqual(a, b);
}

export default {
  async fetch(request, env) {
    if (!(await authOk(request, env.UPLOAD_TOKEN))) {
      return new Response("Unauthorized", { status: 401 });
    }
    const url = new URL(request.url);
    const action = url.searchParams.get("action");
    const key = url.searchParams.get("key") || "";
    try {
      if (action === "ping" && request.method === "GET") {
        return Response.json({ ok: true });
      }
      if (action === "create" && request.method === "POST") {
        const ct = url.searchParams.get("contentType") || "application/octet-stream";
        const cc = url.searchParams.get("cacheControl") || "";
        const httpMetadata = { contentType: ct };
        if (cc) httpMetadata.cacheControl = cc;
        const mp = await env.BUCKET.createMultipartUpload(key, { httpMetadata });
        return Response.json({ uploadId: mp.uploadId, key: mp.key });
      }
      if (action === "upload" && request.method === "PUT") {
        const uploadId = url.searchParams.get("uploadId") || "";
        const partNumber = Number(url.searchParams.get("partNumber") || "0");
        const mp = env.BUCKET.resumeMultipartUpload(key, uploadId);
        const part = await mp.uploadPart(partNumber, request.body);
        return Response.json(part);
      }
      if (action === "copy-part" && request.method === "POST") {
        const uploadId = url.searchParams.get("uploadId") || "";
        const partNumber = Number(url.searchParams.get("partNumber") || "0");
        const srcKey = url.searchParams.get("srcKey") || "";
        const offset = Number(url.searchParams.get("offset") || "0");
        const length = Number(url.searchParams.get("length") || "0");
        const obj = await env.BUCKET.get(srcKey, { range: { offset, length } });
        if (!obj || !obj.body) return new Response("Source not found", { status: 404 });
        const mp = env.BUCKET.resumeMultipartUpload(key, uploadId);
        const part = await mp.uploadPart(partNumber, obj.body);
        return Response.json(part);
      }
      if (action === "complete" && request.method === "POST") {
        const uploadId = url.searchParams.get("uploadId") || "";
        const payload = await request.json();
        const mp = env.BUCKET.resumeMultipartUpload(key, uploadId);
        const obj = await mp.complete(payload.parts);
        return Response.json({ etag: obj.etag, size: obj.size });
      }
      if (action === "abort" && request.method === "POST") {
        const uploadId = url.searchParams.get("uploadId") || "";
        const mp = env.BUCKET.resumeMultipartUpload(key, uploadId);
        await mp.abort();
        return Response.json({ aborted: true });
      }
      if (action === "head" && request.method === "GET") {
        const obj = await env.BUCKET.head(key);
        if (!obj) return new Response("Not found", { status: 404 });
        return Response.json({ size: obj.size, etag: obj.etag });
      }
      return new Response("Unknown action", { status: 400 });
    } catch (err) {
      return new Response(String(err && err.message ? err.message : err), { status: 500 });
    }
  },
};
"""


class UploadError(RuntimeError):
    """Raised when deploying, uploading, or verifying an R2 multipart object fails."""


@dataclass(frozen=True)
class ObjectTarget:
    """Destination object key and HTTP metadata."""

    key: str
    content_type: str
    cache_control: str


@dataclass(frozen=True)
class WorkerClient:
    """Authenticated HTTPS client for the ephemeral R2 multipart Worker."""

    host: str
    token: str

    def call(
        self,
        method: str,
        params: dict[str, str | int],
        *,
        body: bytes | None = None,
        content_type: str | None = None,
    ) -> dict[str, object]:
        """Issue an authenticated HTTPS request with bounded exponential retries."""
        path = "/?" + urllib.parse.urlencode(params)
        headers = {"Authorization": f"Bearer {self.token}", "User-Agent": "neodesk-iso-uploader/1.0"}
        if content_type:
            headers["Content-Type"] = content_type
        last_err: Exception | None = None
        for attempt in range(1, 5):
            conn = http.client.HTTPSConnection(self.host, timeout=300)
            try:
                conn.request(method, path, body=body, headers=headers)
                resp = conn.getresponse()
                raw = resp.read()
                if HTTP_OK_MIN <= resp.status < HTTP_OK_MAX:
                    parsed: dict[str, object] = json.loads(raw.decode("utf-8"))
                    return parsed
                detail = raw.decode("utf-8", errors="replace")
                msg = f"HTTP {resp.status}: {detail}"
                if resp.status in HTTP_FATAL_CODES:
                    raise UploadError(msg)
                last_err = UploadError(msg)
            except (http.client.HTTPException, OSError, TimeoutError, json.JSONDecodeError) as exc:
                last_err = exc
            finally:
                conn.close()
            if attempt < 4:  # noqa: PLR2004
                wait = 2**attempt
                LOG.warning("retry %d/4 after %ds (%s)", attempt, wait, last_err)
                time.sleep(wait)
        err_msg = f"R2 multipart request failed after retries: {last_err}"
        raise UploadError(err_msg)

    def abort_quietly(self, key: str, upload_id: str) -> None:
        """Best-effort abort of an incomplete multipart upload."""
        try:
            self.call("POST", {"action": "abort", "key": key, "uploadId": upload_id})
        except (UploadError, OSError) as exc:
            LOG.warning("failed to abort multipart upload %s: %s", upload_id, exc)


def _npx_bin() -> str:
    found = shutil.which("npx")
    if not found:
        msg = "npx executable not found in PATH"
        raise UploadError(msg)
    return found


def _wrangler_env() -> dict[str, str]:
    env = os.environ.copy()
    env["WRANGLER_HIDE_BANNER"] = "true"
    return env


def _wait_for_worker_ready(client: WorkerClient) -> None:
    """Poll the authenticated ping endpoint until Worker route and secret finish propagating."""
    last_status = 0
    consecutive_ok = 0
    for attempt in range(1, READY_POLL_ATTEMPTS + 1):
        conn = http.client.HTTPSConnection(client.host, timeout=15)
        try:
            conn.request(
                "GET",
                "/?action=ping",
                headers={"Authorization": f"Bearer {client.token}", "User-Agent": "neodesk-iso-uploader/1.0"},
            )
            resp = conn.getresponse()
            resp.read()
            last_status = resp.status
            if HTTP_OK_MIN <= resp.status < HTTP_OK_MAX:
                consecutive_ok += 1
                if consecutive_ok >= 3:  # noqa: PLR2004
                    return
                time.sleep(1)
                continue
            consecutive_ok = 0
        except http.client.HTTPException, OSError, TimeoutError:
            last_status = 0
            consecutive_ok = 0
        finally:
            conn.close()
        if attempt < READY_POLL_ATTEMPTS:
            time.sleep(2)
    msg = f"ephemeral R2 worker did not become ready after {READY_POLL_ATTEMPTS} polls (last HTTP {last_status})"
    raise UploadError(msg)


def _deploy_worker(work_dir: Path, bucket: str, token: str) -> WorkerClient:
    npx = _npx_bin()
    worker_name = f"{WORKER_PREFIX}-{secrets.token_hex(4)}"
    (work_dir / "worker.mjs").write_text(WORKER_JS, encoding="utf-8")
    cfg = work_dir / "wrangler.toml"
    cfg.write_text(
        f'name = "{worker_name}"\n'
        'main = "worker.mjs"\n'
        'compatibility_date = "2026-01-01"\n'
        "workers_dev = true\n\n"
        "[[r2_buckets]]\n"
        'binding = "BUCKET"\n'
        f'bucket_name = "{bucket}"\n',
        encoding="utf-8",
    )
    res = subprocess.run(  # noqa: S603
        [npx, "--yes", "wrangler", "deploy", "--config", str(cfg)],
        env=_wrangler_env(),
        capture_output=True,
        text=True,
        check=True,
    )
    worker_url = ""
    for line in (res.stdout + "\n" + res.stderr).splitlines():
        for tok in line.split():
            if tok.startswith("https://") and ".workers.dev" in tok:
                worker_url = tok.rstrip("/")
                break
    parsed = urllib.parse.urlparse(worker_url)
    if parsed.scheme != "https" or not parsed.hostname:
        msg = f"could not determine deployed worker hostname from wrangler output: {res.stdout}"
        raise UploadError(msg)
    subprocess.run(  # noqa: S603
        [npx, "--yes", "wrangler", "secret", "put", "UPLOAD_TOKEN", "--config", str(cfg)],
        input=token + "\n",
        env=_wrangler_env(),
        text=True,
        capture_output=True,
        check=True,
    )
    client = WorkerClient(host=parsed.hostname, token=token)
    _wait_for_worker_ready(client)
    return client


def _delete_worker(work_dir: Path) -> bool:
    npx = _npx_bin()
    res = subprocess.run(  # noqa: S603
        [npx, "--yes", "wrangler", "delete", "--force", "--config", str(work_dir / "wrangler.toml")],
        env=_wrangler_env(),
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        LOG.error(
            "failed to delete ephemeral worker (rc=%d): %s %s", res.returncode, res.stdout.strip(), res.stderr.strip()
        )
        return False
    return True


def _upload_file(client: WorkerClient, src: Path, target: ObjectTarget) -> None:
    total = src.stat().st_size
    parts_count = max(1, (total + CHUNK_BYTES - 1) // CHUNK_BYTES)
    LOG.info("Multipart upload: %s (%.1f MiB, %d parts) -> %s", src.name, total / (1024**2), parts_count, target.key)
    created = client.call(
        "POST",
        {
            "action": "create",
            "key": target.key,
            "contentType": target.content_type,
            "cacheControl": target.cache_control,
        },
    )
    upload_id = str(created["uploadId"])
    uploaded_parts: list[dict[str, object]] = []
    sha = hashlib.sha256()
    try:
        with src.open("rb") as fh:
            for part_num in range(1, parts_count + 1):
                chunk = fh.read(CHUNK_BYTES)
                if not chunk:
                    break
                sha.update(chunk)
                t0 = time.monotonic()
                part = client.call(
                    "PUT",
                    {"action": "upload", "key": target.key, "uploadId": upload_id, "partNumber": part_num},
                    body=chunk,
                    content_type="application/octet-stream",
                )
                dt = max(0.01, time.monotonic() - t0)
                mbps = (len(chunk) / (1024 * 1024)) / dt
                uploaded_parts.append(part)
                LOG.info("  part %d/%d (%.1f MiB @ %.1f MiB/s)", part_num, parts_count, len(chunk) / (1024**2), mbps)
        done = client.call(
            "POST",
            {"action": "complete", "key": target.key, "uploadId": upload_id},
            body=json.dumps({"parts": uploaded_parts}).encode("utf-8"),
            content_type="application/json",
        )
    except Exception:
        client.abort_quietly(target.key, upload_id)
        raise
    remote_size = int(str(done["size"]))
    if remote_size != total:
        msg = f"size mismatch after complete: local={total}, remote={remote_size}"
        raise UploadError(msg)
    LOG.info("  completed %s (%d bytes, sha256=%s...)", target.key, remote_size, sha.hexdigest()[:16])


def _copy_server_side(client: WorkerClient, src_key: str, target: ObjectTarget) -> None:
    head = client.call("GET", {"action": "head", "key": src_key})
    total = int(str(head["size"]))
    parts_count = max(1, (total + CHUNK_BYTES - 1) // CHUNK_BYTES)
    LOG.info("Server-side R2 copy: %s -> %s (%.1f MiB, %d parts)", src_key, target.key, total / (1024**2), parts_count)
    created = client.call(
        "POST",
        {
            "action": "create",
            "key": target.key,
            "contentType": target.content_type,
            "cacheControl": target.cache_control,
        },
    )
    upload_id = str(created["uploadId"])
    uploaded_parts: list[dict[str, object]] = []
    try:
        offset = 0
        for part_num in range(1, parts_count + 1):
            length = min(CHUNK_BYTES, total - offset)
            part = client.call(
                "POST",
                {
                    "action": "copy-part",
                    "key": target.key,
                    "srcKey": src_key,
                    "uploadId": upload_id,
                    "partNumber": part_num,
                    "offset": offset,
                    "length": length,
                },
            )
            uploaded_parts.append(part)
            offset += length
        done = client.call(
            "POST",
            {"action": "complete", "key": target.key, "uploadId": upload_id},
            body=json.dumps({"parts": uploaded_parts}).encode("utf-8"),
            content_type="application/json",
        )
    except Exception:
        client.abort_quietly(target.key, upload_id)
        raise
    remote_size = int(str(done["size"]))
    if remote_size != total:
        msg = f"copy size mismatch: src={total}, dst={remote_size}"
        raise UploadError(msg)
    LOG.info("  server-side copy complete: %s (%d bytes)", target.key, total)


def _parse_spec(spec: str) -> tuple[str, ObjectTarget]:
    parts = spec.split(":", SPEC_PARTS - 1)
    if len(parts) != SPEC_PARTS:
        msg = f"invalid upload spec (expected 4 colon-separated fields): {spec}"
        raise UploadError(msg)
    return parts[0], ObjectTarget(key=parts[1], content_type=parts[2], cache_control=parts[3])


def main() -> int:
    """CLI entrypoint for ephemeral Cloudflare R2 multipart uploads and server-side copies."""
    logging.basicConfig(level=logging.INFO, format="==> %(message)s", stream=sys.stdout)
    ap = argparse.ArgumentParser(description="Multipart uploader for Cloudflare R2 (>300 MiB).")
    ap.add_argument("--bucket", required=True, help="Target Cloudflare R2 bucket name.")
    ap.add_argument("--put", action="append", default=[], help="local_path:key:content_type:cache_control")
    ap.add_argument("--copy", action="append", default=[], help="src_key:dst_key:content_type:cache_control")
    args = ap.parse_args()

    token = secrets.token_hex(32)
    work_dir = Path(tempfile.mkdtemp(prefix="neodesk-r2-mp-"))
    deleted_ok = True
    try:
        LOG.info("Deploying ephemeral authenticated R2 uploader for bucket '%s'...", args.bucket)
        client = _deploy_worker(work_dir, args.bucket, token)
        for spec in args.put:
            local_path, target = _parse_spec(spec)
            _upload_file(client, Path(local_path), target)
        for spec in args.copy:
            src_key, target = _parse_spec(spec)
            _copy_server_side(client, src_key, target)
    finally:
        LOG.info("Deleting ephemeral R2 uploader worker...")
        deleted_ok = _delete_worker(work_dir)
        shutil.rmtree(work_dir, ignore_errors=True)
    return 0 if deleted_ok else 1


if __name__ == "__main__":
    sys.exit(main())
