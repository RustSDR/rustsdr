# The `rustsdr` command line and web receiver.
#   docker build -t rustsdr .
#   docker run --rm -p 8073:8073 rustsdr                       (the demo radio)
#   docker run --rm --device /dev/bus/usb -p 8073:8073 rustsdr serve --device rtlsdr --listen 0.0.0.0:8073
# Listening on 0.0.0.0, the web receiver prints a link with its password token at start.
FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends libasound2-dev pkg-config && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release -p sdr-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends libasound2 ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/rustsdr /usr/local/bin/rustsdr
EXPOSE 8073
ENTRYPOINT ["rustsdr"]
CMD ["serve", "--device", "demo", "--listen", "0.0.0.0:8073"]
