# PRTwin image: Rust control plane + Python data and replay plane (Kubernetes runtime, ZFS storage).
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --bin prtwin

FROM python:3.13-slim-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates git postgresql-client zfsutils-linux \
    && rm -rf /var/lib/apt/lists/*
COPY python /src/python
RUN python -m venv /opt/prtwin && /opt/prtwin/bin/pip install --no-cache-dir /src/python && rm -rf /src/python
COPY --from=build /src/target/release/prtwin /usr/local/bin/prtwin
ENV PATH="/opt/prtwin/bin:${PATH}"
WORKDIR /srv/prtwin
ENTRYPOINT ["prtwin"]
CMD ["serve"]
