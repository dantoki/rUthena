# syntax=docker/dockerfile:1
FROM rust:1-slim-trixie AS build
WORKDIR /src
COPY . .
# To use fewer cores: --build-arg CARGO_BUILD_JOBS=2
ARG CARGO_BUILD_JOBS
# The caches keep the compiled dependencies between builds. Cargo compares file
# times, and an unpacked older file would pass for unchanged, hence `touch`.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    find . -path ./target -prune -o -type f -exec touch {} + \
    && cargo build --profile dist --locked -p rudolf-server \
    && cp target/dist/rudolf /usr/local/bin/rudolf

FROM debian:trixie-slim
RUN useradd --system --uid 10001 --no-create-home rudolf
# compose.yaml puts conf, db, npc, rules and plugins here.
WORKDIR /rudolf
COPY --from=build /usr/local/bin/rudolf /usr/local/bin/rudolf
USER rudolf
EXPOSE 6900 6121 5121 8888
CMD ["rudolf"]
