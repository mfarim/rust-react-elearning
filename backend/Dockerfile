# ---- build ----
FROM rust:1-bookworm AS build
WORKDIR /app
# Dependencies first, so code changes do not rebuild every crate.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && echo "" > src/lib.rs \
    && cargo build --release --locked || true
COPY src ./src
COPY migrations ./migrations
RUN touch src/main.rs src/lib.rs && cargo build --release --locked

# ---- runtime ----
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates tzdata wget \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system app && useradd --system --gid app --home /app app \
    && mkdir -p /app/storage/uploads && chown -R app:app /app
WORKDIR /app
COPY --from=build /app/target/release/rust-elearning-backend /usr/local/bin/rust-elearning-backend
# Exam schedules, deadlines and timestamps are stored as local wall-clock time, so the server must run in
# the school's time zone. Override with TZ (Asia/Makassar for WITA, Asia/Jayapura for WIT).
ENV TZ=Asia/Jakarta \
    STORAGE_UPLOAD_DIR=/app/storage/uploads
USER app:app
EXPOSE 8080
ENTRYPOINT ["rust-elearning-backend"]
