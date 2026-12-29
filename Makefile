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
#
# VKBRIDGE_IN_APK=1 also packages the Vulkan bridge's Android server (external/MaliBridge) into the
# APK. Off by default: F-Droid's recipe does not initialise submodules, so its build of the same
# commit would be two libraries short and the reproducible-build check would fail. The libraries are
# built either way and exported to target/vkbridge/arm64-v8a.
build-docker: guest-overlay .signing/debug.keystore
	docker buildx inspect pocket-penguin >/dev/null 2>&1 || { \
		mem=$$(awk '/^MemTotal:/ {print int($$2 / 2)}' /proc/meminfo)k; \
		docker buildx create --name pocket-penguin --driver docker-container \
			--driver-opt memory=$$mem --driver-opt memory-swap=$$mem >/dev/null; }
	docker buildx build --builder pocket-penguin --build-arg VKBRIDGE_IN_APK=$(or $(VKBRIDGE_IN_APK),0) \
		--target artifact --output type=local,dest=./target .

# Every native library in assets/libs (PRoot, libxkbcommon, the audio stack and its AAudio sink),
# built from source (see scripts/build-native-libs) in a container with the NDK and build tools
# (tools/audio-stack/Dockerfile). Sources are cached under target/.
# The container may use at most half of this machine's memory (read at run time), so an
# over-hungry build (the sink links the whole crate with LTO) is killed instead of the desktop.
native-libs:
	docker build -q -t pocket-penguin-native-libs tools/audio-stack
	mkdir -p target
	mem=$$(awk '/^MemTotal:/ {print int($$2 / 2)}' /proc/meminfo)k; \
	docker run --rm --user "$$(id -u):$$(id -g)" --security-opt label=disable \
		--memory "$$mem" --memory-swap "$$mem" \
		-v "$(CURDIR):/repo" -w /repo pocket-penguin-native-libs scripts/build-native-libs
