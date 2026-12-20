FROM rust:slim-bookworm AS builder
WORKDIR /build
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates
COPY . .
RUN cargo build --locked --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl ffmpeg && rm -rf /var/lib/apt/lists/* && ffmpeg -hide_banner -encoders | grep -q libx264
WORKDIR /app
COPY --from=builder /build/target/release/jsrtv /usr/local/bin/jsrtv
COPY server/control/ server/control/
COPY site/ site/
COPY vendor/ vendor/
USER 1000:1000
CMD ["jsrtv"]
