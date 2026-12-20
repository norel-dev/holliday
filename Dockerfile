FROM rust:1-bookworm AS builder

RUN apt-get update \
	&& apt-get -y upgrade

COPY . /build

WORKDIR /build
RUN cargo build --release --locked

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends bash ca-certificates git \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /build/target/release/holliday /usr/local/bin/holliday

WORKDIR /app

ENTRYPOINT ["holliday"]
CMD ["--help"]
