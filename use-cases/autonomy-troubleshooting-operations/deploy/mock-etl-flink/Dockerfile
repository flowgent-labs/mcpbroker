ARG FLINK_IMAGE=flink:2.2.2-java17
ARG JDK_IMAGE=eclipse-temurin:22.0.2_9-jdk-jammy

FROM ${JDK_IMAGE} AS jdk

# Apache's image supplies the Flink distribution and entrypoint.
FROM ${FLINK_IMAGE} AS runtime
COPY --from=jdk /opt/java/openjdk /opt/java/jdk-22
ENV JAVA_HOME=/opt/java/jdk-22
ENV PATH=${JAVA_HOME}/bin:${PATH}

FROM runtime AS build
WORKDIR /job
COPY source/src/main/java/ ./src/
RUN find src -name '*.java' > sources.txt \
    && javac --release 22 -classpath '/opt/flink/lib/*' -d classes @sources.txt \
    && job_package=io/mcpbroker/e2e/autonomy_troubleshooting \
    && for version in 1 2; do \
        jar --create --file "/job/website-growth-v${version}.jar" \
            --main-class "io.mcpbroker.e2e.autonomy_troubleshooting.VisitGrowthFlinkJobV${version}" \
            -C classes "$job_package/source" -C classes "$job_package/sink" \
            -C classes "$job_package/VisitGrowthFlinkJobV${version}.class" || exit; \
    done

FROM runtime
COPY --from=build /job/website-growth-v*.jar /opt/flink/usrlib/
