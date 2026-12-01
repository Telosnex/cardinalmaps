FROM rust:1.98-trixie AS build

# trace_ingest uses valinor's valinor-trace-report, which takes its version and dependencies
# from the valinor workspace's Cargo.toml. Give valinor/ as the build context of that name:
#   docker build --build-context valinor=../valinor .
WORKDIR /src/trace_ingest
COPY --from=valinor Cargo.toml /src/valinor/Cargo.toml
COPY --from=valinor valinor-trace-report /src/valinor/valinor-trace-report
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM debian:trixie-slim

# Parts are written to object storage over HTTPS, verified against the system roots.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/trace_ingest/target/release/trace_ingest /usr/local/bin/trace_ingest

USER 65534:65534
ENV TRACE_INGEST_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["trace_ingest"]
