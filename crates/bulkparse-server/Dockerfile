# syntax=docker/dockerfile:1
# Build from the repository root:
#   docker build -f crates/bulkparse-server/Dockerfile \
#     --build-arg BULKPARSE_GIT_SHA=$(git rev-parse --short=12 HEAD) -t bulkparse-server .
# The builder matches the runtime's Debian 12 glibc.
FROM rust:1.96-slim-bookworm AS build
WORKDIR /src
COPY . .
ARG BULKPARSE_GIT_SHA=unknown
ENV BULKPARSE_GIT_SHA=${BULKPARSE_GIT_SHA}
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p bulkparse-server \
    && cp target/release/bulkparse-server /bulkparse-server

# Distroless: glibc and libgcc only, no shell or package manager, UID 65532.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /bulkparse-server /usr/local/bin/bulkparse-server
ENV BULKPARSE_HOST=0.0.0.0 \
    BULKPARSE_PORT=5003 \
    BULKPARSE_TMPDIR=/tmp
EXPOSE 5003
USER nonroot:nonroot
ENTRYPOINT ["/usr/local/bin/bulkparse-server"]
