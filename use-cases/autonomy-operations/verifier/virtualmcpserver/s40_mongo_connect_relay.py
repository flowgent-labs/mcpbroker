"""Exercise MongoDB over an allowlisted native HTTP CONNECT tunnel."""

from secrets import token_hex

from util.opencode_fixture import OpenCodeFixture
from verifier.context import E2EImagesDefinitions, Mcp
from verifier.virtualmcpserver.s34_database_queries import ConnectDatabaseVerifier


class E2ES40MongoConnectRelayVerifier(ConnectDatabaseVerifier):
    connect_mode = "NONE"
    database_name = "mongo"
    database_scheme = "mongodb"
    database_port = 27017

    def deploy(self, context):
        self.open_release(context)
        self.image = E2EImagesDefinitions.reference("mcpbroker")
        self.release.upload_image(self.image)
        self.passwords = {"mongo": token_hex(18)}
        self.start_database("mongo", E2EImagesDefinitions.reference("mongodb"), 27017,
                            {"MONGO_INITDB_ROOT_USERNAME": "fixture_admin"}, "MONGO_INITDB_ROOT_PASSWORD",
                            ["--wiredTigerCacheSizeGB", "0.25"])

    def execute(self, context):
        columns = ["customer_id", "display_name", "status", "version_id"]
        self.step("Query MongoDB from OpenCode and verify both documents", OpenCodeFixture.query, context, self.release,
                  f"http://{self.broker}:8080/mcp", "e2e-mongo-query-connect-relay", columns,
                  [{"customer_id": 2, "display_name": "Nguyen", "status": "active", "version_id": 2},
                   {"customer_id": 1, "display_name": "O'Reilly", "status": "active", "version_id": 1}])
        self.step("Verify both plaintext CONNECT hops and native MongoDB TCP payloads", self.verify_connect_traffic, context)
        self.step("Reject unlisted TCP destinations", self.verify_rejected_destination, context)
        self.step("Discover only approved MongoDB collections", self.verify_mongo_catalog)
        self.step("Find MongoDB documents with projection and paging, and enforce ACL limits", self.verify_mongo_find)
        self.step("Verify MongoDB routes to each named environment", self.verify_environments)

    def seed_database(self):
        seed = """
const operations = db.getSiblingDB("e2e_autonomy_operations_mongo");
operations.e2e_autonomy_operations_mongo_customers.insertMany([
    {customer_id: 1, display_name: "O'Reilly", status: "active", version_id: 1},
    {customer_id: 2, display_name: "Nguyen", status: "active", version_id: 2},
    {customer_id: 3, display_name: "Perez", status: "inactive", version_id: 2}
]);
operations.e2e_autonomy_operations_mongo_orders.insertOne({order_id: 101, customer_id: 1, total: 42.5});
operations.e2e_autonomy_operations_mongo_internal_customers.insertOne({customer_id: 4, display_name: "private-mongo", status: "active", version_id: 1});
operations.createUser({user: "mcp_reader", pwd: process.env.FIXTURE_READER_PASSWORD, roles: ["read"]});
for (const stage of ["sit", "uat"]) {
    const target = db.getSiblingDB("e2e_autonomy_operations_mongo_plat" + stage);
    target.e2e_autonomy_operations_mongo_customers.insertOne({customer_id: 1, display_name: "Customer in " + stage.toUpperCase(), version_id: 1});
    target.createUser({user: "mcp_reader", pwd: process.env.FIXTURE_READER_PASSWORD, roles: ["read"]});
}
"""
        self.release.cmd("exec", "deployment/mongo", "--", "sh", "-ec",
                         'mongosh --quiet --host 127.0.0.1 --authenticationDatabase admin '
                         '--username "$MONGO_INITDB_ROOT_USERNAME" --password "$MONGO_INITDB_ROOT_PASSWORD" '
                         '--eval "$1"', "fixture", seed)

    def verify_mongo_catalog(self):
        endpoint = self.endpoint
        self.verify_tools(endpoint, {f"mongo_{tool}_{environment}" for environment in self.environments
                                     for tool in ("list_collections", "find_documents")})
        collections = Mcp.call(endpoint, "mongo_list_collections_platdev", {"limit": 2})
        assert set(collections) == {"e2e_autonomy_operations_mongo_customers", "e2e_autonomy_operations_mongo_orders"}, collections

    def verify_mongo_find(self):
        endpoint = self.endpoint
        rows = Mcp.call(endpoint, "mongo_find_documents_platdev", {
            "collection": "e2e_autonomy_operations_mongo_customers", "filter": {"status": "active"},
            "projection": ["customer_id", "display_name"],
            "order_columns": ["version_id", "customer_id"], "order_direction": "desc",
            "offset": 1, "limit": 1,
        })
        assert rows == [{"customer_id": 1, "display_name": "O'Reilly"}], rows
        numeric_match = Mcp.call(endpoint, "mongo_find_documents_platdev", {
            "collection": "e2e_autonomy_operations_mongo_customers", "filter": {"customer_id": 2}, "projection": ["display_name"], "limit": 1,
        })
        assert numeric_match == [{"display_name": "Nguyen"}], numeric_match
        order = Mcp.call(endpoint, "mongo_find_documents_platdev", {
            "collection": "e2e_autonomy_operations_mongo_customers", "filter": {"version_id": {"gt": 1, "lt": 3}}, "projection": ["customer_id"],
            "order_columns": ["version_id", "customer_id"], "order_direction": "desc", "limit": 500,
        })
        assert order == [{"customer_id": 3}, {"customer_id": 2}], order
        self.assert_denied(endpoint, "mongo_find_documents_platdev", {"collection": "e2e_autonomy_operations_mongo_internal_customers", "limit": 1},
                           "MongoDB ACL denied")
        self.assert_denied(endpoint, "mongo_find_documents_platdev", {"collection": "e2e_autonomy_operations_mongo_customers", "limit": 3},
                           "MongoDB ACL denied")

    def verify_environments(self):
        for environment, stage in (("platsit", "SIT"), ("platuat", "UAT")):
            expected = [{"display_name": f"Customer in {stage}"}]
            filters = {"customer_id": 1}
            assert Mcp.call(self.endpoint, f"mongo_find_documents_{environment}", {
                "collection": "e2e_autonomy_operations_mongo_customers", "projection": ["display_name"], "filter": filters, "limit": 1,
            }) == expected
