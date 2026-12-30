# The build environment is F-Droid's own build server image, set up as the F-Droid recipe
# (fdroid/metadata/io.github.pocketpenguinapp.yml) sets it up: the same packages, NDK r27c at
# the path F-Droid installs it to, Rust from rust-toolchain.toml, and xbuild built as the recipe
# builds it. So the release APK built here is the one F-Droid builds from the same commit, which
# lets F-Droid publish it with our signature (reproducible builds; see docs/releasing.md).
FROM registry.gitlab.com/fdroid/fdroidserver:buildserver AS build

# The recipe's `sudo:` packages
RUN apt-get update && apt-get install -y --no-install-recommends \
        bison build-essential bzip2 curl gawk git libclang-dev libglib2.0-dev-bin meson \
        ninja-build patchelf pkg-config python3-packaging xz-utils unzip \
    && rm -rf /var/lib/apt/lists/*

# NDK r27c, where `fdroid build` puts the recipe's `ndk: r27c`
ARG NDK=android-ndk-r27c
ARG NDK_SHA256=59c2f6dc96743b5daf5d1626684640b20a6bd2b1d85b13156b90333741bad5cc
RUN curl -fsSL -o /tmp/ndk.zip https://dl.google.com/android/repository/$NDK-linux.zip \
    && echo "$NDK_SHA256  /tmp/ndk.zip" | sha256sum -c \
    && mkdir -p /opt/android-sdk/ndk && unzip -q /tmp/ndk.zip -d /opt/android-sdk/ndk \
    && mv /opt/android-sdk/ndk/$NDK /opt/android-sdk/ndk/27.2.12479018 && rm /tmp/ndk.zip
ENV ANDROID_HOME=/opt/android-sdk ANDROID_NDK_HOME=/opt/android-sdk/ndk/27.2.12479018

# Rust: rustup only; the toolchain comes from rust-toolchain.toml
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path \
        --profile minimal --default-toolchain none
ENV PATH=/root/.cargo/bin:$PATH

# Patched xbuild, as the recipe installs it
WORKDIR /app
COPY rust-toolchain.toml /app/
COPY ./patches/ /app/patches
RUN cargo install --locked --no-default-features --path patches/xbuild/xbuild

# Copy the Rust project files into the container
COPY . /app

# The Android half of the vendor-driver Vulkan bridge (external/MaliBridge): the server the guest's
# ICD forwards Vulkan calls to, which is the only way to reach this phone's own Adreno 850 driver —
# no released Mesa has a device entry for it (chip_id 44051431, gpu_id 6870), so Turnip answers
# VK_ERROR_INCOMPATIBLE_DRIVER and the desktop is stuck on llvmpipe (2026-12-28).
#
# Built but kept OUT of the APK by default. manifest.yaml's `runtime_libs: assets/libs` would make
# xbuild package anything copied there, and F-Droid's recipe does not initialise submodules, so its
# build of the same commit would lack these two libraries and the reproducible-build comparison in
# docs/releasing.md would fail. They are exported beside the APK instead; VKBRIDGE_IN_APK=1 is for a
# test build, and the step is skipped entirely when the submodule is not checked out.
ARG VKBRIDGE_IN_APK=0
RUN if [ -f external/MaliBridge/scripts/build-server-android.sh ]; then \
        scripts/build-vkbridge-server /out/vkbridge \
        && if [ "$VKBRIDGE_IN_APK" = 1 ]; then \
            cp /out/vkbridge/arm64-v8a/libvkbridge_server.so /out/vkbridge/arm64-v8a/libvkbridge_jni.so \
                assets/libs/arm64-v8a/; fi; \
    else echo 'external/MaliBridge is not checked out: the Vulkan bridge server is not built'; fi

# Persistent debug signing key, so rebuilt APKs can upgrade an installed one
COPY .signing/debug.keystore /root/.android/debug.keystore

# Compile the APKs (debug for development, unsigned release for publishing; sign either with
# scripts/sign-apk). The caches keep crates, Gradle and incremental build output between builds;
# the APK is copied out of the cached target dir so the artifact stage can export it.
#
# The APKs are deleted from that cache first, so what leaves this build is always what this build
# produced. Without that, a build whose sources are unchanged can skip packaging, leave the previous
# APK sitting in the cache and export it — which is how a VKBRIDGE_IN_APK=1 APK came back out of a
# build that had the flag off, bridge libraries included: byte-identical, down to the sha256. A
# release built after a test build would then carry the submodule's libraries without the recipe
# that declares them, failing the reproducible-build comparison in docs/releasing.md, and an
# installed APK could not be trusted to match the commit it claims. Also clear the staged jniLibs,
# so native libraries that are no longer in assets/libs cannot survive into the next package.
RUN --mount=type=cache,id=ld-cargo-registry,target=/root/.cargo/registry \
    --mount=type=cache,id=ld-cargo-git,target=/root/.cargo/git \
    --mount=type=cache,id=ld-gradle,target=/root/.gradle \
    --mount=type=cache,id=ld-target,target=/app/target \
    rm -f target/x/release/android/gradle/app/build/outputs/apk/debug/*.apk \
        target/x/release/android/gradle/app/build/outputs/apk/release/*.apk \
    && rm -rf target/x/release/android/gradle/app/src/main/jniLibs \
    && x build --release --platform android --arch arm64 --format apk \
    && mkdir -p /out/x/release/android/gradle/app/build/outputs/apk/debug \
        /out/x/release/android/gradle/app/build/outputs/apk/release \
    && cp target/x/release/android/gradle/app/build/outputs/apk/debug/app-debug.apk \
        /out/x/release/android/gradle/app/build/outputs/apk/debug/ \
    && cp target/x/release/android/gradle/app/build/outputs/apk/release/*.apk \
        /out/x/release/android/gradle/app/build/outputs/apk/release/

# Only the APK leaves the build, so `docker build --output` skips exporting the 10+ GB image
FROM scratch AS artifact
COPY --from=build /out /

