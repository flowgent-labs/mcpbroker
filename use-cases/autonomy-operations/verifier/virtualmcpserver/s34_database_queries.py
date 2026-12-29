"""Call both native database drivers through the canonical VirtualMCPServer manifests."""

import json
import os
from pathlib import Path
from secrets import token_hex
from uuid import uuid4

import yaml

from util.context import BaseVerifier, Mcp
from util.host import Host
from util.kubernetes import Kubernetes, ScenarioRelease


class E2ES34DatabaseQueriesVerifier(BaseVerifier):
    environments = ("platdev", "platsit", "platuat")

    def deploy(self, context):
        self.binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        self.catalog = context.root.parents[1] / ".agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver"
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.namespace = f"mcpbroker-db-{uuid4().hex[:10]}"
        self.release.open()
        self.passwords = {"postgres": token_hex(18), "mongo": token_hex(18)}
        self.start_database("postgres", os.getenv("MCPBROKER_E2E_POSTGRES_IMAGE",
                            "registry.cn-shenzhen.aliyuncs.com/wl4g/postgres:18.3"), 5432,
                            {"POSTGRES_USER": "fixture_admin", "POSTGRES_DB": "operations"}, "POSTGRES_PASSWORD")
        self.start_database("mongo", os.getenv("MCPBROKER_E2E_MONGO_IMAGE",
                            "registry.cn-shenzhen.aliyuncs.com/wl4g/mongo:8.0"), 27017,
                            {"MONGO_INITDB_ROOT_USERNAME": "fixture_admin"}, "MONGO_INITDB_ROOT_PASSWORD",
                            ["--wiredTigerCacheSizeGB", "0.25"])

    def start_database(self, name, image, port, configuration, admin_password, args=None):
        self.release.upload_image(image)
        labels = {"app": name}
        fields = {admin_password: token_hex(18), "FIXTURE_READER_PASSWORD": self.passwords[name]}
        secret = {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": name}, "stringData": fields}
        container = {
            "name": name, "image": image, "imagePullPolicy": "Never",
            "ports": [{"containerPort": port}],
            "env": [{"name": key, "value": value} for key, value in configuration.items()],
            "envFrom": [{"secretRef": {"name": name}}],
            "readinessProbe": {"tcpSocket": {"port": port}, "periodSeconds": 1},
            "resources": {"requests": {"cpu": "100m", "memory": "128Mi"},
                          "limits": {"cpu": "1", "memory": "1Gi"}},
        }
        if args:
            container["args"] = args
        deployment = {
            "apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
            "spec": {"replicas": 1, "selector": {"matchLabels": labels},
                     "template": {"metadata": {"labels": labels}, "spec": {"containers": [container]}}},
        }
        self.release.apply(secret, deployment)
        self.release.cmd("rollout", "status", f"deployment/{name}", "--timeout=240s", timeout=245)

    def init(self, context):
        self.step("Seed PostgreSQL tables and a read-only login", self.seed_postgres)
        self.step("Seed MongoDB collections and a read-only login", self.seed_mongo)
        self.endpoints = {
            "postgres": self.start_broker("postgres", "postgresql", 5432),
            "mongo": self.start_broker("mongo", "mongodb", 27017),
        }

    def seed_postgres(self):
        sql = r"""
\getenv reader_password FIXTURE_READER_PASSWORD
CREATE ROLE mcp_reader LOGIN PASSWORD :'reader_password';
CREATE TABLE public.customers (customer_id int PRIMARY KEY, display_name text, status text, version_id int);
CREATE TABLE public.orders (order_id int PRIMARY KEY, customer_id int, total numeric);
CREATE TABLE public.internal_customers (LIKE public.customers INCLUDING ALL);
INSERT INTO public.customers VALUES
    (1, 'O''Reilly', 'active', 1), (2, 'Nguyen', 'active', 2), (3, 'Perez', 'inactive', 2);
INSERT INTO public.orders VALUES (101, 1, 42.50);
INSERT INTO public.internal_customers VALUES (4, 'private-postgres', 'active', 1);
GRANT SELECT ON public.customers, public.orders, public.internal_customers TO mcp_reader;
\connect postgres
CREATE DATABASE operations_platsit TEMPLATE operations;
CREATE DATABASE operations_platuat TEMPLATE operations;
\connect operations_platsit
UPDATE public.customers SET display_name = 'Customer in SIT' WHERE customer_id = 1;
\connect operations_platuat
UPDATE public.customers SET display_name = 'Customer in UAT' WHERE customer_id = 1;
"""
        self.release.cmd("exec", "-i", "deployment/postgres", "--", "sh", "-ec",
                         'PGPASSWORD="$POSTGRES_PASSWORD" psql -X -h 127.0.0.1 '
                         '-U "$POSTGRES_USER" -d "$POSTGRES_DB" -v ON_ERROR_STOP=1', payload=sql)

    def seed_mongo(self):
        seed = """
const operations = db.getSiblingDB("operations");
operations.customers.insertMany([
    {customer_id: 1, display_name: "O'Reilly", status: "active", version_id: 1},
    {customer_id: 2, display_name: "Nguyen", status: "active", version_id: 2},
    {customer_id: 3, display_name: "Perez", status: "inactive", version_id: 2}
]);
operations.orders.insertOne({order_id: 101, customer_id: 1, total: 42.5});
operations.internal_customers.insertOne({customer_id: 4, display_name: "private-mongo", status: "active", version_id: 1});
operations.createUser({user: "mcp_reader", pwd: process.env.FIXTURE_READER_PASSWORD, roles: ["read"]});
for (const stage of ["sit", "uat"]) {
    const target = db.getSiblingDB("operations_plat" + stage);
    target.customers.insertOne({customer_id: 1, display_name: "Customer in " + stage.toUpperCase(), version_id: 1});
    target.createUser({user: "mcp_reader", pwd: process.env.FIXTURE_READER_PASSWORD, roles: ["read"]});
}
"""
        self.release.cmd("exec", "deployment/mongo", "--", "sh", "-ec",
                         'mongosh --quiet --host 127.0.0.1 --authenticationDatabase admin '
                         '--username "$MONGO_INITDB_ROOT_USERNAME" --password "$MONGO_INITDB_ROOT_PASSWORD" '
                         '--eval "$1"', "fixture", seed)

    def start_broker(self, name, scheme, remote):
        forward = Host.available_port()
        self.release.stack.enter_context(Host.service(
            ["kubectl", "--context", Kubernetes.context, "-n", self.release.namespace,
             "port-forward", f"deployment/{name}", f"{forward}:{remote}"], forward,
        ))
        manifest, credentials = self.manifest_fixture(name, scheme, forward)
        manifest["spec"]["backends"] = [backend for backend in manifest["spec"]["backends"] if backend["kind"] == "database"]
        for backend in manifest["spec"]["backends"]:
            backend.pop("transport", None)
        env = {**os.environ, **credentials}
        manifest_file = self.release.work / f"{name}-query.v1.virtualmcpserver.yaml"
        manifest_file.write_text(yaml.safe_dump(manifest, sort_keys=False))
        port = Host.available_port()
        config = self.release.work / f"{name}-broker.json"
        config.write_text(json.dumps({"server": {"broker": {"bind": f"127.0.0.1:{port}"}}}))
        log = self.release.stack.enter_context((self.release.work / f"{name}-broker.log").open("w+"))
        try:
            self.release.stack.enter_context(Host.service(
                [self.binary, "-c", config, "broker", "--manifest", manifest_file],
                port, env=env, cwd=self.release.work, log=log,
            ))
        except (AssertionError, TimeoutError) as error:
            log.seek(0)
            raise RuntimeError(f"{name} broker did not start: {log.read()}") from error
        return f"http://127.0.0.1:{port}/mcp"

    def manifest_fixture(self, name, scheme, forward):
        manifest = yaml.safe_load((self.catalog / f"{name}-query.v1.virtualmcpserver.yaml").read_text())
        spec = manifest["spec"]
        credentials = {}
        for backend in spec["backends"]:
            if backend["kind"] != "database":
                continue
            environment = backend["name"].rsplit("_", 1)[-1]
            backend["endpoint"] = f"{scheme}://127.0.0.1:{forward}"
            backend["tls"]["enabled"] = False
            if environment != "platdev":
                backend["database"] = f"operations_{environment}"
            credentials[backend["auth"]["password_env"]] = self.passwords[name]
        if name == "postgres":
            spec["virtualTools"].append({
                "name": "postgres_result_fixture",
                "pipeline": [
                    {"id": "result", "kind": "sql", "spec": {
                        "backend_ref": "postgres_platdev", "sql_acl_ref": "table_read",
                        "allowed_tables": ["public.customers"], "allowed_columns": ["customer_id"],
                        "query": "SELECT customer_id FROM public.customers ORDER BY customer_id LIMIT 2",
                    }},
                    {"id": "done", "kind": "return", "spec": {"from": "$result"}},
                ],
            })
        for tool in spec["virtualTools"]:
            order_columns = tool.get("inputSchema", {}).get("properties", {}).get("order_columns")
            if order_columns:
                order_columns["items"]["enum"].append("customer_id")
            for step in tool["pipeline"]:
                if step["kind"] == "mongo":
                    step["spec"]["allowed_collections"] = ["customers", "orders"]
                if step["kind"] == "sql" and step["spec"]["sql_acl_ref"] == "table_read":
                    step["spec"]["allowed_tables"] = ["public.customers", "public.orders"]
        if name == "mongo":
            policy = spec["sql_acls"][0]
            policy["expr"] = f"({policy['expr']}) && (mongo.limit <= 2 || 'version_id' in mongo.filter_fields)"
        return manifest, credentials

    def execute(self, context):
        self.step("Discover live PostgreSQL tables and columns", self.verify_postgres_catalog)
        self.step("Read PostgreSQL rows with bound filters and reject a protected table", self.verify_postgres_rows)
        self.step("Discover only approved MongoDB collections", self.verify_mongo_catalog)
        self.step("Find MongoDB documents with projection and paging, and enforce ACL limits", self.verify_mongo_find)
        self.step("Verify PostgreSQL and MongoDB tools route to their named environment", self.verify_environment_targets)

    def verify_postgres_catalog(self):
        endpoint = self.endpoints["postgres"]
        expected = {f"postgres_{tool}_{environment}" for environment in self.environments
                    for tool in ("list_tables", "describe_table", "select_rows")}
        self.verify_tools(endpoint, expected | {"postgres_result_fixture"})
        tables = Mcp.call(endpoint, "postgres_list_tables_platdev", {"schema": "public"})
        assert {"customers", "orders"} <= {row["table_name"] for row in tables}, tables
        columns = Mcp.call(endpoint, "postgres_describe_table_platdev", {"table": "customers"})
        assert [(row["column_name"], row["data_type"]) for row in columns] == [
            ("customer_id", "integer"), ("display_name", "text"), ("status", "text"), ("version_id", "integer")
        ], columns

    def verify_postgres_rows(self):
        endpoint = self.endpoints["postgres"]
        rows = Mcp.call(endpoint, "postgres_select_rows_platdev", {
            "table": "customers", "columns": ["customer_id", "status"],
            "filter": {"display_name": "O'Reilly", "status": "active", "version_id": {"gte": 1, "lt": 2}},
        })
        assert rows == [{"customer_id": 1, "status": "active"}], rows
        page = Mcp.call(endpoint, "postgres_select_rows_platdev", {
            "table": "customers", "columns": ["customer_id"],
            "order_columns": ["version_id", "customer_id"], "order_direction": "desc",
            "offset": 1, "limit": 500,
        })
        assert page == [{"customer_id": 2}, {"customer_id": 1}], page
        result = Mcp.call(endpoint, "postgres_result_fixture")
        assert result == {"rows": [{"customer_id": 1}, {"customer_id": 2}], "rowCount": 2}, result
        self.assert_denied(endpoint, "postgres_select_rows_platdev", {"table": "internal_customers"}, "SQL ACL denied")

    def verify_mongo_catalog(self):
        endpoint = self.endpoints["mongo"]
        self.verify_tools(endpoint, {f"mongo_{tool}_{environment}" for environment in self.environments
                                     for tool in ("list_collections", "find_documents")})
        collections = Mcp.call(endpoint, "mongo_list_collections_platdev", {"limit": 2})
        assert set(collections) == {"customers", "orders"}, collections

    def verify_mongo_find(self):
        endpoint = self.endpoints["mongo"]
        rows = Mcp.call(endpoint, "mongo_find_documents_platdev", {
            "collection": "customers", "filter": {"status": "active"},
            "projection": ["customer_id", "display_name"],
            "order_columns": ["version_id", "customer_id"], "order_direction": "desc",
            "offset": 1, "limit": 1,
        })
        assert rows == [{"customer_id": 1, "display_name": "O'Reilly"}], rows
        numeric_match = Mcp.call(endpoint, "mongo_find_documents_platdev", {
            "collection": "customers", "filter": {"customer_id": 2}, "projection": ["display_name"], "limit": 1,
        })
        assert numeric_match == [{"display_name": "Nguyen"}], numeric_match
        order = Mcp.call(endpoint, "mongo_find_documents_platdev", {
            "collection": "customers", "filter": {"version_id": {"gt": 1, "lt": 3}}, "projection": ["customer_id"],
            "order_columns": ["version_id", "customer_id"], "order_direction": "desc", "limit": 500,
        })
        assert order == [{"customer_id": 3}, {"customer_id": 2}], order
        self.assert_denied(endpoint, "mongo_find_documents_platdev", {"collection": "internal_customers", "limit": 1},
                           "MongoDB ACL denied")
        self.assert_denied(endpoint, "mongo_find_documents_platdev", {"collection": "customers", "limit": 3},
                           "MongoDB ACL denied")

    def verify_environment_targets(self):
        for environment, stage in (("platsit", "SIT"), ("platuat", "UAT")):
            expected = [{"display_name": f"Customer in {stage}"}]
            filters = {"customer_id": 1}
            assert Mcp.call(self.endpoints["postgres"], f"postgres_select_rows_{environment}", {
                "table": "customers", "columns": ["display_name"], "filter": filters, "limit": 1,
            }) == expected
            assert Mcp.call(self.endpoints["mongo"], f"mongo_find_documents_{environment}", {
                "collection": "customers", "projection": ["display_name"], "filter": filters, "limit": 1,
            }) == expected

    @staticmethod
    def verify_tools(endpoint, tools):
        Mcp.rpc(endpoint, "initialize", {"protocolVersion": "2025-03-26", "capabilities": {},
                                         "clientInfo": {"name": "database-e2e", "version": "1"}})
        result = Mcp.rpc(endpoint, "tools/list")["result"]
        assert {item["name"] for item in result["tools"]} == tools, result

    @staticmethod
    def assert_denied(endpoint, tool, arguments, message):
        result = Mcp.rpc(endpoint, "tools/call", {"name": tool, "arguments": arguments})["result"]
        assert result["isError"] and message in result["content"][0]["text"], result

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
