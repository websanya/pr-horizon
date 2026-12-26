FROM --platform=$BUILDPLATFORM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS web
WORKDIR /src/web
COPY web/ ./
RUN npm ci && npx nuxt generate

FROM rust:1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f AS build
WORKDIR /src
RUN cargo install cargo-auditable --version 0.7.0 --locked
COPY . .
COPY --from=web /src/web/.output/public ./web/.output/public
RUN cargo auditable build --release --locked --bin pr-horizon \
    && install -D -m 0755 target/release/pr-horizon /out/pr-horizon \
    && install -d /out/data

FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /out/pr-horizon /usr/local/bin/pr-horizon
COPY --from=build --chown=65532:65532 /out/data /data
USER 65532:65532
VOLUME ["/data"]
EXPOSE 8787
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 CMD ["/usr/local/bin/pr-horizon", "--healthcheck"]
ENTRYPOINT ["/usr/local/bin/pr-horizon"]
