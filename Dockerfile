FROM docker.io/library/rust:1.100-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock build.rs openapi.yaml ./
COPY src ./src
COPY migrations ./migrations
COPY web ./web
RUN cargo build --release --locked --bin ringring

FROM docker.io/library/debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /app/target/release/ringring /usr/local/bin/ringring
ENV APP_ADDR=0.0.0.0:3000
ENV APP_OPEN_BROWSER=false
USER 10001:10001
EXPOSE 3000
ENTRYPOINT ["/usr/local/bin/ringring"]
