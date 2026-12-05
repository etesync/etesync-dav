FROM rust:1-slim-bookworm AS build

# libsodium is built from source by libsodium-sys.
RUN apt-get update \
    && apt-get install -y --no-install-recommends make \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p etesync-dav \
    && cp target/release/etesync-dav /usr/local/bin/etesync-dav

FROM debian:bookworm-slim

RUN set -ex ;\
        apt-get update ;\
        apt-get install -y --no-install-recommends ca-certificates ;\
        rm -rf /var/lib/apt/lists/* ;\
        useradd etesync ;\
        mkdir -p /data ;\
        chown -R etesync: /data

COPY --from=build /usr/local/bin/etesync-dav /usr/local/bin/etesync-dav

ENV ETESYNC_DATA_DIR="/data" \
    ETESYNC_SERVER_HOSTS="0.0.0.0:37358,[::]:37358"

VOLUME /data
EXPOSE 37358

USER etesync

ENTRYPOINT ["etesync-dav"]
