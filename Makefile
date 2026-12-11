install-xbuild:
	cargo install --path ./patches/xbuild/xbuild --force

# BUILD_ID=<name> labels the build (see guest/build-overlay.sh).
guest-overlay:
	BUILD_ID=$(BUILD_ID) sh guest/build-overlay.sh

build: install-xbuild guest-overlay
	x build --release --platform android --arch arm64 --format apk

# A debug signing key kept between builds (gitignored), so a rebuilt debug APK installs over the
# last one without uninstalling (which would delete the app's Linux install). Created on first use.
.signing/debug.keystore:
	mkdir -p .signing
	docker run --rm --user "$$(id -u):$$(id -g)" -v "$(CURDIR)/.signing:/s:z" alvrme/alpine-android:android-30-jdk17 \
		sh -c 'keytool -genkeypair -keystore /s/debug.keystore -storepass android -keypass android \
			-alias androiddebugkey -dname "CN=Android Debug,O=Android,C=US" -keyalg RSA -keysize 2048 \
			-validity 10000 && chmod 644 /s/debug.keystore'

# Builds in its own BuildKit container, which may use at most half of this machine's memory
# (read when the builder is created): a release build links the whole app with LTO, and
# without a limit it can take all of the memory and freeze the computer.
build-docker: guest-overlay .signing/debug.keystore
	docker buildx inspect pocket-penguin >/dev/null 2>&1 || { \
		mem=$$(awk '/^MemTotal:/ {print int($$2 / 2)}' /proc/meminfo)k; \
		docker buildx create --name pocket-penguin --driver docker-container \
			--driver-opt memory=$$mem --driver-opt memory-swap=$$mem >/dev/null; }
	docker buildx build --builder pocket-penguin --target artifact --output type=local,dest=./target .

# The Android-side audio stack (glib, PipeWire, WirePlumber, the AAudio sink), built from
# source into assets/ (see tools/audio-stack/build.sh). Sources are cached in target/audio-stack.
audio-stack:
	docker build -q -t pocket-penguin-audio-stack tools/audio-stack
	mkdir -p target/audio-stack
	docker run --rm --user "$$(id -u):$$(id -g)" --security-opt label=disable \
		-v "$(CURDIR):/repo" -w /repo pocket-penguin-audio-stack \
		bash tools/audio-stack/build.sh /repo/target/audio-stack
