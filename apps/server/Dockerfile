# Build a partir da raiz do repositório:
#   docker build -f apps/server/Dockerfile -t caffeine-server .
FROM rust:1-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p caffeine-server

FROM debian:stable-slim
COPY --from=build /src/target/release/caffeine-server /usr/local/bin/caffeine-server
ENV CAFFEINE_ADDR=0.0.0.0:8080
EXPOSE 8080
CMD ["caffeine-server"]
