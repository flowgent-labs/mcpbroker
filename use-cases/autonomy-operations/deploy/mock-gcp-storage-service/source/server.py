"""Cloud Storage JSON API fixture for test artifact upload and object reads."""

from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import re
from threading import Lock
from urllib.parse import parse_qs, unquote, urlsplit


class StorageService(BaseHTTPRequestHandler):
    objects = {}
    lock = Lock()

    def reply(self, status, value, mime="application/json", headers=None):
        data = json.dumps(value).encode() if mime == "application/json" else value
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        for key, val in (headers or {}).items():
            self.send_header(key, val)
        self.end_headers()
        self.wfile.write(data)

    def error(self, status, message):
        self.reply(status, {"error": {"code": status, "message": message,
                                     "errors": [{"domain": "global", "reason": "notFound" if status == 404 else "invalid", "message": message}]}})

    def do_POST(self):
        parsed = urlsplit(self.path)
        match = re.fullmatch(r"/upload/storage/v1/b/([^/]+)/o", parsed.path)
        args = parse_qs(parsed.query)
        if not match or args.get("uploadType") != ["media"] or len(args.get("name", [])) != 1:
            self.error(400, "Expected media upload with a name")
            return
        size = int(self.headers.get("Content-Length", "0"))
        if not 0 <= size <= 16 * 1024 * 1024:
            self.error(413, "Object exceeds fixture capacity")
            return
        bucket, name = unquote(match[1]), args["name"][0]
        metadata = {"kind": "storage#object", "bucket": bucket, "name": name, "size": str(size),
                    "generation": "1", "metageneration": "1", "contentType": self.headers.get_content_type(),
                    "updated": datetime.now(timezone.utc).isoformat()}
        with self.lock:
            self.objects[bucket, name] = (metadata, self.rfile.read(size))
        self.reply(200, metadata)

    def do_GET(self):
        parsed = urlsplit(self.path)
        if parsed.path == "/healthz":
            self.reply(200, {"status": "ok"})
            return
        match = re.fullmatch(r"/storage/v1/b/([^/]+)/o/(.+)", parsed.path)
        with self.lock:
            stored = self.objects.get((unquote(match[1]), unquote(match[2]))) if match else None
        if stored is None:
            self.error(404, "Object not found")
            return
        metadata, data = stored
        if parse_qs(parsed.query).get("alt") != ["media"]:
            self.reply(200, metadata)
            return
        bounds = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        if bounds:
            start, end = int(bounds[1]), min(int(bounds[2] or len(data) - 1), len(data) - 1)
            if start > end:
                self.error(416, "Requested range is not satisfiable")
                return
            self.reply(206, data[start:end + 1], "application/octet-stream",
                       {"Content-Range": f"bytes {start}-{end}/{len(data)}"})
            return
        self.reply(200, data, "application/octet-stream")


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), StorageService).serve_forever()
