# Container for tools/audio-stack/build.sh (`make audio-stack`): Debian with meson, the NDK
# and Rust for the AAudio sink. F-Droid's build server runs the same script without it.
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
        gcc libc6-dev libglib2.0-dev-bin meson ninja-build pkg-config patchelf python3 \
        python3-packaging xz-utils bzip2 unzip git ca-certificates curl patch file binutils \
        libclang-dev bison gawk make \
    && rm -rf /var/lib/apt/lists/*
ARG NDK=android-ndk-r27c
ARG NDK_SHA256=59c2f6dc96743b5daf5d1626684640b20a6bd2b1d85b13156b90333741bad5cc
RUN curl -fsSL -o /tmp/ndk.zip https://dl.google.com/android/repository/$NDK-linux.zip \
    && echo "$NDK_SHA256  /tmp/ndk.zip" | sha256sum -c \
    && unzip -q /tmp/ndk.zip -d /opt && rm /tmp/ndk.zip
ENV ANDROID_NDK_HOME=/opt/$NDK
ARG RUST_VERSION=stable
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal \
        --default-toolchain $RUST_VERSION --target aarch64-linux-android \
    && chmod -R a+rwX /opt/cargo /opt/rustup
