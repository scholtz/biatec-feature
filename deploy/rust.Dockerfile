# Builds one of the Rust services:
#   docker build -f deploy/rust.Dockerfile --build-arg PACKAGE=biatec-edge .
FROM --platform=$BUILDPLATFORM rust:1.99-slim-bookworm AS build
ARG TARGETARCH PACKAGE
WORKDIR /src
RUN case "$TARGETARCH" in \
      amd64) triple=x86_64-unknown-linux-gnu gcc=x86-64-linux-gnu ;; \
      arm64) triple=aarch64-unknown-linux-gnu gcc=aarch64-linux-gnu ;; \
      *) echo "unsupported architecture $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    echo "$triple" > /triple; \
    rustup target add "$triple"; \
    if [ "$TARGETARCH" != "$(dpkg --print-architecture)" ]; then \
      apt-get update && apt-get install -y --no-install-recommends "gcc-$gcc" "libc6-dev-$TARGETARCH-cross"; \
    fi
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc
COPY Cargo.toml Cargo.lock ./
COPY projects/engine projects/engine
COPY projects/proto projects/proto
COPY projects/signing projects/signing
COPY projects/control-plane projects/control-plane
COPY projects/edge projects/edge
# Both platforms build at the same time and must not unpack into the same cache.
RUN --mount=type=cache,target=/usr/local/cargo/registry,id=cargo-registry-$TARGETARCH \
    --mount=type=cache,target=/usr/local/cargo/git,id=cargo-git-$TARGETARCH \
    --mount=type=cache,target=/target,id=target-$TARGETARCH,sharing=locked \
    CARGO_TARGET_DIR=/target cargo build --release --locked --target "$(cat /triple)" -p "$PACKAGE" \
    && cp "/target/$(cat /triple)/release/$PACKAGE" /app

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /app /app
COPY LICENSE NOTICE.md /
USER 65532:65532
ENTRYPOINT ["/app"]
