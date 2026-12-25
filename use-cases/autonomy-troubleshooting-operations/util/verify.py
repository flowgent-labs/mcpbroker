"""Shared HTTP and MCP helpers for use-case verifiers."""

import json
import time
import urllib.error
import urllib.parse
import urllib.request
from uuid import uuid4


def http(url, payload=None, *, method=None, token=None, expected=200, timeout=35):
    headers = {"Accept": "application/json, text/event-stream"}
    if token:
        headers["Authorization"] = "Bearer " + token
    if isinstance(payload, dict):
        payload = json.dumps(payload).encode()
        headers["Content-Type"] = "application/json"
    elif payload is not None:
        headers["Content-Type"] = "application/x-www-form-urlencoded"
    request = urllib.request.Request(url, data=payload, headers=headers, method=method)
    try:
        response = urllib.request.urlopen(request, timeout=timeout)
    except urllib.error.HTTPError as error:
        response = error
    with response:
        body = response.read()
        assert response.status == expected, (url, response.status, expected, body.decode(errors="replace"))
        if not body:
            return None
        try:
            return json.loads(body)
        except json.JSONDecodeError:
            return body.decode()


def wait(url, seconds=90):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            http(url, timeout=min(5, max(0.1, deadline - time.monotonic())))
            return
        except (OSError, AssertionError):
            time.sleep(0.25)
    raise TimeoutError(url)


def access_token(idp, client="verifier", scope="broker.manage"):
    discovery = http(idp + "/.well-known/openid-configuration")
    fields = {"grant_type": "client_credentials", "client_id": client, "client_secret": "fixture", "scope": scope}
    return http(discovery["token_endpoint"], urllib.parse.urlencode(fields).encode())["access_token"]


def rpc(url, method, params=None, *, token=None, request_id=None, expected=200):
    request_id = str(uuid4()) if request_id is None else request_id
    response = http(url, {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params or {}}, token=token, expected=expected)
    assert response["id"] == request_id, response
    return response


def call(url, name, arguments=None):
    response = rpc(url, "tools/call", {"name": name, "arguments": arguments or {}})
    assert "error" not in response and not response["result"].get("isError"), response
    text = response["result"]["content"][0]["text"]
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        return text


def command(url, name, args, *, backend="command-exec", output=None, stdin_base64=None):
    arguments = {"shell": "bash", "command": name, "args": args, "output": output}
    if stdin_base64 is not None:
        arguments["stdin_base64"] = stdin_base64
    return rpc(url, "tools/call", {"name": f"{backend}__{name}", "arguments": arguments})


def protocol(context):
    wait(context.broker.removesuffix("/mcp") + "/healthz")
    reply = rpc(context.broker, "initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "fixture", "version": "1"}})
    result = reply["result"]
    assert result["protocolVersion"] == "2025-11-25" and "tools" in result["capabilities"], reply
    http(context.broker, {"jsonrpc": "2.0", "method": "notifications/initialized"}, expected=202)
    assert rpc(context.broker, "tools/list")["result"]["tools"]


def management_oidc(context):
    wait(context.idp + "/.well-known/openid-configuration")
    wait(context.api.removesuffix("/api") + "/healthz")
    http(context.api + "/servers", expected=401)
    http(context.api + "/servers", token=access_token(context.idp, client="wrong-audience-verifier"), expected=401)
    http(context.api + "/servers", token=access_token(context.idp, scope="read"), expected=403)
    assert isinstance(http(context.api + "/servers", token=access_token(context.idp)), list)


def forwarding(context):
    wait(context.relay.rstrip("/") + "/healthz")
    namespace = context.server
    response = rpc(context.relay, "tools/list")
    assert any(tool["name"].startswith(f"{namespace}__") for tool in response["result"]["tools"]), response
    response = rpc(context.relay, "tools/call", {"name": f"{namespace}__unknown"})
    assert response["error"]["code"] == -32602, response
    response = rpc(context.relay, "tools/call", {"name": "unknown"})
    assert response["error"]["message"] == "expected a namespaced tool name", response
    response = rpc(context.relay, "tools/call", {"name": "not-configured__unknown"})
    assert response["error"]["message"] == "unknown backend namespace", response
