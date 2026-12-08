# syntax=docker/dockerfile:1
#
# Image du serveur ki-chat. Une seule dépendance native, libopus, compilée
# en statique par ki-opus (CMake) pour le bot musique ; pas d'OpenSSL
# (rustls/ring). La compilation croisée tient donc en un compilateur C et
# CMake par architecture, et l'image finale embarque le binaire du serveur
# plus les trois outils du bot musique : yt-dlp, ffmpeg, deno (voir
# PLAN-MUSIQUE.md) — téléchargés au build, empreintes vérifiées.

# Le compilateur du dépôt (rust-toolchain.toml), et pas « rust:1 » : le
# serveur déployé était compilé par la dernière version sortie, que le
# client n'avait jamais vue. La forge vérifie que les deux restent égaux
# (.forgejo/workflows/serveur.yml) ; rust-toolchain.toml reste hors du
# contexte de build (.dockerignore), sinon rustup y installerait les cibles
# Windows et Android.
FROM --platform=$BUILDPLATFORM rust:1.100.0-slim-bookworm AS base
ARG TARGETPLATFORM
WORKDIR /src

# On compile *pour* l'architecture visée depuis la machine de build, plutôt
# que d'émuler un runner ARM en QEMU : quelques minutes contre une heure.
RUN set -eux; \
    case "$TARGETPLATFORM" in \
      linux/amd64) target=x86_64-unknown-linux-gnu ;; \
      linux/arm64) target=aarch64-unknown-linux-gnu ;; \
      *) echo "plateforme non prise en charge : $TARGETPLATFORM" >&2; exit 1 ;; \
    esac; \
    echo "$target" > /target; \
    rustup target add "$target"; \
    apt-get update; \
    apt-get install -y --no-install-recommends cmake make g++; \
    if [ "$target" = aarch64-unknown-linux-gnu ] && [ "$(uname -m)" != aarch64 ]; then \
      apt-get install -y --no-install-recommends gcc-aarch64-linux-gnu g++-aarch64-linux-gnu libc6-dev-arm64-cross; \
    fi; \
    rm -rf /var/lib/apt/lists/*
# libopus est du C, mais CMake veut aussi un compilateur C++ pour se
# configurer : g++ pour l'hôte, sa version croisée pour l'ARM.
# `.cargo/config.toml` pointe CMAKE vers le chemin Windows de la machine de
# développement ; sans `force`, une variable d'environnement l'emporte.
ENV CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc \
    CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++ \
    CMAKE=cmake

COPY . .

FROM base AS build
ARG TARGETPLATFORM

# `--locked` : l'image se construit avec le Cargo.lock du dépôt, sinon deux
# builds du même tag pourraient embarquer deux jeux de dépendances.
# Le binaire est sorti du cache dans le même RUN — un montage de cache
# n'existe plus à la couche suivante.
# Les caches portent l'architecture dans leur identifiant : sans ça, les deux
# variantes d'une image multi-plateforme se disputeraient le même dossier et
# se compileraient l'une après l'autre.
RUN --mount=type=cache,target=/usr/local/cargo/registry,id=ki-cargo-registry-$TARGETPLATFORM,sharing=locked \
    --mount=type=cache,target=/src/target,id=ki-cargo-target-$TARGETPLATFORM,sharing=locked \
    set -eux; \
    target="$(cat /target)"; \
    cargo build --release --locked -p ki-server --target "$target"; \
    cp "target/$target/release/ki-server" /ki-server

# Les outils du bot musique, par architecture. yt-dlp et deno publient des
# empreintes signées ; ffmpeg (BtbN) un fichier de sommes : on vérifie les
# trois, un téléchargement corrompu ou détourné fait échouer le build.
# ffmpeg suit une branche de version (`FFMPEG`), pas `master` : master
# changeait de comportement d'un build à l'autre — en novembre 2026, la
# coupe des clips retombait sur la trame clé d'avant et le son partait une
# seconde avant l'image. Une branche de version ne reçoit que des
# correctifs (dont ceux de sécurité : ffmpeg lit des fichiers envoyés par
# les membres). BtbN ne garde que les deux dernières : le jour où celle-ci
# disparaît, le build échoue au téléchargement et on monte d'un cran.
# `--platform=$BUILDPLATFORM` : les outils (curl, tar, unzip, sha256sum) tournent
# sur la machine de build native sans émulation QEMU, et téléchargent les binaires
# correspondant à $TARGETARCH.
FROM --platform=$BUILDPLATFORM debian:bookworm-slim AS outils
ARG TARGETARCH
ARG FFMPEG=9.1
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends curl ca-certificates xz-utils unzip; \
    rm -rf /var/lib/apt/lists/*; \
    mkdir -p /outils; cd /outils; \
    case "$TARGETARCH" in \
      amd64) yt=yt-dlp_linux; ff=linux64; deno=x86_64 ;; \
      arm64) yt=yt-dlp_linux_aarch64; ff=linuxarm64; deno=aarch64 ;; \
      *) echo "architecture non prise en charge : $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o yt-dlp "https://github.com/yt-dlp/yt-dlp/releases/latest/download/$yt"; \
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o SHA2-256SUMS "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS"; \
    grep " $yt\$" SHA2-256SUMS | sed "s| $yt\$| yt-dlp|" | sha256sum -c -; \
    ffa="ffmpeg-n$FFMPEG-latest-$ff-gpl-$FFMPEG.tar.xz"; \
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o ffmpeg.tar.xz "https://github.com/BtbN/FFmpeg-Builds/releases/latest/download/$ffa"; \
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o checksums.sha256 "https://github.com/BtbN/FFmpeg-Builds/releases/latest/download/checksums.sha256"; \
    grep " $ffa\$" checksums.sha256 | sed "s| $ffa\$| ffmpeg.tar.xz|" | sha256sum -c -; \
    tar -xJf ffmpeg.tar.xz --wildcards --strip-components=2 '*/bin/ffmpeg' '*/bin/ffprobe'; \
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o deno.zip "https://github.com/denoland/deno/releases/latest/download/deno-$deno-unknown-linux-gnu.zip"; \
    curl -fsSL --retry 5 --retry-delay 2 --retry-all-errors -o deno.zip.sha256sum "https://github.com/denoland/deno/releases/latest/download/deno-$deno-unknown-linux-gnu.zip.sha256sum"; \
    sed "s| .*| deno.zip|" deno.zip.sha256sum | sha256sum -c -; \
    unzip -q deno.zip deno; \
    chmod 0755 yt-dlp ffmpeg ffprobe deno; \
    rm -f ffmpeg.tar.xz deno.zip SHA2-256SUMS checksums.sha256 deno.zip.sha256sum

# Cible du filet Forgejo : les tests tournent sur l'architecture du runner,
# avec le même Rust et les mêmes outils vidéo que l'image du serveur.
FROM base AS tests
ARG TARGETPLATFORM
COPY --from=outils /outils/ffmpeg /outils/ffprobe /usr/local/bin/
RUN apt-get update && \
    apt-get install -y --no-install-recommends fonts-dejavu-core && \
    rm -rf /var/lib/apt/lists/*
RUN --mount=type=cache,target=/usr/local/cargo/registry,id=ki-cargo-registry-$TARGETPLATFORM,sharing=locked \
    --mount=type=cache,target=/src/target,id=ki-cargo-tests-$TARGETPLATFORM,sharing=locked \
    cargo test --locked -p ki-server -p ki-protocol

FROM debian:bookworm-slim
LABEL org.opencontainers.image.source=https://git.baws.fun/Drion/ki-chat \
      org.opencontainers.image.description="Serveur ki-chat : chat + relais vocal sur QUIC" \
      org.opencontainers.image.licenses=MIT

# curl ne sert qu'au HEALTHCHECK ; useradd, à ne pas tourner en root ;
# DejaVu Sans Bold, c'est la police du titre des exports de clips (drawtext) ;
# tini, le PID 1 (voir ENTRYPOINT).
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends curl fonts-dejavu-core tini; \
    rm -rf /var/lib/apt/lists/*; \
    useradd --system --uid 10001 --shell /usr/sbin/nologin kichat; \
    mkdir -p /data; \
    chown kichat:kichat /data

COPY --from=build /ki-server /usr/local/bin/ki-server
COPY --from=outils /outils/yt-dlp /outils/ffmpeg /outils/ffprobe /outils/deno /usr/local/bin/

ENV KI_HTTP_PORT=8080 \
    KI_UDP_PORT=9987 \
    KI_DATA_DIR=/data
# L'image que Watchtower suit (`ghcr.io/…-server:latest`), donnée par la CI
# pour la branche principale : le serveur la surveille et prévient les
# connectés avant chaque redémarrage (crates/server/src/relance.rs). Vide
# ailleurs : pas de veille.
ARG KI_IMAGE=""
ENV KI_IMAGE=$KI_IMAGE
# KI_TOKEN (code d'invitation) : au lancement, jamais en dur dans l'image.

# Comptes, historique, fichiers partagés, identité du serveur et clé privée
# TLS. Perdre ce volume, c'est perdre les comptes et changer d'identité aux
# yeux des clients.
VOLUME /data
USER kichat
EXPOSE 8080/tcp 9987/udp

# Sonde volontairement minimale : le port des fichiers répond. Le transport
# QUIC, lui, se surveille tout seul — le serveur s'arrête si son écoute meurt,
# et la politique de redémarrage du conteneur fait le reste.
#
# `-k` : le certificat est auto-signé, et la sonde parle au serveur sur sa
# boucle locale. Ce qu'on vérifie ici est qu'il répond, pas à qui l'on parle.
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
  CMD curl -fsSk "https://127.0.0.1:${KI_HTTP_PORT}/" || exit 1

# tini en PID 1 : il ramasse les processus orphelins — un yt-dlp ou un
# ffmpeg dont le parent direct est mort restait sinon à l'état de zombie
# jusqu'au redémarrage du conteneur — et relaie SIGTERM au serveur, qui
# s'arrête alors proprement (journal d'audit vidé, comptes écrits). Sans
# lui, c'est le serveur qui était le PID 1, sans personne pour ramasser.
ENTRYPOINT ["/usr/bin/tini", "--", "ki-server"]
