# Builds from source; the result is one static program in an empty image.
FROM rust:1.100.1-alpine AS build
RUN apk add --no-cache build-base tzdata
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src ./src
COPY web ./web
RUN cargo build --release --locked

FROM scratch
COPY --from=build /src/target/release/sortwhale /sortwhale
# so dates read in your own time zone when TZ is set
COPY --from=build /usr/share/zoneinfo /usr/share/zoneinfo
ENTRYPOINT ["/sortwhale"]
