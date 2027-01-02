# Everything in one container, with its own PostgreSQL, for small installations:
#   docker build -f deploy/all-in-one.Dockerfile -t biatec-feature/all-in-one .
# The programs are built as in rust.Dockerfile and web.Dockerfile: keep them in step.
FROM --platform=$BUILDPLATFORM rust:1.99-slim-bookworm AS build
ARG TARGETARCH
WORKDIR /src
RUN set -e; case "$TARGETARCH" in \
      amd64) triple=x86_64-unknown-linux-gnu gcc=x86-64-linux-gnu ;; \
      arm64) triple=aarch64-unknown-linux-gnu gcc=aarch64-linux-gnu ;; \
      *) echo "unsupported architecture $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    echo "$triple" > /triple; \
    rustup target add "$triple"; \
    dpkg --add-architecture "$TARGETARCH"; \
    apt-get update; \
    apt-get install -y --no-install-recommends pkg-config "libssl-dev:$TARGETARCH"; \
    if [ "$TARGETARCH" != "$(dpkg --print-architecture)" ]; then \
      apt-get install -y --no-install-recommends "gcc-$gcc" "libc6-dev-$TARGETARCH-cross"; \
    fi
# The driver for SQL Server uses OpenSSL.
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    PKG_CONFIG_ALLOW_CROSS=1 \
    PKG_CONFIG_PATH_aarch64_unknown_linux_gnu=/usr/lib/aarch64-linux-gnu/pkgconfig \
    PKG_CONFIG_PATH_x86_64_unknown_linux_gnu=/usr/lib/x86_64-linux-gnu/pkgconfig
COPY Cargo.toml Cargo.lock ./
COPY projects/engine projects/engine
COPY projects/engine-wasm projects/engine-wasm
COPY projects/proto projects/proto
COPY projects/signing projects/signing
COPY projects/control-plane projects/control-plane
COPY projects/edge projects/edge
# A member of the workspace, so Cargo wants it, though no image builds it.
COPY projects/provider-rust projects/provider-rust
# Both platforms build at the same time and must not unpack into the same cache.
RUN --mount=type=cache,target=/usr/local/cargo/registry,id=cargo-registry-$TARGETARCH \
    --mount=type=cache,target=/usr/local/cargo/git,id=cargo-git-$TARGETARCH \
    --mount=type=cache,target=/target,id=target-$TARGETARCH,sharing=locked \
    CARGO_TARGET_DIR=/target cargo build --release --locked --target "$(cat /triple)" \
    -p biatec-control-plane -p biatec-edge \
    && mkdir /out && cp "/target/$(cat /triple)/release/biatec-control-plane" "/target/$(cat /triple)/release/biatec-edge" /out/

FROM --platform=$BUILDPLATFORM node:24-alpine AS web
WORKDIR /src
COPY projects/admin-ui/package.json projects/admin-ui/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm npm ci --no-audit --no-fund
COPY projects/admin-ui ./
RUN npm run build

# The same major version of PostgreSQL as in database.yaml. Another one cannot read the data.
FROM postgres:17-bookworm AS system
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl jq nginx-light tini \
    && rm -rf /var/lib/apt/lists/* /usr/local/bin/gosu
COPY --from=build /out/ /usr/local/bin/
COPY --from=web /src/dist /usr/share/nginx/html
COPY deploy/nginx/security-headers.conf /etc/nginx/security-headers.conf
COPY deploy/nginx/admin-ui.conf.template deploy/all-in-one/nginx.conf deploy/all-in-one/pg_hba.conf /etc/all-in-one/
COPY --chmod=755 deploy/all-in-one/start.sh /usr/local/bin/all-in-one
COPY LICENSE NOTICE.md /
RUN sed 's/${API_UPSTREAM}/127.0.0.1:8081/' /etc/all-in-one/admin-ui.conf.template > /etc/all-in-one/admin-ui.conf \
    && install -d -o postgres -g postgres -m 700 /data

# Copied into an empty image: the one of PostgreSQL declares a volume of its own, which Docker
# would create for every container although nothing is stored in it.
FROM scratch
COPY --from=system / /
ENV PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/usr/lib/postgresql/17/bin \
    LANG=en_US.utf8 PG_MAJOR=17
USER 999:999
# The configuration of nginx has to work for the user that runs it.
RUN nginx -e stderr -t -q -c /etc/all-in-one/nginx.conf
VOLUME /data
# 8080: user interface and API. 8016: OFREP.
EXPOSE 8080 8016
HEALTHCHECK --interval=10s --timeout=5s --start-period=60s \
  CMD curl --noproxy '*' -fsS --fail-early -o /dev/null http://127.0.0.1:8080/healthz http://127.0.0.1:9100/readyz http://127.0.0.1:9101/readyz
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/all-in-one"]
