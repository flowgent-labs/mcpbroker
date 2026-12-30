"""Terminate and document CONNECT transport security in isolated E2E pods."""

import asyncio
from functools import partial
import json
import os
import signal
import ssl


class ConnectForwarder:
    @staticmethod
    async def forward(source, destination):
        while data := await source.read(65536):
            destination.write(data)
            await destination.drain()

    @classmethod
    async def connection(cls, client, reply):
        upstream = None
        try:
            request = await client.readline()
            if not request:
                return
            tls = reply.get_extra_info("ssl_object")
            protocol = tls.version() if tls else "HTTP/1.1"
            peer = tls.getpeercert() if tls else {}
            common_name = next((value for group in peer.get("subject", ())
                                for key, value in group if key == "commonName"), None)
            relay, upstream = await asyncio.open_connection("127.0.0.1", 8080)
            upstream.write(request)
            await upstream.drain()
            request_bytes = asyncio.create_task(cls.forward(client, upstream))
            try:
                status = await relay.readline()
                reply.write(status)
                await reply.drain()
                method, target, _ = request.decode("ascii").split()
                print(json.dumps({"method": method, "target": target, "protocol": protocol,
                                  "clientCommonName": common_name,
                                  "response": status.decode("ascii").strip()}), flush=True)
                response_bytes = asyncio.create_task(cls.forward(relay, reply))
                try:
                    done, _ = await asyncio.wait({request_bytes, response_bytes}, return_when=asyncio.FIRST_COMPLETED)
                    for task in done:
                        task.result()
                finally:
                    response_bytes.cancel()
            finally:
                request_bytes.cancel()
        except (ConnectionError, asyncio.IncompleteReadError):
            pass
        finally:
            if upstream is not None:
                upstream.close()
            reply.close()

    @classmethod
    async def outbound(cls, client, reply, host, tls):
        peer = None
        try:
            upstream, peer = await asyncio.open_connection(host, 8443, ssl=tls)
            tasks = [asyncio.create_task(cls.forward(client, peer)), asyncio.create_task(cls.forward(upstream, reply))]
            try:
                done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
                for task in done:
                    task.result()
            finally:
                for task in tasks:
                    task.cancel()
        except OSError as error:
            print(json.dumps({"outboundError": str(error)}), flush=True)
        finally:
            if peer is not None:
                peer.close()
            reply.close()

    @classmethod
    async def main(cls):
        tls = None
        port = 8081
        if os.environ["CONNECT_MODE"] == "MTLS":
            tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            tls.load_cert_chain("/etc/tls/tls.crt", "/etc/tls/tls.key")
            tls.load_verify_locations(cafile="/fixture/ca.pem")
            tls.verify_mode = ssl.CERT_REQUIRED
            port = 8443
        servers = [await asyncio.start_server(cls.connection, "0.0.0.0", port, ssl=tls)]
        if host := os.getenv("CONNECT_MTLS_PEER"):
            outbound = ssl.create_default_context(cafile="/fixture/ca.pem")
            outbound.load_cert_chain("/etc/client/tls.crt", "/etc/client/tls.key")
            servers.append(await asyncio.start_server(partial(cls.outbound, host=host, tls=outbound),
                                                      "127.0.0.1", 8444))
        stop = asyncio.Event()
        asyncio.get_running_loop().add_signal_handler(signal.SIGTERM, stop.set)
        try:
            await stop.wait()
        finally:
            for server in servers:
                server.close()


if __name__ == "__main__":
    asyncio.run(ConnectForwarder.main())
