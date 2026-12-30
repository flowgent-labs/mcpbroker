The customer configuration API returns the region, settlement currency, and time zone for a customer. Use `GET /v1/customers/cust-1001/configuration` for the EUR fixture or `GET /v1/customers/cust-2001/configuration` for the USD fixture. An unknown customer returns HTTP 404.

The OpenAPI 2 and 3 documents describe the same endpoints for native-tool import. This service also serves fixture responses for file transfer, SonarQube, Sonatype, and ClickHouse. The SonarQube endpoints require the test issuer's upstream audience.

The [response fixtures](source/mockdata) are organized by service in individual `biz-mock-resps-*.json` files. Update the relevant file when changing expected rows, findings, versions, or customer settings.
