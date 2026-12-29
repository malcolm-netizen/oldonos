# Builds everything from source: nqptp and shairport-sync with our patches, and the bridge. For amd64 and arm64.
#   (last stage) oldonos-alpine   the image, small, made of the two Alpine packages
#   --target oldonos              the same two packages for Debian, for running without a container
# The versions the patches were made for, and the commit each tag stood for then: if it stands for another one now, the build stops.
# Every stage that uses them names them again, as Podman does not hand them on.
ARG SPS_TAG=5.9
ARG SPS_COMMIT=43e54632377e80e9486aa09a9cadcc057bf50c3e
ARG NQPTP_TAG=1.2.9
ARG NQPTP_COMMIT=ab8fb67483411640fd7f1e193889482f2421c37c
ARG FFMPEG_TAG=n8.1
ARG FFMPEG_COMMIT=9047fa1b084f76b1b4d065af2d743df1b40dfb56
# of the package oldonos-airplay: raise it when only a patch changes
ARG REV=5

# the sources of others, once for both systems: fetched, compared and patched
FROM docker.io/library/alpine:3.23 AS source-tools
RUN apk add --no-cache git patch
COPY packaging/get-source.sh /
FROM source-tools AS source-nqptp
ARG NQPTP_TAG
ARG NQPTP_COMMIT
COPY packaging/patches/nqptp* /patches/
RUN sh /get-source.sh nqptp https://github.com/mikebrady/nqptp.git "${NQPTP_TAG}" "${NQPTP_COMMIT}"
FROM source-tools AS source-shairport-sync
ARG SPS_TAG
ARG SPS_COMMIT
COPY packaging/patches/shairport-sync* /patches/
RUN sh /get-source.sh shairport-sync https://github.com/mikebrady/shairport-sync.git "${SPS_TAG}" "${SPS_COMMIT}"
FROM source-tools AS source-ffmpeg
ARG FFMPEG_TAG
ARG FFMPEG_COMMIT
RUN sh /get-source.sh ffmpeg https://github.com/FFmpeg/FFmpeg.git "${FFMPEG_TAG}" "${FFMPEG_COMMIT}"

FROM docker.io/library/debian:trixie-slim AS build
ARG NQPTP_TAG

RUN echo 'Acquire::Retries "3";' >/etc/apt/apt.conf.d/80-retries \
 && apt-get update && apt-get upgrade -y && apt-get install --no-install-recommends -y \
      build-essential dpkg-dev apt-utils git autoconf automake libtool pkg-config \
      libpopt-dev libconfig-dev libasound2-dev avahi-daemon libavahi-client-dev \
      libssl-dev libsoxr-dev libplist-dev libsodium-dev uuid-dev libgcrypt-dev \
      xxd libplist-utils libavutil-dev libavcodec-dev libavformat-dev systemd-dev \
      ca-certificates

COPY --from=source-nqptp /src/nqptp /src/nqptp
COPY packaging/patches/nqptp-late-timeline-test.c /patches/
RUN cd /src/nqptp \
 && L=/pkg/nqptp/usr/share/oldonos/licenses/nqptp && mkdir -p $L && cp LICENSE $L/ \
 && tar -C /src --exclude=.git -czf $L/nqptp-${NQPTP_TAG}-patched-source.tar.gz nqptp \
 && cc -w -DCONFIG_FOR_LINUX -DVERSION='"test"' -DPACKAGE_VERSION='"test"' -I. -o /tmp/nqptp-test \
      /patches/nqptp-late-timeline-test.c debug.c general-utilities.c nqptp-utilities.c \
 && /tmp/nqptp-test \
 && autoreconf -fi && ./configure --prefix=/usr && make \
 && make install DESTDIR=/pkg/nqptp

COPY --from=source-shairport-sync /src/shairport-sync /src/sps
RUN cd /src/sps \
 && L=/pkg/shairport-sync/usr/share/oldonos/licenses/shairport-sync && mkdir -p $L && cp LICENSES $L/ \
 && autoreconf -fi \
 && ./configure --prefix=/usr --sysconfdir=/etc \
      --with-airplay-2 --with-pipe --with-stdout --with-metadata \
      --with-soxr --with-avahi --with-ssl=openssl \
 && make && make install DESTDIR=/pkg/shairport-sync

# two Debian packages, each can be built and updated alone: --target oldonos-bridge, --target oldonos-airplay
FROM docker.io/library/rust:1.85-alpine AS rust
RUN apk add --no-cache musl-dev
# not static: it loads the AAC encoder of the system, if there is one
ENV RUSTFLAGS="-C target-feature=-crt-static" CARGO_NET_RETRY=5
COPY Cargo.toml Cargo.lock /src/
COPY src /src/src
COPY packaging/crate-licenses.sh /
RUN cd /src && cargo build --release --locked && sh /crate-licenses.sh >/src/rust-libraries.txt
# the same for Debian, with its own C library
FROM docker.io/library/rust:1.85-slim-bookworm AS rust-debian
ENV CARGO_NET_RETRY=5
COPY Cargo.toml Cargo.lock /src/
COPY src /src/src
COPY packaging/crate-licenses.sh /
RUN cd /src && cargo build --release --locked && sh /crate-licenses.sh >/src/rust-libraries.txt
FROM docker.io/library/debian:trixie-slim AS oldonos-bridge-build
COPY --from=rust-debian /src/target/release/oldonos /usr/bin/
COPY packaging/debian /src/packaging/debian
COPY hooks /src/hooks
COPY LICENSE NOTICE.md /src/
COPY packaging/licenses/airconnect-MIT.txt /src/licenses/
COPY --from=rust-debian /src/rust-libraries.txt /src/licenses/
RUN bash /src/packaging/debian/mkdeb.sh
FROM scratch AS oldonos-bridge
COPY --from=oldonos-bridge-build /out-oldonos/ /
FROM build AS oldonos-airplay-build
ARG SPS_TAG
ARG NQPTP_TAG
ARG REV
COPY packaging/debian/mkdeb-airplay.sh /src/
RUN bash /src/mkdeb-airplay.sh "${SPS_TAG}" "${NQPTP_TAG}" "${REV}"
FROM scratch AS oldonos-airplay
COPY --from=oldonos-airplay-build /out-oldonos/ /
# both packages: --target oldonos
FROM scratch AS oldonos
COPY --from=oldonos-airplay-build /out-oldonos/ /
COPY --from=oldonos-bridge-build /out-oldonos/ /
# The receiver for Alpine, each program in a stage of its own: a change in one does not build the others again.
FROM docker.io/library/alpine:3.23 AS alpine-tools
RUN apk add --no-cache build-base git pkgconf autoconf automake libtool linux-headers xxd patch

# only the decoders shairport-sync asks for, linked into it
FROM alpine-tools AS alpine-ffmpeg
RUN apk add --no-cache nasm
COPY --from=source-ffmpeg /src/ffmpeg /src/ffmpeg
RUN cd /src/ffmpeg \
 && ./configure --prefix=/usr --enable-static --disable-shared --disable-programs --disable-doc --disable-everything \
      --disable-autodetect --disable-avdevice --disable-avfilter --disable-swscale --disable-network \
      --enable-decoder=alac,aac,pcm_s16be --enable-small \
 && make -j"$(nproc)" && make install DESTDIR=/ffmpeg \
 && install -Dm 0644 COPYING.LGPLv2.1 -t /image/usr/share/oldonos/licenses/ffmpeg/

FROM alpine-tools AS alpine-nqptp
ARG NQPTP_TAG
COPY --from=source-nqptp /src/nqptp /src/nqptp
COPY packaging/patches/nqptp-late-timeline-test.c /patches/
RUN cd /src/nqptp \
 && L=/image/usr/share/oldonos/licenses/nqptp && mkdir -p $L && cp LICENSE $L/ \
 && tar -C /src --exclude=.git -czf $L/nqptp-${NQPTP_TAG}-patched-source.tar.gz nqptp \
 && cc -w -DCONFIG_FOR_LINUX -DVERSION='"test"' -DPACKAGE_VERSION='"test"' -I. -o /tmp/nqptp-test \
      /patches/nqptp-late-timeline-test.c debug.c general-utilities.c nqptp-utilities.c && /tmp/nqptp-test \
 && autoreconf -fi && ./configure --prefix=/usr && make && install -Dsm 0755 nqptp /image/usr/bin/nqptp

FROM alpine-tools AS alpine-shairport-sync
RUN apk add --no-cache popt-dev libconfig-dev avahi-dev openssl-dev soxr-dev libplist-dev libplist-util libsodium-dev libgcrypt-dev \
      util-linux-dev
COPY --from=alpine-ffmpeg /ffmpeg/ /
COPY --from=source-shairport-sync /src/shairport-sync /src/sps
RUN cd /src/sps \
 && autoreconf -fi && LIBS="-lavutil -lm" ./configure --prefix=/usr --sysconfdir=/etc --with-airplay-2 --with-pipe --with-metadata --with-soxr \
      --with-avahi --with-ssl=openssl \
 && make -j"$(nproc)" && install -Dsm 0755 shairport-sync /image/usr/bin/shairport-sync \
 && install -Dm 0644 LICENSES -t /image/usr/share/oldonos/licenses/shairport-sync/

# two Alpine packages, as for Debian; they only serve the image below
# It starts from the receiver, as abuild looks up the libraries that one was linked to.
FROM alpine-shairport-sync AS apk-build
ARG SPS_TAG
ARG NQPTP_TAG
ARG REV
RUN apk add --no-cache abuild openssl
COPY --from=alpine-ffmpeg /image/ /image/
COPY --from=alpine-nqptp /image/ /image/
COPY --from=rust /src/target/release/oldonos /bridge/
COPY hooks /bridge/hooks
COPY LICENSE NOTICE.md /bridge/
COPY packaging/licenses /bridge/licenses
COPY --from=rust /src/rust-libraries.txt /bridge/licenses/
COPY packaging/alpine /work/alpine
RUN sh /work/alpine/build.sh

# both packages as an image: --target oldonos-alpine
FROM docker.io/library/alpine:3.23 AS oldonos-alpine
RUN --mount=type=bind,from=apk-build,source=/packages,target=/packages \
    cp /packages/keys/* /etc/apk/keys/ && apk upgrade --no-cache && apk add --no-cache -X /packages/alpine oldonos
COPY --chmod=0755 packaging/alpine/entrypoint.sh /usr/local/bin/entrypoint.sh
VOLUME ["/var/lib/oldonos"]
STOPSIGNAL SIGTERM
ENTRYPOINT ["/usr/local/bin/entrypoint.sh"]
CMD ["run"]
