package io.mcpbroker.e2e.autonomy_operations.source;

import java.io.IOException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.Base64;
import java.util.function.ToLongFunction;
import org.apache.flink.streaming.api.datastream.DataStream;
import org.apache.flink.streaming.api.environment.StreamExecutionEnvironment;

public final class ClickhouseSource {
    private static final String READ_VISITS = """
        SELECT period, visits
        FROM e2e_autonomy_operations_flink.e2e_autonomy_operations_flink_website_visit_log
        ORDER BY period, visit_date, channel
        FORMAT TabSeparated
        """;

    private ClickhouseSource() {}

    public static DataStream<String> read(StreamExecutionEnvironment environment, String endpoint) {
        return environment.fromData(endpoint)
            .map(address -> {
                try (var connection = new Connection(address)) {
                    return connection.query(READ_VISITS);
                }
            })
            .name("Read ClickHouse visit snapshot");
    }

    public static double growthRate(String snapshot, ToLongFunction<String> decodeVisits) {
        long[] totals = new long[2];
        for (String row : snapshot.strip().split("\\R")) {
            String[] fields = row.split("\\t", -1);
            if (fields.length != 2 || !(fields[0].equals("1") || fields[0].equals("2"))) {
                throw new IllegalStateException("Expected a baseline or comparison visit row");
            }
            int period = Integer.parseInt(fields[0]) - 1;
            totals[period] = Math.addExact(totals[period], decodeVisits.applyAsLong(fields[1]));
        }
        if (totals[0] <= 0 || totals[1] <= 0) {
            throw new IllegalStateException("Expected positive visit totals for both periods");
        }
        return (totals[1] - totals[0]) / (double) totals[0];
    }

    public static final class Connection implements AutoCloseable {
        private final URI endpoint;
        private final String authorization;
        private final HttpClient client = HttpClient.newBuilder()
            .version(HttpClient.Version.HTTP_1_1)
            .connectTimeout(Duration.ofSeconds(20))
            .build();

        public Connection(String endpoint) {
            this.endpoint = URI.create(endpoint);
            String user = System.getenv().getOrDefault("CLICKHOUSE_USER", "fixture");
            String password = System.getenv().getOrDefault("CLICKHOUSE_PASSWORD", "fixture-writer");
            authorization = "Basic " + Base64.getEncoder()
                .encodeToString((user + ":" + password).getBytes(StandardCharsets.UTF_8));
        }

        public String query(String sql) throws IOException, InterruptedException {
            var request = HttpRequest.newBuilder(endpoint)
                .timeout(Duration.ofSeconds(30))
                .header("Authorization", authorization)
                .POST(HttpRequest.BodyPublishers.ofString(sql))
                .build();
            var response = client.send(request, HttpResponse.BodyHandlers.ofString());
            if (response.statusCode() != 200) {
                throw new IOException("ClickHouse HTTP " + response.statusCode());
            }
            return response.body();
        }

        @Override
        public void close() {
            client.close();
        }
    }
}
