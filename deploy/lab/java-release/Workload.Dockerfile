# Build from the modeler root with --build-context brokkr=../brokk-rs at the recorded guest revision.
FROM node:20-bookworm-slim AS node20
FROM node:24-bookworm-slim AS node24
FROM node:22-bookworm AS runner
WORKDIR /opt/actions
COPY --from=brokkr crates/worker/guest/package*.json ./
RUN npm ci --omit=dev --ignore-scripts
COPY --from=brokkr crates/worker/guest/job.mjs .
COPY deploy/lab/java-release/package-actions.sh deploy/lab/java-release/actions.lock.json /tmp/
RUN sh /tmp/package-actions.sh /tmp/actions.lock.json /opt/actions
FROM aquasec/trivy:0.69.3 AS scanner
FROM maven:3.9.11-eclipse-temurin-17
COPY --from=node20 /usr/local/bin/node /usr/local/bin/node20
COPY --from=node24 /usr/local/bin/node /usr/local/bin/node24
COPY --from=runner /usr/local/bin/node /usr/local/bin/node
COPY --from=runner /opt/actions /opt/actions
COPY --from=scanner /usr/local/bin/trivy /usr/local/bin/trivy
COPY examples/java-release/src /opt/demo/src
COPY examples/java-release/pom.xml /opt/demo/
RUN cd /opt/demo && mvn -B -Dmaven.repo.local=/opt/maven-repo package && rm -rf target
COPY deploy/lab/java-release/*.cjs /opt/actions/
COPY deploy/lab/java-release/artifact /usr/local/bin/artifact
ENTRYPOINT ["/usr/local/bin/node","/opt/actions/runner.cjs"]
