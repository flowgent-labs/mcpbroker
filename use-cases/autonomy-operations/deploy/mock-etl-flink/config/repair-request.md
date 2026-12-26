# Repair request: visit growth V2

Fix `VISIT_DELTA_TYPE_MISMATCH` after confirming it in the job logs and tracing it to `VisitGrowthFlinkJobV1.decodeVisits`.

Write a complete `VisitGrowthFlinkJobV2.java` in the same package. Keep V1 unchanged. Accept plain digits and correctly grouped thousands, reject malformed input, and preserve the existing ClickHouse source and sink. Emit `VISIT_GROWTH_V2_STARTED` from the repaired entry point so the startup can be verified in Cloud Logging.

Run `mvn -Djob.version=v2 clean package` to build the new V2 JAR. Upload it, apply the reviewed deployment through the Flink tool, and confirm the finished job, its logs, and the persisted growth rate before reporting the result.
