package io.mcpbroker.e2e.autonomy_operations;

import io.mcpbroker.e2e.autonomy_operations.sink.ClickhouseSink;
import io.mcpbroker.e2e.autonomy_operations.source.ClickhouseSource;
import org.apache.flink.streaming.api.environment.StreamExecutionEnvironment;

public final class VisitGrowthFlinkJobV1 {

    public static void main(String[] args) throws Exception {
        if (args.length != 1) {
            throw new IllegalArgumentException("Usage: VisitGrowthFlinkJobV1 <clickhouse-url>");
        }
        var env = StreamExecutionEnvironment.getExecutionEnvironment();
        ClickhouseSource.read(env, args[0])
            .map(snapshot -> ClickhouseSource.growthRate(snapshot, VisitGrowthFlinkJobV1::decodeVisits))
            .name("Calculation visit growth (Defected)")
            .sinkTo(new ClickhouseSink(args[0]))
            .name("Sink growth rate to ClickHouse");
        env.execute("Website visit growth V1");
    }

    private static long decodeVisits(String value) {
        try {
            return Long.parseLong(value);
        } catch (NumberFormatException error) {
            throw new IllegalArgumentException(
                "VISIT_DELTA_TYPE_MISMATCH: visits contains a thousands separator. Normalize it before parsing.", error);
        }
    }
}
