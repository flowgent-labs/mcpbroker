import json
import threading
from unittest import TestCase
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

from server import BigQuery, Handler, ThreadingHTTPServer


class BigQueryWireTest(TestCase):
    def setUp(self):
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.api = BigQuery()
        thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.endpoint = f"http://127.0.0.1:{self.server.server_port}/bigquery/v2/projects/fixture-project"

    def request(self, path, body=None, headers=None):
        request = Request(self.endpoint + path,
                          data=json.dumps(body).encode() if body is not None else None,
                          headers={"Content-Type": "application/json", **(headers or {})})
        try:
            response = urlopen(request, timeout=5)
        except HTTPError as error:
            response = error
        with response:
            self.assertEqual(response.headers.get_content_type(), "application/json")
            return response.status, json.load(response)

    def test_query_results_and_job_use_their_rest_resource_types(self):
        status, first = self.request("/queries", {
            "query": "SELECT id, status FROM `fixture-project.e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events` ORDER BY id",
            "useLegacySql": False, "maxResults": 1, "location": "EU",
            "jobCreationMode": "JOB_CREATION_OPTIONAL",
        })
        self.assertEqual(status, 200)
        self.assertEqual(first["kind"], "bigquery#queryResponse")
        self.assertEqual(first["totalRows"], "40")
        self.assertIs(first["jobComplete"], True)
        self.assertEqual(first["rows"], [{"f": [{"v": "1"}, {"v": "active"}]}])
        self.assertEqual([field["type"] for field in first["schema"]["fields"]], ["INTEGER", "STRING"])
        ref = first["jobReference"]
        job_id = ref["jobId"]
        self.assertEqual(ref, {"projectId": "fixture-project", "jobId": job_id, "location": "EU"})

        params = urlencode({"maxResults": 1, "pageToken": first["pageToken"], "location": "EU"})
        status, page = self.request(f"/queries/{job_id}?{params}")
        self.assertEqual(status, 200)
        self.assertEqual(page["kind"], "bigquery#getQueryResultsResponse")
        self.assertIn("etag", page)
        self.assertNotIn("queryId", page)
        self.assertEqual(page["jobReference"], ref)
        self.assertEqual(page["totalRows"], "40")
        self.assertEqual(page["rows"], [{"f": [{"v": "2"}, {"v": "failed"}]}])

        status, job = self.request(f"/jobs/{job_id}?location=EU")
        self.assertEqual(status, 200)
        self.assertEqual(job["kind"], "bigquery#job")
        self.assertEqual(job["status"], {"state": "DONE"})
        self.assertEqual(job["configuration"]["query"]["query"],
                         "SELECT id, status FROM `fixture-project.e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events` ORDER BY id")
        self.assertEqual(self.request(f"/queries/{job_id}?location=US")[0], 404)

    def test_pending_fast_path_and_nested_cells(self):
        status, initial = self.request("/queries", {
            "query": "SELECT id, active, amount, tags, metadata FROM e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events WHERE id = @id",
            "queryParameters": [{"name": "id", "parameterType": {"type": "INT64"},
                                 "parameterValue": {"value": "1"}}],
            "parameterMode": "NAMED", "timeoutMs": 0,
        })
        self.assertEqual(status, 200)
        self.assertIs(initial["jobComplete"], False)
        for field in ("schema", "rows", "totalRows"):
            self.assertNotIn(field, initial)
        job_id = initial["jobReference"]["jobId"]
        self.assertEqual(self.request(f"/jobs/{job_id}")[1]["status"]["state"], "RUNNING")
        self.assertIs(self.request(f"/queries/{job_id}?timeoutMs=0")[1]["jobComplete"], False)
        status, metadata = self.request(f"/queries/{job_id}?pageToken=&maxResults=0&location=US")
        self.assertEqual(status, 200)
        self.assertIs(metadata["jobComplete"], True)
        self.assertEqual(metadata["totalRows"], "1")
        self.assertNotIn("rows", metadata)
        status, completed = self.request(f"/queries/{job_id}?timeoutMs=1000")
        self.assertEqual(status, 200)
        self.assertEqual(completed["rows"], [{"f": [
            {"v": "1"}, {"v": "true"}, {"v": "1.25"},
            {"v": [{"v": "etl"}, {"v": "warehouse"}]},
            {"v": {"f": [{"v": "fixture"}, {"v": "1"}]}},
        ]}])
        status, optional = self.request("/queries?%24alt=json%3Benum-encoding%3Dint", {
            "query": "SELECT amount, metadata FROM e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events WHERE id = 2",
            "jobCreationMode": 2,
        })
        self.assertEqual(status, 200)
        self.assertNotIn("jobReference", optional)
        self.assertEqual(optional["rows"], [{"f": [{"v": None}, {"v": None}]}])
        self.assertIs(optional["jobComplete"], True)

    def test_google_error_envelope(self):
        cases = [
            ("/queries", {"query": "DELETE FROM e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events"}, 400, "invalidQuery", "INVALID_ARGUMENT"),
            ("/queries", {"query": "SELECT id FROM e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_missing"}, 404, "notFound", "NOT_FOUND"),
            ("/queries/unknown", None, 404, "notFound", "NOT_FOUND"),
            ("/queries", {"query": "SELECT id FROM e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events", "jobCreationMode": []},
             400, "invalid", "INVALID_ARGUMENT"),
        ]
        for path, request, code, reason, status in cases:
            with self.subTest(path=path, reason=reason):
                actual, response = self.request(path, request)
                self.assertEqual(actual, code)
                error = response["error"]
                self.assertEqual(error["code"], code)
                self.assertEqual(error["status"], status)
                self.assertEqual(error["errors"][0]["reason"], reason)
        self.server.api.token = "fixture-token"
        actual, response = self.request("/queries", {"query": "SELECT id FROM e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events"})
        self.assertEqual(actual, 401)
        self.assertEqual(response["error"]["status"], "UNAUTHENTICATED")
        self.assertEqual(self.request("/queries", {"query": "SELECT id FROM e2e_autonomy_operations_bigquery.e2e_autonomy_operations_bigquery_events"},
                                      {"Authorization": "Bearer fixture-token"})[0], 200)
