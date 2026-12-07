# The named pledge build context supplies local path dependencies.
FROM rust:1.98.1-bookworm@sha256:93ce27a88655056a51dbdd8f5f2d7ddc071c7b0070fb288a37b5a285fc83971e AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang perl && rm -rf /var/lib/apt/lists/*
WORKDIR /src/brokk-rs
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates/ crates/
RUN --mount=type=bind,from=pledge,target=/src/pledge,readonly \
    --mount=type=bind,from=playlet,target=/src/playlet,readonly \
    --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/brokk-rs/target \
    cargo build --locked -p brokkr && cp target/debug/brokkr /tmp/brokkr

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY --from=build /tmp/brokkr /usr/local/bin/brokkr
USER 65532:65532
ENTRYPOINT ["brokkr"]
CMD ["serve","/etc/brokkr/config.json"]
