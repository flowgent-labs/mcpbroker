"""Cloud Logging entries.list fixture backed by the failed job's captured logs."""

from datetime import datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import re
from threading import Lock


class LoggingService(BaseHTTPRequestHandler):
    entries = []
    lock = Lock()
    severities = ("DEFAULT", "DEBUG", "INFO", "NOTICE", "WARNING", "ERROR", "CRITICAL", "ALERT", "EMERGENCY")

    def respond(self, status, value):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        self.respond(200, {"status": "ok"}) if self.path == "/healthz" else self.respond(404, {})

    def do_POST(self):
        try:
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path == "/fixture/entries":
                entry = body["entry"]
                datetime.fromisoformat(entry["timestamp"].replace("Z", "+00:00"))
                with self.lock:
                    self.entries.append(entry)
                self.respond(201, entry)
                return
            if self.path != "/v2/entries:list":
                self.respond(404, {"error": {"code": 404, "status": "NOT_FOUND", "message": "Unknown endpoint"}})
                return
            resources = body.get("resourceNames") or ["projects/" + value for value in body.get("projectIds", ())]
            if not resources or body.get("orderBy", "timestamp asc") not in ("timestamp asc", "timestamp desc"):
                raise ValueError("resourceNames and a supported timestamp order are required")
            offset = int(body.get("pageToken", "0"))
            limit = body.get("pageSize") or 50
            if not 0 <= offset or not isinstance(limit, int) or limit < 1:
                raise ValueError("Invalid pageSize or pageToken")
            expression = body.get("filter", "")
            with self.lock:
                rows = [entry for entry in self.entries if any(entry["logName"].startswith(name + "/logs/") for name in resources)]
            for field, value in re.findall(r'resource\.labels\.(namespace_name|pod_name)\s*=\s*"([^"]+)"', expression):
                rows = [entry for entry in rows if entry["resource"]["labels"].get(field) == value]
            keywords = re.findall(r'(?:^|\sAND\s)("(?:[^"\\]|\\.)*")(?=\sAND\s|$)', expression)
            for keyword in keywords:
                needle = json.loads(keyword).casefold()
                rows = [entry for entry in rows if needle in json.dumps(entry, ensure_ascii=False).casefold()]
            if minimum := re.search(r"severity\s*>=\s*([A-Z]+)", expression):
                accepted = self.severities[self.severities.index(minimum[1]):]
                rows = [entry for entry in rows if entry.get("severity", "DEFAULT") in accepted]
            rows.sort(key=lambda item: (item["timestamp"], item["insertId"]), reverse=body.get("orderBy") == "timestamp desc")
            reply = {"entries": rows[offset:offset + limit]}
            if offset + limit < len(rows):
                reply["nextPageToken"] = str(offset + limit)
            self.respond(200, reply)
        except (TypeError, ValueError, KeyError) as error:
            self.respond(400, {"error": {"code": 400, "status": "INVALID_ARGUMENT", "message": str(error)}})


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), LoggingService).serve_forever()
