# Combined image: nginx (frontend) + Rust backend (+ ffprobe) in one container.
# Build context is the repository root.

# ---------- Frontend build ----------
FROM node:22-alpine AS frontend
WORKDIR /app
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY frontend/ ./
RUN npm run build

# ---------- Backend build ----------
FROM rust:1-bookworm AS backend
WORKDIR /app
COPY backend/Cargo.toml backend/Cargo.lock backend/build.rs ./
# Pre-build dependencies with a stub main to leverage Docker layer caching.
RUN mkdir -p src && echo "fn main() {}" > src/main.rs && cargo build --release && rm -rf src
COPY backend/src ./src
COPY backend/migrations ./migrations
# 版本信息构建参数：仅在应用层编译前注入，不破坏上面的依赖缓存层
ARG GIT_SHA=unknown
ARG BUILD_TIME=unknown
ENV GYMEDIA_GIT_SHA=${GIT_SHA} GYMEDIA_BUILD_TIME=${BUILD_TIME}
RUN touch src/main.rs && cargo build --release

# ---------- ffprobe (minimal shared-library closure) ----------
# Alpine's ffmpeg build is much smaller than Debian's (no ICU/librsvg/lapack/LLVM deps):
# ~107 MB of libs instead of ~236 MB, and it runs on the Debian runtime via the musl loader.
FROM alpine:3.20 AS ffprobe
ARG APK_MIRROR=mirrors.aliyun.com
RUN sed -i "s|dl-cdn.alpinelinux.org|${APK_MIRROR}|g" /etc/apk/repositories \
    && apk add --no-cache ffmpeg \
    && mkdir -p /out/bin /out/lib \
    && cp /usr/bin/ffprobe /out/bin/ffprobe \
    && ldd /usr/bin/ffprobe | grep -oE '/[^ ()]+' | sort -u \
        | xargs -r -I{} cp -L {} /out/lib/ \
    && chmod 755 /out/bin/ffprobe

# ---------- Runtime ----------
FROM debian:bookworm-slim
ENV DEBIAN_FRONTEND=noninteractive TZ=Asia/Shanghai
# Use mirrors.aliyun.com by default for faster package downloads in mainland China.
ARG APT_MIRROR=mirrors.aliyun.com
RUN sed -i "s|deb.debian.org|${APT_MIRROR}|g" /etc/apt/sources.list.d/debian.sources \
    && apt-get -o Acquire::Retries=5 -o Acquire::http::Timeout=30 update \
    && apt-get install -y --no-install-recommends \
        -o Acquire::Retries=5 -o Acquire::http::Timeout=30 \
        ca-certificates curl nginx-light tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && rm -f /etc/nginx/sites-enabled/default \
    && mkdir -p /var/lib/nginx/body /var/lib/nginx/proxy /var/lib/nginx/fastcgi /var/lib/nginx/uwsgi /var/lib/nginx/scgi \
    && chown -R www-data:www-data /var/lib/nginx
WORKDIR /app
COPY --from=backend /app/target/release/gymedia-backend /usr/local/bin/gymedia-backend
COPY --from=ffprobe /out/bin/ffprobe /opt/ffprobe/bin/ffprobe
COPY --from=ffprobe /out/lib/ /opt/ffprobe/lib/
# Wrapper runs the musl-linked ffprobe with the musl loader from its private lib set (amd64 / arm64).
RUN LOADER="$(find /opt/ffprobe/lib -maxdepth 1 -type f -name 'ld-musl-*.so.1' | head -n1)" \
    && [ -n "$LOADER" ] \
    && printf '#!/bin/sh\nexec env LD_LIBRARY_PATH=/opt/ffprobe/lib %s /opt/ffprobe/bin/ffprobe "$@"\n' "$LOADER" > /usr/local/bin/ffprobe \
    && chmod +x /usr/local/bin/ffprobe
COPY --from=frontend /app/dist /usr/share/nginx/html
COPY docker/nginx.conf /etc/nginx/nginx.conf
COPY docker/entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh
EXPOSE 80 8099
ENTRYPOINT ["/entrypoint.sh"]
