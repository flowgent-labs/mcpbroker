"""BigQuery v2 REST fixture for the Broker's query and job-result paths."""

import argparse
from base64 import urlsafe_b64decode, urlsafe_b64encode
from collections import OrderedDict
from dataclasses import dataclass
import hashlib
from hmac import compare_digest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
from threading import Lock
from urllib.parse import parse_qs, unquote, urlsplit
from uuid import uuid4

from fixture_data import QueryError, QueryFixture, Result


API = re.compile(r"/bigquery/v2/projects/([^/]+)/(queries(?:/([^/]+))?|jobs/([^/]+))")
MODE = ("JOB_CREATION_MODE_UNSPECIFIED", "JOB_CREATION_REQUIRED", "JOB_CREATION_OPTIONAL")
STATUSES = {400: "INVALID_ARGUMENT", 401: "UNAUTHENTICATED", 404: "NOT_FOUND", 405: "UNIMPLEMENTED"}


class ApiError(ValueError):
    def __init__(self, code, reason, message):
        super().__init__(message)
        self.code = code
        self.reason = reason

    def body(self):
        return {"error": {
            "code": self.code, "message": str(self), "status": STATUSES[self.code],
            "errors": [{"message": str(self), "domain": "global", "reason": self.reason}],
        }}


@dataclass
class Job:
    project: str
    location: str
    sql: str
    result: Result
    complete: bool
    job_id: str
    query_id: str

    @property
    def reference(self):
        return {"projectId": self.project, "location": self.location, "jobId": self.job_id}


class BigQuery:
    def __init__(self, pending=False, token=""):
        self.pending = pending
        self.token = token
        self.jobs = OrderedDict()
        self.lock = Lock()

    def query(self, project, request):
        self._validate_request(request)
        try:
            result = QueryFixture.evaluate(request, project)
        except QueryError as error:
            status = 404 if error.reason == "notFound" else 400
            raise ApiError(status, error.reason, str(error)) from error

        location = request.get("location", "US")
        if request.get("dryRun", False):
            return {"kind": "bigquery#queryResponse", "jobComplete": True, "totalBytesProcessed": "0",
                    "location": location, "queryId": uuid4().hex}

        size = request.get("maxResults", 32)
        optional = request.get("jobCreationMode") == "JOB_CREATION_OPTIONAL"
        complete = not self.pending and request.get("timeoutMs") != 0
        needs_job = not optional or not complete or len(result.rows) > size
        job = Job(project, location, request["query"], result, complete, uuid4().hex, uuid4().hex)
        if needs_job:
            with self.lock:
                self.jobs[(project, job.job_id)] = job
                if len(self.jobs) > 256:
                    self.jobs.popitem(last=False)
        body = self._page(job, "bigquery#queryResponse", 0, size, needs_job)
        body.update({"queryId": job.query_id, "location": location})
        return body

    def _job(self, project, job_id, location):
        job = self.jobs.get((project, job_id))
        if job is None or (location and job.location.lower() != location.lower()):
            address = f"{project}:{location}.{job_id}" if location else f"{project}:{job_id}"
            raise ApiError(404, "notFound", f"Not found: Job {address}")
        return job

    def query_results(self, project, job_id, params):
        location = self._one(params, "location")
        offset = self._query_uint(params, "startIndex", 0, (1 << 64) - 1)
        size = self._query_uint(params, "maxResults", 32)
        wait_ms = self._query_uint(params, "timeoutMs", 10000)
        token = self._one(params, "pageToken")
        if token:
            offset = self._decode_token(token, job_id)
        with self.lock:
            job = self._job(project, job_id, location)
            if wait_ms > 0:
                job.complete = True
            body = self._page(job, "bigquery#getQueryResultsResponse", offset, size, True)
        body["etag"] = hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest()
        return body

    def job(self, project, job_id, params):
        with self.lock:
            job = self._job(project, job_id, self._one(params, "location"))
            state = "DONE" if job.complete else "RUNNING"
            return {"kind": "bigquery#job", "id": f"{project}:{job.location}.{job_id}",
                    "jobReference": job.reference, "status": {"state": state},
                    "configuration": {"jobType": "QUERY", "query": {"query": job.sql, "useLegacySql": False}}}

    def _page(self, job, kind, start, size, include_reference):
        body = {"kind": kind, "jobComplete": job.complete}
        if include_reference:
            body["jobReference"] = job.reference
        if not job.complete:
            return body
        count = len(job.result.rows)
        stop = min(start + size, count)
        body.update({"schema": {"fields": job.result.fields}, "totalRows": str(count),
                     "totalBytesProcessed": "0", "cacheHit": False})
        if start < stop:
            body["rows"] = job.result.table_rows(start, stop)
        if 0 < size and stop < count:
            body["pageToken"] = self._encode_token(job.job_id, stop)
        return body

    @staticmethod
    def _encode_token(job_id, start):
        return urlsafe_b64encode(f"{job_id}:{start}".encode()).decode().rstrip("=")


    @staticmethod
    def _decode_token(token, job_id):
        try:
            value = urlsafe_b64decode(token + "=" * (-len(token) % 4)).decode()
            key, position = value.rsplit(":", 1)
            if key == job_id and position.isascii() and position.isdecimal():
                return int(position)
        except (ValueError, UnicodeError):
            pass
        raise ApiError(400, "invalid", "Invalid page token")


    @staticmethod
    def _one(params, name):
        values = params.get(name, [])
        if len(values) > 1:
            raise ApiError(400, "invalid", f"Invalid value for {name}")
        return values[0] if values else None


    @classmethod
    def _query_uint(cls, params, name, default, maximum=(1 << 32) - 1):
        value = cls._one(params, name)
        if value is None:
            return default
        if not value.isascii() or not value.isdecimal() or len(value) > 20 or int(value) > maximum:
            raise ApiError(400, "invalid", f"Invalid value for {name}")
        return int(value)


    @staticmethod
    def _validate_request(request):
        if not isinstance(request, dict) or not isinstance(request.get("query"), str) or not request["query"].strip():
            raise ApiError(400, "invalid", "Required parameter is missing: query")
        for name in ("maxResults", "timeoutMs"):
            if name in request and (type(request[name]) is not int or not 0 <= request[name] < (1 << 32)):
                raise ApiError(400, "invalid", f"Invalid value for {name}")
        for name in ("dryRun", "useLegacySql", "useQueryCache"):
            if name in request and type(request[name]) is not bool:
                raise ApiError(400, "invalid", f"Invalid value for {name}")
        if request.get("useLegacySql", False):
            raise ApiError(400, "invalidQuery", "Use GoogleSQL with useLegacySql set to false")
        mode = request.get("jobCreationMode", "JOB_CREATION_MODE_UNSPECIFIED")
        if type(mode) is int and 0 <= mode < len(MODE):
            request["jobCreationMode"] = MODE[mode]
        elif not isinstance(mode, str) or mode not in MODE:
            raise ApiError(400, "invalid", "Invalid value for jobCreationMode")
        if not isinstance(request.get("location", "US"), str) or not request.get("location", "US"):
            raise ApiError(400, "invalid", "Invalid value for location")
        if "defaultDataset" in request and not isinstance(request["defaultDataset"], dict):
            raise ApiError(400, "invalid", "Invalid value for defaultDataset")
        if "queryParameters" in request:
            values = request["queryParameters"]
            if not isinstance(values, list) or any(not isinstance(item, dict)
                    or not isinstance(item.get("parameterType"), dict)
                    or not isinstance(item.get("parameterValue"), dict)
                    or ("name" in item and not isinstance(item["name"], str)) for item in values):
                raise ApiError(400, "invalid", "Invalid value for queryParameters")


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self._handle()

    def do_POST(self):
        self._handle()

    def _handle(self):
        target = urlsplit(self.path)
        if target.path == "/healthz" and self.command == "GET":
            return self._send(200, {"status": "ok"})
        try:
            route = API.fullmatch(target.path)
            if not route:
                raise ApiError(404, "notFound", "Not Found")
            if self.server.api.token and not compare_digest(
                self.headers.get("Authorization", "").encode(),
                f"Bearer {self.server.api.token}".encode(),
            ):
                raise ApiError(401, "required", "Request had invalid authentication credentials.")
            project, resource, query_job, metadata_job = (unquote(value) if value else value for value in route.groups())
            params = parse_qs(target.query, keep_blank_values=True)
            if self.command == "POST" and resource == "queries":
                body = self.server.api.query(project, self._json())
            elif self.command == "GET" and query_job:
                body = self.server.api.query_results(project, query_job, params)
            elif self.command == "GET" and metadata_job:
                body = self.server.api.job(project, metadata_job, params)
            else:
                raise ApiError(405, "methodNotAllowed", "Method Not Allowed")
        except ApiError as error:
            return self._send(error.code, error.body())
        self._send(200, body)

    def _json(self):
        try:
            size = int(self.headers.get("Content-Length", "0"))
            if not 0 < size <= 131072:
                raise ValueError("invalid size")
            return json.loads(self.rfile.read(size))
        except (ValueError, UnicodeError) as error:
            raise ApiError(400, "invalid", "Invalid JSON payload received") from error

    def _send(self, status, value):
        content = json.dumps(value, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=UTF-8")
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    @classmethod
    def main(cls):
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("--bind", default="0.0.0.0")
        parser.add_argument("--port", type=int, default=8080)
        parser.add_argument("--ready-file", type=Path)
        args = parser.parse_args()
        with ThreadingHTTPServer((args.bind, args.port), cls) as server:
            server.api = BigQuery(
                pending=os.getenv("MOCK_BIGQUERY_PENDING") == "true",
                token=os.getenv("MOCK_BIGQUERY_TOKEN", ""),
            )
            if args.ready_file:
                args.ready_file.write_text(str(server.server_port))
            server.serve_forever()


if __name__ == "__main__":
    Handler.main()
