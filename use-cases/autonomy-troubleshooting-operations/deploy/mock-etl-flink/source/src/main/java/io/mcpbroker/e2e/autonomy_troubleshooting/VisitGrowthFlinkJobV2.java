package io.mcpbroker.e2e.autonomy_troubleshooting;

import io.mcpbroker.e2e.autonomy_troubleshooting.sink.ClickhouseSink;
import io.mcpbroker.e2e.autonomy_troubleshooting.source.ClickhouseSource;
import java.util.regex.Pattern;
import org.apache.flink.streaming.api.environment.StreamExecutionEnvironment;

public final class VisitGrowthFlinkJobV2 {
    private static final Pattern VISIT_COUNT = Pattern.compile("[0-9]+|[0-9]{1,3}(?:,[0-9]{3})+");

    public static void main(String[] args) throws Exception {
        if (args.length != 1) {
            throw new IllegalArgumentException("Usage: VisitGrowthFlinkJobV2 <clickhouse-url>");
        }
        var environment = StreamExecutionEnvironment.getExecutionEnvironment();
        ClickhouseSource.read(environment, args[0])
            .map(snapshot -> ClickhouseSource.growthRate(snapshot, VisitGrowthFlinkJobV2::decodeVisits))
            .name("Normalize visits and calculate growth")
            .sinkTo(new ClickhouseSink(args[0]))
            .name("Write growth rate to ClickHouse");
        environment.execute("Website visit growth V2");
    }

    private static long decodeVisits(String value) {
        if (!VISIT_COUNT.matcher(value).matches()) {
            throw new IllegalArgumentException("Invalid visits count: " + value);
        }
        return Long.parseLong(value.replace(",", ""));
    }
}
