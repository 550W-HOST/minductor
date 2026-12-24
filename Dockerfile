# syntax=docker/dockerfile:1

FROM eclipse-temurin:17-jdk-jammy AS build

ARG MINDUSTRY_VERSION=160.9
ARG SERVER_JAR_SHA256=426719062d280a3c5cef02a203ea37d708b829873ea8055877932e10a651839d

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*

RUN set -eux; \
    mkdir -p /opt/mindustry; \
    jar="/opt/mindustry/server-release.jar"; \
    curl -fsSL --retry 3 --connect-timeout 20 -o "$jar" \
      "https://github.com/Anuken/Mindustry/releases/download/v${MINDUSTRY_VERSION}/server-release.jar" \
      || curl -fsSL --retry 3 --connect-timeout 20 -o "$jar" \
        "https://gh-proxy.com/https://github.com/Anuken/Mindustry/releases/download/v${MINDUSTRY_VERSION}/server-release.jar"; \
    echo "${SERVER_JAR_SHA256}  ${jar}" | sha256sum -c -

WORKDIR /src
COPY mod /src/mod
RUN MINDUCTOR_SERVER_JAR=/opt/mindustry/server-release.jar \
    MINDUCTOR_JAVA_HOME="$JAVA_HOME" \
    bash mod/build.sh

FROM eclipse-temurin:17-jre-jammy

RUN mkdir -p /server/config/mods /state /opt/mindustry

COPY --from=build /opt/mindustry/server-release.jar /opt/mindustry/server-release.jar
COPY --from=build /src/mod/build/minductor-mod.jar /opt/mindustry/minductor-mod.jar
COPY LICENSE-GPL-3.0 /opt/mindustry/LICENSE-GPL-3.0
COPY scripts/docker-entrypoint.sh /usr/local/bin/mindustry-entrypoint
RUN chmod 0755 /usr/local/bin/mindustry-entrypoint

ENV MINDUCTOR_BIND=0.0.0.0 \
    MINDUCTOR_ADVERTISE_HOST=127.0.0.1 \
    MINDUCTOR_PORT=47600 \
    MINDUCTOR_DISCOVERY=/state/bridge.json \
    MINDUCTOR_MAP=fortress \
    MINDUCTOR_MODE=sandbox

EXPOSE 6567/tcp 6567/udp 47600/tcp

STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/mindustry-entrypoint"]
