# docker build -t wigwag . && docker run -p 127.0.0.1:3000:3000 -v wigwag:/data wigwag --demo
FROM rust:1.95-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake g++ make
# "measure" is what the numbers in the README were measured with. An empty value adds link-time optimization,
# which takes several times as long: docker build --build-arg BUILD= -t wigwag .
ARG BUILD=measure
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    ./scripts/build.sh $BUILD && cp target/release/wigwag /wigwag

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates ffmpeg && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 1000 --no-create-home wigwag && install -d -o wigwag -m 700 /data
COPY --from=build /wigwag /usr/local/bin/wigwag
USER wigwag
ENV WIGWAG_DATA=/data WIGWAG_LISTEN=0.0.0.0:3000
VOLUME /data
EXPOSE 3000
ENTRYPOINT ["wigwag"]
