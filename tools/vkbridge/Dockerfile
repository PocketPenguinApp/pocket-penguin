# Container for guest/build-vkbridge.sh: the aarch64 glibc cross toolchain that builds the Vulkan
# ICD the Linux guest loads (external/MaliBridge, client side). MaliBridge's own CI builds this
# target with Debian's gcc-aarch64-linux-gnu (.github/workflows/build.yml, linux-aarch64), so the
# toolchain here is the one upstream tests with rather than a clang of our own choosing.
#
# bookworm, not trixie: the ICD is a prebuilt binary dropped into somebody else's userland, so the
# oldest glibc it is linked against is a floor every guest has to clear. bookworm's 2.36 is below
# both bases this app installs (Arch Linux ARM and Fedora are far newer) and below the 2.38 ceiling
# upstream's own asset check enforces; trixie's 2.41 would make the floor higher than DroidDeck's
# published build and buy nothing.
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
        gcc-aarch64-linux-gnu libc6-dev-arm64-cross binutils-aarch64-linux-gnu \
        binutils make ca-certificates file locales \
    && rm -rf /var/lib/apt/lists/*
# en_US.UTF-8 because the glob order of client/*.c decides the order the sources are compiled in and
# therefore the bytes of the library; upstream builds and tests its releases with that locale
# (scripts/package-droiddeck-asset.sh), so ours is the same binary rather than a near-identical one.
RUN sed -i 's/^# en_US.UTF-8/en_US.UTF-8/' /etc/locale.gen && locale-gen en_US.UTF-8
ENV LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8
