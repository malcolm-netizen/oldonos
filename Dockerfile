# Builds everything from source: nqptp and shairport-sync with our patches, and the bridge. For amd64 and arm64.
#   (last stage) oldonos-alpine   the image, small, made of the two Alpine packages
#   --target oldonos              the same two packages for Debian, for running without a container
# the versions the patches were made for; every stage that uses them names them again, as Podman does not hand them on
ARG SPS_TAG=5.9
ARG NQPTP_TAG=1.2.9
ARG REV=5

FROM docker.io/library/debian:trixie-slim AS build
ARG SPS_TAG
ARG NQPTP_TAG

RUN apt-get update && apt-get upgrade -y && apt-get install --no-install-recommends -y \
      build-essential dpkg-dev apt-utils git autoconf automake libtool pkg-config \
      libpopt-dev libconfig-dev libasound2-dev avahi-daemon libavahi-client-dev \
      libssl-dev libsoxr-dev libplist-dev libsodium-dev uuid-dev libgcrypt-dev \
      xxd libplist-utils libavutil-dev libavcodec-dev libavformat-dev systemd-dev \
      ca-certificates

COPY packaging/patches /patches
RUN git clone --depth 1 -b ${NQPTP_TAG} https://github.com/mikebrady/nqptp.git /src/nqptp \
 && cd /src/nqptp && patch -p1 --fuzz=0 </patches/nqptp-late-timeline.patch \
 && patch -p1 --fuzz=0 </patches/nqptp-no-outbidding.patch \
 && patch -p1 --fuzz=0 </patches/nqptp-silent-sender.patch \
 && patch -p1 --fuzz=0 </patches/nqptp-change-offset.patch \
 && L=/pkg/nqptp/usr/share/oldonos/licenses/nqptp && mkdir -p $L && cp LICENSE $L/ \
 && tar -C /src --exclude=.git -czf $L/nqptp-${NQPTP_TAG}-patched-source.tar.gz nqptp \
 && cc -w -DCONFIG_FOR_LINUX -DVERSION='"test"' -DPACKAGE_VERSION='"test"' -I. -o /tmp/nqptp-test \
      /patches/nqptp-late-timeline-test.c debug.c general-utilities.c nqptp-utilities.c \
 && /tmp/nqptp-test \
 && autoreconf -fi && ./configure --prefix=/usr && make \
 && make install DESTDIR=/pkg/nqptp

RUN git clone --depth 1 -b ${SPS_TAG} https://github.com/mikebrady/shairport-sync.git /src/sps \
 && cd /src/sps && patch -p1 --fuzz=0 </patches/shairport-sync-anchor-clock.patch \
 && patch -p1 --fuzz=0 </patches/shairport-sync-timing-addresses.patch \
 && patch -p1 --fuzz=0 </patches/shairport-sync-position.patch \
 && patch -p1 --fuzz=0 </patches/shairport-sync-frames.patch \
 && patch -p1 --fuzz=0 </patches/shairport-sync-cover-leak.patch \
 && patch -p1 --fuzz=0 </patches/shairport-sync-volume-pipe.patch \
 && patch -p1 --fuzz=0 </patches/shairport-sync-pipe-commands.patch \
 && patch -p1 --fuzz=0 </patches/shairport-sync-model.patch \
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
ENV RUSTFLAGS="-C target-feature=-crt-static"
COPY Cargo.toml Cargo.lock /src/
COPY src /src/src
COPY packaging/crate-licenses.sh /
RUN cd /src && cargo build --release --locked && sh /crate-licenses.sh >/src/rust-libraries.txt
# the same for Debian, with its own C library
FROM docker.io/library/rust:1.85-slim-bookworm AS rust-debian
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
ARG FFMPEG_TAG=n8.1
RUN apk add --no-cache nasm
RUN git clone --depth 1 -b ${FFMPEG_TAG} https://github.com/FFmpeg/FFmpeg.git /src/ffmpeg && cd /src/ffmpeg \
 && ./configure --prefix=/usr --enable-static --disable-shared --disable-programs --disable-doc --disable-everything \
      --disable-autodetect --disable-avdevice --disable-avfilter --disable-swscale --disable-network \
      --enable-decoder=alac,aac,pcm_s16be --enable-small \
 && make -j"$(nproc)" && make install DESTDIR=/ffmpeg \
 && install -Dm 0644 COPYING.LGPLv2.1 -t /image/usr/share/oldonos/licenses/ffmpeg/

FROM alpine-tools AS alpine-nqptp
ARG NQPTP_TAG
COPY packaging/patches/nqptp-* /patches/
RUN git clone --depth 1 -b ${NQPTP_TAG} https://github.com/mikebrady/nqptp.git /src/nqptp && cd /src/nqptp \
 && for p in late-timeline no-outbidding silent-sender change-offset; do patch -p1 --fuzz=0 </patches/nqptp-$p.patch || exit 1; done \
 && L=/image/usr/share/oldonos/licenses/nqptp && mkdir -p $L && cp LICENSE $L/ \
 && tar -C /src --exclude=.git -czf $L/nqptp-${NQPTP_TAG}-patched-source.tar.gz nqptp \
 && cc -w -DCONFIG_FOR_LINUX -DVERSION='"test"' -DPACKAGE_VERSION='"test"' -I. -o /tmp/nqptp-test \
      /patches/nqptp-late-timeline-test.c debug.c general-utilities.c nqptp-utilities.c && /tmp/nqptp-test \
 && autoreconf -fi && ./configure --prefix=/usr && make && install -Dsm 0755 nqptp /image/usr/bin/nqptp

FROM alpine-tools AS alpine-shairport-sync
ARG SPS_TAG
RUN apk add --no-cache popt-dev libconfig-dev avahi-dev openssl-dev soxr-dev libplist-dev libplist-util libsodium-dev libgcrypt-dev \
      util-linux-dev
COPY --from=alpine-ffmpeg /ffmpeg/ /
COPY packaging/patches/shairport-sync-* /patches/
RUN git clone --depth 1 -b ${SPS_TAG} https://github.com/mikebrady/shairport-sync.git /src/sps && cd /src/sps \
 && for p in anchor-clock timing-addresses position frames cover-leak volume-pipe pipe-commands model; do patch -p1 --fuzz=0 </patches/shairport-sync-$p.patch || exit 1; done \
 && autoreconf -fi && LIBS="-lavutil -lm" ./configure --prefix=/usr --sysconfdir=/etc --with-airplay-2 --with-pipe --with-metadata --with-soxr \
      --with-avahi --with-ssl=openssl \
 && make -j"$(nproc)" && install -Dsm 0755 shairport-sync /image/usr/bin/shairport-sync \
 && install -Dm 0644 LICENSES -t /image/usr/share/oldonos/licenses/shairport-sync/

# two Alpine packages, as for Debian; they only serve the image below
# It starts from the receiver, as abuild looks up the libraries that one was linked to.
FROM alpine-shairport-sync AS apk-build
ARG SPS_TAG
ARG NQPTP_TAG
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
