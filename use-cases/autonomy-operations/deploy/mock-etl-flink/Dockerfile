ARG FLINK_IMAGE=flink:2.2.2-java17
ARG JDK_IMAGE=eclipse-temurin:22.0.2_9-jdk-jammy
ARG REPAIR_IMAGE=python:3.12.12-slim-bookworm
ARG MAVEN_IMAGE=maven:3.9.9-eclipse-temurin-17

FROM ${JDK_IMAGE} AS jdk
FROM ${MAVEN_IMAGE} AS maven

# Apache's image supplies the Flink distribution and entrypoint.
FROM ${FLINK_IMAGE} AS runtime
COPY --from=jdk /opt/java/openjdk /opt/java/jdk-22
ENV JAVA_HOME=/opt/java/jdk-22
ENV PATH=${JAVA_HOME}/bin:${PATH}

FROM scratch AS starter
COPY source/pom.xml /project/pom.xml
COPY config/repair-request.md /project/repair-request.md
COPY source/src /project/src

FROM ${REPAIR_IMAGE} AS toolchain
COPY --from=jdk /opt/java/openjdk /opt/java/jdk-22
COPY --from=maven /usr/share/maven /opt/maven
ENV JAVA_HOME=/opt/java/jdk-22
ENV MAVEN_HOME=/opt/maven
ENV MAVEN_OPTS=-Dmaven.repo.local=/opt/maven-repository
ENV PATH=${JAVA_HOME}/bin:${MAVEN_HOME}/bin:${PATH}

FROM toolchain AS build
WORKDIR /job
COPY --from=starter /project/ ./
RUN --mount=type=secret,id=maven_settings,target=/root/.m2/settings.xml \
    mvn --batch-mode -Djob.version=v1 clean package

FROM toolchain AS repair
COPY --from=build /opt/maven-repository /opt/maven-repository
COPY --from=starter /project /fixture/project
COPY config/repair /fixture/repair

FROM runtime AS release
COPY --from=build /job/target/website-growth-v1.jar /opt/flink/usrlib/
