"""Create a disposable CA and TLS leaf certificates for E2E fixtures."""

import ssl
import subprocess


class TlsFixture:
    @classmethod
    def create(cls, work, client_auth=True, dns_names=()):
        ca, ca_key = work / "ca.pem", work / "ca-key.pem"
        cert, key, csr = work / "cert.pem", work / "key.pem", work / "request.pem"
        extensions = work / "server-extensions"
        names = ",".join(["IP:127.0.0.1", *(f"DNS:{name}" for name in dns_names)])
        extensions.write_text(
            f"basicConstraints=critical,CA:FALSE\nsubjectAltName={names}\n"
            "keyUsage=critical,digitalSignature,keyEncipherment\n"
            "extendedKeyUsage=serverAuth\nauthorityKeyIdentifier=keyid,issuer\n"
        )
        subprocess.run([
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
            "-subj", "/CN=Relay fixture CA", "-days", "1",
            "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign",
            "-addext", "subjectKeyIdentifier=hash",
            "-keyout", ca_key, "-out", ca,
        ], check=True, capture_output=True)
        subprocess.run([
            "openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes",
            "-subj", "/CN=localhost", "-keyout", key, "-out", csr,
        ], check=True, capture_output=True)
        subprocess.run([
            "openssl", "x509", "-req", "-in", csr, "-CA", ca, "-CAkey", ca_key,
            "-CAcreateserial", "-days", "1", "-extfile", extensions, "-out", cert,
        ], check=True, capture_output=True)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, key)
        if not client_auth:
            return ca, tls, None, None

        client_cert, client_key = cls.issue_client(work, ca, "client", "Broker fixture")
        tls.load_verify_locations(ca)
        tls.verify_mode = ssl.CERT_REQUIRED
        return ca, tls, client_cert, client_key

    @staticmethod
    def issue_client(work, ca, prefix, identity):
        client_cert, client_key, client_csr = (work / f"{prefix}.{extension}" for extension in ("pem", "key", "csr"))
        client_extensions = work / "client-extensions"
        client_extensions.write_text("basicConstraints=critical,CA:FALSE\nextendedKeyUsage=clientAuth\n")
        subprocess.run([
            "openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", f"/CN={identity}",
            "-keyout", client_key, "-out", client_csr,
        ], check=True, capture_output=True)
        subprocess.run([
            "openssl", "x509", "-req", "-in", client_csr, "-CA", ca, "-CAkey", work / "ca-key.pem",
            "-CAserial", ca.with_suffix(".srl"), "-days", "1", "-extfile", client_extensions,
            "-out", client_cert,
        ], check=True, capture_output=True)
        return client_cert, client_key
