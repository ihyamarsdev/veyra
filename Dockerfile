FROM node:24-alpine AS frontend
WORKDIR /src
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend .
RUN npm run build

FROM rust:1.100-slim-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake g++ make pkg-config && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY apps apps
COPY crates crates
COPY migrations migrations
COPY integrations/skills integrations/skills
COPY deploy/postgresql/grants.sql deploy/postgresql/
# Cached between builds, so a change compiles only what it touches. The binaries are copied out
# because a cache mount is not part of the image.
RUN --mount=type=cache,target=/src/target --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --release --locked --bins && mkdir /out && \
    cp target/release/veyra-api target/release/veyra-worker target/release/veyra-scheduler target/release/veyra-agent target/release/veyra /out/ && \
    mv /out/veyra /out/veyra-linux-$(dpkg --print-architecture)

# Goes into clusters: nothing but the agent. Build with --target agent.
FROM gcr.io/distroless/cc-debian13:nonroot AS agent
COPY --from=build /out/veyra-agent /usr/local/bin/
USER 65532
CMD ["veyra-agent"]

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /out/veyra-api /out/veyra-worker /out/veyra-scheduler /usr/local/bin/
COPY --from=frontend /src/dist /srv/frontend
# Pipelines fetch the command line from the server it talks to, so the two always fit.
COPY --from=build /out/veyra-linux-* /srv/frontend/cli/
ENV STATIC_DIR=/srv/frontend
USER 65532
CMD ["veyra-api"]
