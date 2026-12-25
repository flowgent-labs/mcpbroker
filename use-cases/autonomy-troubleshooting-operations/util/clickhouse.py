"""ClickHouse SQL queries over its HTTP endpoint."""

from base64 import b64encode
from urllib.request import Request, urlopen


class ClickHouse:
    def __init__(self, endpoint, user, password):
        self.endpoint = endpoint.rstrip("/") + "/"
        credential = b64encode(f"{user}:{password}".encode()).decode()
        self.authorization = f"Basic {credential}"

    def query(self, sql):
        request = Request(self.endpoint, data=sql.encode(), headers={"Authorization": self.authorization})
        with urlopen(request, timeout=10) as response:
            return response.read().decode()
