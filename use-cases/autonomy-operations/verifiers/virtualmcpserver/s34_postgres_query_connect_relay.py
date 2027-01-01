from secrets import token_hex

from util.native_database_verifier import ConnectDatabaseVerifier
from util.opencode_fixture import OpenCodeFixture
from verifiers.context import E2EImagesDefinitions, Mcp


class E2ES34DatabaseQueriesVerifier(ConnectDatabaseVerifier):
    connect_mode = "MTLS"
    database_name = "postgres"
    database_scheme = "postgresql"
    database_port = 5432

    def deploy(self, context):
        self.open_release(context)
        self.image = E2EImagesDefinitions.reference("mcpbroker")
        self.release.upload_image(self.image)
        self.passwords = {"postgres": token_hex(18)}
        self.start_database("postgres", E2EImagesDefinitions.reference("postgres"), 5432,
                            {"POSTGRES_USER": "fixture_admin", "POSTGRES_DB": "e2e_autonomy_operations_postgres"}, "POSTGRES_PASSWORD")

    def execute(self, context):
        columns = ["customer_id", "display_name", "status", "version_id"]
        self.step("Query PostgreSQL from OpenCode and verify both rows", OpenCodeFixture.query, context, self.release,
                  self.cluster_endpoint, "e2e-postgres-query-connect-relay", columns,
                  [{"customer_id": 2, "display_name": "Nguyen", "status": "active", "version_id": 2},
                   {"customer_id": 1, "display_name": "O'Reilly", "status": "active", "version_id": 1}])
        self.step("Verify both mTLS hops and native PostgreSQL TCP payloads", self.verify_connect_traffic, context)
        self.step("Reject missing client certificates and unlisted TCP destinations", self.verify_rejected_destination, context)
        self.step("Discover live PostgreSQL tables and columns", self.verify_postgres_catalog)
        self.step("Read PostgreSQL rows with bound filters and reject a protected table", self.verify_postgres_rows)
        self.step("Verify PostgreSQL routes to each named environment", self.verify_environments)

    def seed_database(self):
        sql = r"""
\getenv reader_password FIXTURE_READER_PASSWORD
CREATE ROLE mcp_reader LOGIN PASSWORD :'reader_password';
CREATE TABLE public.e2e_autonomy_operations_postgres_customers (customer_id int PRIMARY KEY, display_name text, status text, version_id int);
CREATE TABLE public.e2e_autonomy_operations_postgres_orders (order_id int PRIMARY KEY, customer_id int, total numeric);
CREATE TABLE public.e2e_autonomy_operations_postgres_internal_customers (LIKE public.e2e_autonomy_operations_postgres_customers INCLUDING ALL);
INSERT INTO public.e2e_autonomy_operations_postgres_customers VALUES
    (1, 'O''Reilly', 'active', 1), (2, 'Nguyen', 'active', 2), (3, 'Perez', 'inactive', 2);
INSERT INTO public.e2e_autonomy_operations_postgres_orders VALUES (101, 1, 42.50);
INSERT INTO public.e2e_autonomy_operations_postgres_internal_customers VALUES (4, 'private-postgres', 'active', 1);
GRANT SELECT ON public.e2e_autonomy_operations_postgres_customers, public.e2e_autonomy_operations_postgres_orders, public.e2e_autonomy_operations_postgres_internal_customers TO mcp_reader;
\connect postgres
CREATE DATABASE e2e_autonomy_operations_postgres_platsit TEMPLATE e2e_autonomy_operations_postgres;
CREATE DATABASE e2e_autonomy_operations_postgres_platuat TEMPLATE e2e_autonomy_operations_postgres;
\connect e2e_autonomy_operations_postgres_platsit
UPDATE public.e2e_autonomy_operations_postgres_customers SET display_name = 'Customer in SIT' WHERE customer_id = 1;
\connect e2e_autonomy_operations_postgres_platuat
UPDATE public.e2e_autonomy_operations_postgres_customers SET display_name = 'Customer in UAT' WHERE customer_id = 1;
"""
        self.release.cmd("exec", "-i", "deployment/postgres", "--", "sh", "-ec",
                         'PGPASSWORD="$POSTGRES_PASSWORD" psql -X -h 127.0.0.1 '
                         '-U "$POSTGRES_USER" -d "$POSTGRES_DB" -v ON_ERROR_STOP=1', payload=sql)

    def verify_postgres_catalog(self):
        endpoint = self.endpoint
        expected = {f"postgres_{tool}_{environment}" for environment in self.environments
                    for tool in ("list_tables", "describe_table", "select_rows")}
        self.verify_tools(endpoint, expected | {"postgres_result_fixture"})
        tables = Mcp.call(endpoint, "postgres_list_tables_platdev", {"schema": "public"})
        assert {"e2e_autonomy_operations_postgres_customers", "e2e_autonomy_operations_postgres_orders"} <= {row["table_name"] for row in tables}, tables
        columns = Mcp.call(endpoint, "postgres_describe_table_platdev", {"table": "e2e_autonomy_operations_postgres_customers"})
        assert [(row["column_name"], row["data_type"]) for row in columns] == [
            ("customer_id", "integer"), ("display_name", "text"), ("status", "text"), ("version_id", "integer")
        ], columns

    def verify_postgres_rows(self):
        endpoint = self.endpoint
        rows = Mcp.call(endpoint, "postgres_select_rows_platdev", {
            "table": "e2e_autonomy_operations_postgres_customers", "columns": ["customer_id", "status"],
            "filter": {"display_name": "O'Reilly", "status": "active", "version_id": {"gte": 1, "lt": 2}},
        })
        assert rows == [{"customer_id": 1, "status": "active"}], rows
        page = Mcp.call(endpoint, "postgres_select_rows_platdev", {
            "table": "e2e_autonomy_operations_postgres_customers", "columns": ["customer_id"],
            "order_columns": ["version_id", "customer_id"], "order_direction": "desc",
            "offset": 1, "limit": 500,
        })
        assert page == [{"customer_id": 2}, {"customer_id": 1}], page
        result = Mcp.call(endpoint, "postgres_result_fixture")
        assert result == {"rows": [{"customer_id": 1}, {"customer_id": 2}], "rowCount": 2}, result
        self.assert_denied(endpoint, "postgres_select_rows_platdev", {"table": "e2e_autonomy_operations_postgres_internal_customers"}, "SQL ACL denied")

    def verify_environments(self):
        for environment, stage in (("platsit", "SIT"), ("platuat", "UAT")):
            expected = [{"display_name": f"Customer in {stage}"}]
            filters = {"customer_id": 1}
            assert Mcp.call(self.endpoint, f"postgres_select_rows_{environment}", {
                "table": "e2e_autonomy_operations_postgres_customers", "columns": ["display_name"], "filter": filters, "limit": 1,
            }) == expected
