# Build/test environment: Rust + ARMv7 musl cross target + qemu for smoke tests.
# Also used as the VS Code dev container (.devcontainer/devcontainer.json).
#
#   docker build -t bose-bridge-build .
#   docker run --rm -v "$PWD":/src -v bose-bridge-cache:/cache bose-bridge-build
#
FROM rust:1-bookworm

# ssh/scp + netcat + curl: reach the speaker from the container — deploy and
# ETAP on :17000 (ssh/nc), and its HTTP API on :8090 / the bridge on :8181 (curl).
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      gcc-arm-linux-gnueabi qemu-user file openssh-client netcat-openbsd curl \
 && rm -rf /var/lib/apt/lists/*

RUN rustup target add armv7-unknown-linux-musleabi \
 && rustup component add clippy rustfmt

ENV CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABI_LINKER=arm-linux-gnueabi-gcc \
    CARGO_TARGET_DIR=/cache/target

WORKDIR /src
CMD ["sh", "scripts/build.sh"]
