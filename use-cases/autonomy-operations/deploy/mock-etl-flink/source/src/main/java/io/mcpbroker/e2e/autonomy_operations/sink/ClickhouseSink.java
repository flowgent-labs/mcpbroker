package io.mcpbroker.e2e.autonomy_operations.sink;

import io.mcpbroker.e2e.autonomy_operations.source.ClickhouseSource.Connection;
import java.io.IOException;
import org.apache.flink.api.connector.sink2.Sink;
import org.apache.flink.api.connector.sink2.SinkWriter;
import org.apache.flink.api.connector.sink2.WriterInitContext;

public final class ClickhouseSink implements Sink<Double> {
    private static final String INSERT = """
        INSERT INTO e2e_autonomy_operations_flink.e2e_autonomy_operations_flink_website_visit_growth
        VALUES (%s)
        """;

    private final String endpoint;

    public ClickhouseSink(String endpoint) {
        this.endpoint = endpoint;
    }

    @Override
    public SinkWriter<Double> createWriter(WriterInitContext context) {
        return new SinkWriter<>() {
            private final Connection connection = new Connection(endpoint);

            @Override
            public void write(Double rate, Context context) throws IOException, InterruptedException {
                connection.query(INSERT.formatted(rate));
            }

            @Override
            public void flush(boolean endOfInput) {
                // Each INSERT completes before write returns.
            }

            @Override
            public void close() {
                connection.close();
            }
        };
    }
}
