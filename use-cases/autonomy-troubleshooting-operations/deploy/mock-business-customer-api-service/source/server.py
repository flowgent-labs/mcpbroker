from urllib.parse import urlsplit

from mock_upstream import Handler
from mock_http import serve


class CustomerApiHandler(Handler):
    configurations = {
        "cust-1001": {"region": "eu-west-1", "settlementCurrency": "EUR", "settlementTimeZone": "Europe/Paris"},
        "cust-2001": {"region": "us-east-1", "settlementCurrency": "USD", "settlementTimeZone": "America/New_York"},
    }

    def do_GET(self):
        path = urlsplit(self.path).path.split("/")
        if len(path) == 5 and path[1:3] == ["v1", "customers"] and path[4] == "configuration":
            customer_id = path[3]
            configuration = self.configurations.get(customer_id)
            if configuration is None:
                return self.reply(404, {"code": "CUSTOMER_NOT_FOUND", "customerId": customer_id})
            return self.reply(200, {"customerId": customer_id, **configuration})
        return super().do_GET()


if __name__ == "__main__":
    serve(CustomerApiHandler)
