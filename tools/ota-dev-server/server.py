#!/usr/bin/env python3
"""
File:        tools/ota-dev-server/server.py
Author:      Carlos Daniel Perdomo Vela
Date:        2026-12-18
Version:     0.1.0
Description: Temporary LAN HTTP/1.1 artifact server for RP2350 Secure OTA
             Phase 5B-5F development and fault-injection testing.
Notes:       Uses Python 3 stdlib only. Always advertises explicit Content-Length
             with Connection: close and supports deterministic truncation faults.
"""

from __future__ import annotations

import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import time
from typing import Any


class OtaFeedConfig:
    """Runtime configuration and fault-injection knobs for the LAN OTA server."""

    def __init__(
        self,
        feed_dir: Path,
        truncate_after: int | None,
        status_override: int | None,
        throttle_kbps: float | None,
    ) -> None:
        self.feed_dir = feed_dir.resolve()
        self.truncate_after = truncate_after
        self.status_override = status_override
        self.throttle_kbps = throttle_kbps


class OtaFeedHandler(BaseHTTPRequestHandler):
    """Serves static manifest and signed .ota.bin payloads over HTTP/1.1."""

    protocol_version = "HTTP/1.1"
    server_version = "rp2350-ota-dev/0.1"

    def log_message(self, format: str, *args: Any) -> None:
        ts = time.strftime("%H:%M:%S")
        msg = format % args
        print(f"[{ts}] [ota-server] {self.client_address[0]} {msg}", flush=True)

    @property
    def cfg(self) -> OtaFeedConfig:
        return self.server.ota_cfg  # type: ignore[attr-defined]

    def do_GET(self) -> None:
        req_path = self.path.split("?", 1)[0].lstrip("/")
        if not req_path or req_path == "/":
            self._send_text(200, "rp2350-ota-dev-server ready\n")
            return

        if self.cfg.status_override is not None:
            self._send_text(self.cfg.status_override, f"Forced status {self.cfg.status_override}\n")
            return

        target = (self.cfg.feed_dir / req_path).resolve()
        if not target.is_relative_to(self.cfg.feed_dir) or not target.is_file():
            self._send_text(404, "Not found\n")
            return

        data = target.read_bytes()
        content_type = (
            "application/json" if target.suffix == ".json" else "application/octet-stream"
        )

        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()

        is_binary = target.suffix == ".bin"
        limit = (
            self.cfg.truncate_after
            if (is_binary and self.cfg.truncate_after is not None)
            else len(data)
        )
        to_send = memoryview(data)[: min(limit, len(data))]

        chunk_size = 1024
        sent = 0
        try:
            for offset in range(0, len(to_send), chunk_size):
                piece = to_send[offset : offset + chunk_size]
                self.wfile.write(piece)
                self.wfile.flush()
                sent += len(piece)
                if self.cfg.throttle_kbps and self.cfg.throttle_kbps > 0:
                    time.sleep(len(piece) / (self.cfg.throttle_kbps * 1024.0))
        except BrokenPipeError:
            self.log_message("client closed early after %d bytes of %s", sent, req_path)
            return

        if sent < len(data):
            self.log_message(
                "FAULT-INJECTED truncated stream for %s (%d/%d bytes sent)",
                req_path,
                sent,
                len(data),
            )
            # Abrupt close on handler return leaves socket short of Content-Length.
            self.close_connection = True
        else:
            self.log_message("Served %s (%d bytes)", req_path, sent)

    def _send_text(self, code: int, body: str) -> None:
        raw = body.encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(raw)


def build_manifest(
    feed_dir: Path,
    version: str,
    security_version: int,
    slot_a: str | None,
    slot_b: str | None,
) -> Path:
    """Writes manifest.json inside feed_dir from staged signed .ota.bin files."""
    artifacts: dict[str, dict[str, Any]] = {}
    for slot_key, filename in (("slot_a", slot_a), ("slot_b", slot_b)):
        if not filename:
            continue
        artifact_path = feed_dir / filename
        raw = artifact_path.read_bytes()
        artifacts[slot_key] = {
            "file": filename,
            "size": len(raw),
            "sha256": hashlib.sha256(raw).hexdigest(),
        }

    manifest = {
        "manifest_version": 1,
        "channel": "local-dev",
        "target_id": "rp2350",
        "version": version,
        "security_version": security_version,
        "artifacts": artifacts,
    }
    out = feed_dir / "manifest.json"
    out.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    return out


def main() -> None:
    parser = argparse.ArgumentParser(description="RP2350 OTA LAN development HTTP server")
    parser.add_argument("--dir", type=Path, default=Path("target/ota-feed"))
    parser.add_argument("--host", default="0.0.0.0")
    parser.add_argument("--port", type=int, default=8080)
    parser.add_argument("--truncate-after", type=int, default=None)
    parser.add_argument("--status-override", type=int, default=None)
    parser.add_argument("--throttle-kbps", type=float, default=None)
    parser.add_argument("--write-manifest", action="store_true")
    parser.add_argument("--version", default="0.2.0")
    parser.add_argument("--sec-ver", type=int, default=1)
    parser.add_argument("--slot-a", default=None)
    parser.add_argument("--slot-b", default=None)
    args = parser.parse_args()

    args.dir.mkdir(parents=True, exist_ok=True)
    if args.write_manifest:
        manifest_path = build_manifest(
            args.dir, args.version, args.sec_ver, args.slot_a, args.slot_b
        )
        print(f"Wrote {manifest_path}", flush=True)

    cfg = OtaFeedConfig(
        feed_dir=args.dir,
        truncate_after=args.truncate_after,
        status_override=args.status_override,
        throttle_kbps=args.throttle_kbps,
    )
    ThreadingHTTPServer.allow_reuse_address = True
    with ThreadingHTTPServer((args.host, args.port), OtaFeedHandler) as httpd:
        httpd.ota_cfg = cfg  # type: ignore[attr-defined]
        print(
            f"Serving {cfg.feed_dir} on http://{args.host}:{args.port} "
            f"(truncate_after={cfg.truncate_after}, status_override={cfg.status_override})",
            flush=True,
        )
        httpd.serve_forever()


if __name__ == "__main__":
    main()
