FROM rust:1.100-slim-trixie AS build
WORKDIR /build
RUN apt-get update && apt-get install -y --no-install-recommends cmake && rm -rf /var/lib/apt/lists/*
# Cargo resolves all workspace members against the root lockfile.
COPY Cargo.toml Cargo.lock ./
COPY src/lib.rs src/main.rs ./src/
COPY benches/session_resume.rs ./benches/
COPY crates/ ./crates/
COPY third_party/ ./third_party/
COPY relay/Cargo.toml ./relay/
COPY relay/src/ ./relay/src/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --locked --release -p praxis-relay

FROM debian:trixie-slim
RUN install -d -o 65532 -g 65532 -m 0700 /var/lib/praxis-relay \
    && printf '%s\n' 'bind = "0.0.0.0:43879"' 'state_dir = "/var/lib/praxis-relay"' > /etc/praxis-relay.toml
ENV PRAXIS_RELAY_CONFIG=/etc/praxis-relay.toml
COPY --from=build /build/target/release/praxis-relay /usr/local/bin/praxis-relay
USER 65532:65532
EXPOSE 43879 43881
ENTRYPOINT ["/usr/local/bin/praxis-relay"]
CMD ["serve"]
