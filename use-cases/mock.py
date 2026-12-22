"""Dependency-free mock OpenAPI upstream and OIDC issuer for the Compose cases."""

import base64
import json
import os
import subprocess
import sys
import tempfile
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Lock
from urllib.parse import parse_qs, urlsplit

MODE = sys.argv[1]
ISSUER = os.environ.get("MOCK_ISSUER", "http://mock-idp:8080")
KEY_PATH = None
MODULUS = None
RETRIES = set()
RETRY_LOCK = Lock()

if MODE == "idp":
    KEY_DIR = tempfile.TemporaryDirectory()
    KEY_PATH = str(Path(KEY_DIR.name) / "mock.pem")
    subprocess.run(
        ["openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out", KEY_PATH],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True,
    )
    modulus = subprocess.check_output(["openssl", "rsa", "-in", KEY_PATH, "-noout", "-modulus"])
    MODULUS = bytes.fromhex(modulus.decode().split("=", 1)[1].strip())


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=")


def encode(data):
    return b64(json.dumps(data, separators=(",", ":")).encode())


def token(audience, scope):
    now = int(time.time())
    header = encode({"alg": "RS256", "kid": "mock-rsa", "typ": "JWT"})
    claims = encode({"iss": ISSUER, "aud": audience, "sub": "compose-verifier",
                     "scope": scope, "iat": now, "exp": now + 600})
    signing = header + b"." + claims
    signature = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", KEY_PATH], input=signing)
    return (signing + b"." + b64(signature)).decode()


def mock_claims(authorization):
    try:
        claims = authorization.removeprefix("Bearer ").split(".")[1]
        return json.loads(base64.urlsafe_b64decode(claims + "=" * (-len(claims) % 4)))
    except (ValueError, IndexError):
        return {}


class Handler(BaseHTTPRequestHandler):
    def reply(self, status, value, headers=None):
        data = json.dumps(value, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        request = urlsplit(self.path)
        path = request.path
        if path == "/healthz":
            return self.reply(200, {"status": "ok"})
        if MODE == "idp":
            if path == "/.well-known/openid-configuration":
                return self.reply(200, {"issuer": ISSUER, "jwks_uri": ISSUER + "/jwks", "token_endpoint": ISSUER + "/token"})
            if path == "/jwks":
                return self.reply(200, {"keys": [{"kty": "RSA", "alg": "RS256", "use": "sig", "kid": "mock-rsa",
                                                  "n": b64(MODULUS).decode(), "e": "AQAB"}]})
            return self.reply(404, {})
        if path.startswith("/api/"):
            claims = mock_claims(self.headers.get("Authorization", ""))
            if claims.get("aud") != "sonarqube":
                return self.reply(401, {"error": "expected SonarQube upstream credentials"})
        query = parse_qs(request.query)
        if path == "/api/issues/search":
            project = query.get("project", ["demo"])[0]
            if project.startswith("retry-"):
                with RETRY_LOCK:
                    first_attempt = project not in RETRIES
                    RETRIES.add(project)
                if first_attempt:
                    return self.reply(503, {"error": "fixture retry"}, {"Retry-After": "0"})
            return self.reply(200, {"project": project, "issues": [{"key": "A", "severity": "MAJOR"}, {"key": "B", "severity": "MINOR"}]})
        if path.startswith("/api/sources/"):
            key = path.rsplit("/", 1)[1]
            return self.reply(200, {"key": key, "snippet": "line-" + key})
        if path == "/ping":
            return self.reply(200, {"pong": True, "query": query})
        return self.reply(404, {"error": "unknown fixture path"})

    def do_POST(self):
        if MODE != "idp" or self.path != "/token":
            return self.reply(404, {})
        fields = parse_qs(self.rfile.read(int(self.headers.get("Content-Length", "0"))).decode())
        if self.headers.get("Authorization") == "Basic c29uYXI6Zml4dHVyZQ==":
            audience, scope = "sonarqube", "sonar.read"
        elif fields.get("client_id") == ["verifier"]:
            audience = fields.get("audience", ["mcp-broker"])[0]
            scope = fields.get("scope", ["broker.manage"])[0]
        else:
            return self.reply(401, {"error": "invalid_client"})
        return self.reply(200, {"access_token": token(audience, scope), "token_type": "Bearer", "expires_in": 600})


ThreadingHTTPServer(("0.0.0.0", int(os.environ.get("MOCK_PORT", "8080"))), Handler).serve_forever()
