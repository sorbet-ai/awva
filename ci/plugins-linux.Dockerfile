# SPDX-FileCopyrightText: 2026 Sorbet AI
# SPDX-License-Identifier: Apache-2.0
#
# The Linux jobs "plugins" and "app" of .github/workflows/ci.yml on a PC (ci/local.sh): the
# ubuntu-24.04 runner's OS with what those jobs install (their apt packages: the plugins' editor
# loads libX11, libxcb and xkbcommon at run time; the app's GPUI needs
# Fontconfig, Wayland, xkbcommon, XCB and Vulkan, and Mesa's software Vulkan draws its screenshots;
# CMake as on the runner image; the Rust of rust/rust-toolchain.toml), so ci/plugins.sh and
# ci/app.sh run here as they do there.
FROM ubuntu:24.04@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18
ARG CMAKE_VERSION=3.31.6
ARG CMAKE_SHA256=5a1133ff103c71eb5120e2cc3de922733e7d8a26a98ae716397e8676adb367bf
ARG RUSTUP_VERSION=1.28.2
ARG RUSTUP_SHA256=20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c
ARG RUST_VERSION=1.100.1
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      build-essential ca-certificates clang curl file git ninja-build pkg-config python3 unzip xz-utils \
      libx11-dev libx11-xcb1 libxkbcommon-x11-0 libcairo2-dev libfreetype-dev xvfb xauth libasound2-dev libgtk-3-dev \
      liblzma-dev libxi-dev \
      libstdc++-14-dev \
      libfontconfig-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libvulkan1 mesa-vulkan-drivers \
 && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL -o /tmp/cmake.tar.gz \
      "https://github.com/Kitware/CMake/releases/download/v${CMAKE_VERSION}/cmake-${CMAKE_VERSION}-linux-x86_64.tar.gz" \
 && echo "${CMAKE_SHA256}  /tmp/cmake.tar.gz" | sha256sum -c - \
 && tar -xzf /tmp/cmake.tar.gz -C /usr/local --strip-components=1 \
 && rm /tmp/cmake.tar.gz
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL -o /tmp/rustup-init "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/x86_64-unknown-linux-gnu/rustup-init" \
 && echo "${RUSTUP_SHA256}  /tmp/rustup-init" | sha256sum -c - \
 && chmod +x /tmp/rustup-init \
 && /tmp/rustup-init -y --no-modify-path --profile minimal --default-toolchain "${RUST_VERSION}" \
      --component rustfmt --component clippy --target thumbv7em-none-eabi \
 && rm /tmp/rustup-init \
 && chmod -R a+rwX /opt/rustup /opt/cargo
RUN git config --system --add safe.directory '*'
