# fdroidserver for scripts/publish-fdroid-repo: a current release from PyPI, because older builds
# (e.g. the 2024 docker-executable-fdroidserver image) bundle an androguard that can't parse the
# resources of APKs built with current Android build tools ("res1 must be zero").
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
        python3 python3-venv openjdk-21-jdk-headless apksigner ca-certificates git \
    && rm -rf /var/lib/apt/lists/*
RUN python3 -m venv /opt/fdroid && /opt/fdroid/bin/pip install --no-cache-dir fdroidserver
ENV PATH=/opt/fdroid/bin:$PATH
WORKDIR /repo
