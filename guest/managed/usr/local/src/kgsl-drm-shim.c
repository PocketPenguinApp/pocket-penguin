/* KGSL-as-DRM shim for Local Desktop. drm.c is from DroidDeck (GPL-3.0),
 * tools/linuxfs/preload/drm.c at 8ebba02; the ioctl wrapper below replaces the hook
 * DroidDeck routes through its libblsession. /dev/kgsl-3d0 is bound at /dev/dri/renderD0,
 * so Mesa and KWin open it as a render node; KGSL has no GEM, so PRIME handles are
 * emulated as tokens for dma-buf fds. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/socket.h>
#include <sys/sysmacros.h>
#include <sys/syscall.h>
#include <sys/un.h>
#include <unistd.h>

#define MAX_HANDLES 4096

struct gem_close {
  uint32_t handle;
  uint32_t pad;
};
#define GEM_CLOSE _IOW('d', 0x09, struct gem_close)

struct drm_version {
  int version_major;
  int version_minor;
  int version_patchlevel;
  size_t name_len;
  char *name;
  size_t date_len;
  char *date;
  size_t desc_len;
  char *desc;
};
#define DRM_VERSION _IOWR('d', 0x00, struct drm_version)

struct handle_entry {
  uint32_t handle;
  int dma_fd;
  int drm_fd;
  /* Dumb buffers only (see dumb_create below): the allocation's size, and the fake mmap offset
   * handed to DRM_IOCTL_MODE_MAP_DUMB. Zero for handles that came in through PRIME import. */
  uint64_t size;
  uint64_t map_offset;
  /* Non-zero when the app allocated this buffer (see allocator_request): the app holds the gralloc
   * handle and must be told when the buffer is destroyed, or the memory stays allocated for the
   * rest of the session. */
  uint32_t buffer_id;
};

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static struct handle_entry handle_entries[MAX_HANDLES];

/* Defined with the dumb-buffer code below; release_handle needs it to tell the app that a buffer it
 * allocated is finished with. */
#define ALLOCATOR_OP_FREE 2u
static int allocator_request(uint32_t op, uint32_t width, uint32_t height, uint32_t id,
                             uint32_t *stride_out, uint32_t *size_out, uint32_t *id_out);
static uint32_t next_handle = 1;
static dev_t kgsl_dev;
static int kgsl_state;

static int is_kgsl(int fd) {
  struct stat st;
  pthread_mutex_lock(&lock);
  if (kgsl_state == 0) {
    kgsl_state = stat("/dev/kgsl-3d0", &st) == 0 ? 1 : -1;
    kgsl_dev = st.st_rdev;
  }
  pthread_mutex_unlock(&lock);
  return kgsl_state > 0 && fstat(fd, &st) == 0 && S_ISCHR(st.st_mode) && st.st_rdev == kgsl_dev;
}

static void *real(const char *name) {
  void *fn = dlsym(RTLD_NEXT, name);
  if (!fn) {
    errno = ENOSYS;
  }
  return fn;
}

static int same_file_description(int a, int b) {
  if (a == b) {
    return 1;
  }
#ifdef SYS_kcmp
  int saved_errno = errno;
  long ret = syscall(SYS_kcmp, getpid(), getpid(), 0  , a, b);
  errno = saved_errno;
  return ret == 0;
#else
  return 0;
#endif
}

static int find_handle_locked(int fd, uint32_t handle) {
  for (int i = 0; i < MAX_HANDLES; i++) {
    if (handle_entries[i].handle == handle &&
        same_file_description(handle_entries[i].drm_fd, fd)) {
      return i;
    }
  }
  return -1;
}

static uint32_t alloc_handle_locked(void) {
  for (int tries = 0; tries <= MAX_HANDLES; tries++) {
    uint32_t candidate = next_handle++;
    if (next_handle == 0) {
      next_handle = 1;
    }
    if (candidate == 0) {
      continue;
    }
    int used = 0;
    for (int i = 0; i < MAX_HANDLES; i++) {
      if (handle_entries[i].handle == candidate) {
        used = 1;
        break;
      }
    }
    if (!used) {
      return candidate;
    }
  }
  return 0;
}

int drmPrimeFDToHandle(int fd, int prime_fd, uint32_t *handle) {
  if (!is_kgsl(fd)) {
    int (*fn)(int, int, uint32_t *) = (int (*)(int, int, uint32_t *)) real("drmPrimeFDToHandle");
    return fn ? fn(fd, prime_fd, handle) : -ENOSYS;
  }
  int dup_fd = fcntl(prime_fd, F_DUPFD_CLOEXEC, 0);
  if (dup_fd < 0) {
    return -errno;
  }
  int ret = -ENOMEM;
  pthread_mutex_lock(&lock);
  for (int i = 0; i < MAX_HANDLES; i++) {
    if (handle_entries[i].handle == 0) {
      uint32_t token = alloc_handle_locked();
      if (!token) {
        break;
      }
      handle_entries[i].handle = token;
      handle_entries[i].dma_fd = dup_fd;
      handle_entries[i].drm_fd = fd;
      *handle = token;
      ret = 0;
      break;
    }
  }
  pthread_mutex_unlock(&lock);
  if (ret) {
    close(dup_fd);
  }
  return ret;
}

int drmPrimeHandleToFD(int fd, uint32_t handle, uint32_t flags, int *prime_fd) {
  if (!is_kgsl(fd)) {
    int (*fn)(int, uint32_t, uint32_t, int *) = (int (*)(int, uint32_t, uint32_t, int *)) real("drmPrimeHandleToFD");
    return fn ? fn(fd, handle, flags, prime_fd) : -ENOSYS;
  }
  int ret = -EINVAL;
  pthread_mutex_lock(&lock);
  int index = find_handle_locked(fd, handle);
  if (index >= 0) {
    *prime_fd = fcntl(handle_entries[index].dma_fd, F_DUPFD_CLOEXEC, 0);
    ret = *prime_fd < 0 ? -errno : 0;
  }
  pthread_mutex_unlock(&lock);
  return ret;
}

static int release_handle(int fd, uint32_t handle) {
  int found = 0;
  uint32_t buffer_id = 0;
  pthread_mutex_lock(&lock);
  int index = find_handle_locked(fd, handle);
  if (index >= 0) {
    close(handle_entries[index].dma_fd);
    buffer_id = handle_entries[index].buffer_id;
    handle_entries[index] = (struct handle_entry){0};
    found = 1;
  }
  pthread_mutex_unlock(&lock);
  /* Outside the lock: this talks to the app over a socket, and nothing else here may block on it. */
  if (buffer_id) {
    int spare = allocator_request(ALLOCATOR_OP_FREE, 0, 0, buffer_id, NULL, NULL, NULL);
    if (spare >= 0) {
      close(spare);
    }
  }
  return found;
}

int drmCloseBufferHandle(int fd, uint32_t handle) {
  if (!is_kgsl(fd)) {
    int (*fn)(int, uint32_t) = (int (*)(int, uint32_t)) real("drmCloseBufferHandle");
    return fn ? fn(fd, handle) : -ENOSYS;
  }
  return release_handle(fd, handle) ? 0 : -EINVAL;
}

__attribute__((visibility("hidden"))) int bl_drm_gem_close(int fd, unsigned long request, void *arg, int *rc) {
  if (request != GEM_CLOSE || !arg || !is_kgsl(fd)) {
    return 0;
  }
  if (release_handle(fd, ((struct gem_close *) arg)->handle)) {
    *rc = 0;
  } else {
    errno = EINVAL;
    *rc = -1;
  }
  return 1;
}

/* KGSL rejects DRM_IOCTL_VERSION, and Chromium's Wayland GPU process aborts on a render
 * node that won't report one (drm_render_node_handle.cc: "Can't get version for device").
 * libdrm asks twice, first for the string lengths, then with buffers; answer both. */
static void copy_version_string(const char *value, size_t *len, char *buf) {
  size_t n = strlen(value);
  if (buf && *len) {
    memcpy(buf, value, *len < n ? *len : n);
  }
  *len = n;
}

static int drm_version(int fd, unsigned long request, void *arg, int *rc) {
  if (request != DRM_VERSION || !arg || !is_kgsl(fd)) {
    return 0;
  }
  struct drm_version *v = arg;
  v->version_major = 1;
  v->version_minor = 0;
  v->version_patchlevel = 0;
  copy_version_string("kgsl", &v->name_len, v->name);
  copy_version_string("20260101", &v->date_len, v->date);
  copy_version_string("Qualcomm KGSL (Local Desktop shim)", &v->desc_len, v->desc);
  *rc = 0;
  return 1;
}

/* libdrm's drmIsMaster() asks DRM_IOCTL_AUTH_MAGIC, which a real render node refuses with
 * EACCES. KGSL answers ENOTTY instead, so libdrm takes the node for a primary one that this
 * process masters, and wlroots (labwc) then tries to lease it ("drmModeCreateLease failed")
 * instead of reopening it as a render node, and gets no allocator. Answer as a render node. */
struct drm_auth {
  unsigned int magic;
};
#define DRM_AUTH_MAGIC _IOW('d', 0x11, struct drm_auth)

static int drm_auth_magic(int fd, unsigned long request, int *rc) {
  if (request != DRM_AUTH_MAGIC || !is_kgsl(fd)) {
    return 0;
  }
  errno = EACCES;
  *rc = -1;
  return 1;
}

/* Dumb buffers, backed by memfd.
 *
 * Mesa's software KMS driver (kms_swrast, which is what Mesa picks for a render node with no
 * hardware driver) allocates its output buffers with DRM_IOCTL_MODE_CREATE_DUMB. KGSL has no such
 * ioctl, so the call failed with "KMS: DRM_IOCTL_MODE_CREATE_DUMB failed: Inappropriate ioctl for
 * device", and every compositor that allocates through DRM rather than wl_shm — KWin and mutter
 * among them — then found no usable render format and gave up. That, not the GPU, is why Plasma
 * Mobile showed a black screen on a phone whose Adreno Mesa has no entry for (2026-12-28).
 *
 * Why memfd and not something closer to the hardware: on that phone neither of the alternatives is
 * reachable. The real DRM nodes exist (/dev/dri/renderD128, mode 0666) but SELinux denies them to
 * apps, and /dev/dma_heap holds only vendor heaps (qcom,system, no plain "system") which are
 * likewise denied — the app cannot open either. A memfd needs no device, no permission and no
 * vendor cooperation, so it works on every Android version this app supports.
 *
 * The cost is that an exported buffer is a memfd rather than a dma-buf, so the app's compositor
 * cannot texture from it directly and has to map it. That is a copy per frame on a path that is
 * already rendering on the CPU, which is the right trade when the alternative is no desktop at all.
 * A zero-copy version would allocate through the app instead (AHardwareBuffer, which it already
 * uses for its own swapchain) and hand the fd back over a socket; that can replace the body of
 * dumb_create without changing anything above it. */
struct drm_mode_create_dumb {
  uint32_t height;
  uint32_t width;
  uint32_t bpp;
  uint32_t flags;
  uint32_t handle;
  uint32_t pitch;
  uint64_t size;
};
#define DRM_MODE_CREATE_DUMB _IOWR('d', 0xb2, struct drm_mode_create_dumb)

struct drm_mode_map_dumb {
  uint32_t handle;
  uint32_t pad;
  uint64_t offset;
};
#define DRM_MODE_MAP_DUMB _IOWR('d', 0xb3, struct drm_mode_map_dumb)

struct drm_mode_destroy_dumb {
  uint32_t handle;
  uint32_t pad;
};
#define DRM_MODE_DESTROY_DUMB _IOWR('d', 0xb4, struct drm_mode_destroy_dumb)

#define DRM_CAP_DUMB_BUFFER 0x1

/* Fake mmap offsets. A real driver returns an offset into the device's mmap space; we return one
 * that cannot collide with anything KGSL uses and carries the table index, so mmap() below can find
 * the memfd again. Page-aligned because mmap requires it. */
#define DUMB_OFFSET_BASE 0x1000000000ULL
#define DUMB_OFFSET_STRIDE 0x100000ULL

/* Buffers allocated by the app.
 *
 * A dumb buffer backed by a memfd is allocated and rendered into perfectly well, and then the
 * vendor EGL crashes inside its own code when the app's compositor imports it (SIGSEGV at a low
 * address in libGLESv2_adreno.so, 2026-12-28) — a memfd is not a graphics buffer, and the driver
 * does not say so, it dies. What the driver does import is gralloc memory, which only the app can
 * allocate (AHardwareBuffer). So ask it: the socket is in the directory the app and this guest
 * share, the reply carries the buffer's descriptor over SCM_RIGHTS, and the pixels end up in memory
 * the compositor can use with no copy at all. See src/android/ahb_allocator.rs.
 *
 * A guest running under an older app will not find the socket; dumb_create then falls back to a
 * memfd, which at least keeps allocation working for anything that only renders with the CPU. */
#define ALLOCATOR_SOCKET "/tmp/localdesktop-buffers"
#define ALLOCATOR_OP_ALLOC 1u

static int allocator_request(uint32_t op, uint32_t width, uint32_t height, uint32_t id,
                             uint32_t *stride_out, uint32_t *size_out, uint32_t *id_out) {
  struct sockaddr_un address;
  memset(&address, 0, sizeof(address));
  address.sun_family = AF_UNIX;
  strncpy(address.sun_path, ALLOCATOR_SOCKET, sizeof(address.sun_path) - 1);

  int sock = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
  if (sock < 0) {
    return -1;
  }
  if (connect(sock, (struct sockaddr *) &address, sizeof(address)) != 0) {
    close(sock);
    return -1;
  }

  uint32_t request[4] = {op, width, height, id};
  if (write(sock, request, sizeof(request)) != (ssize_t) sizeof(request)) {
    close(sock);
    return -1;
  }

  uint32_t reply[4] = {0, 0, 0, 0};
  struct iovec iov;
  iov.iov_base = reply;
  iov.iov_len = sizeof(reply);
  char space[CMSG_SPACE(sizeof(int))];
  memset(space, 0, sizeof(space));
  struct msghdr message;
  memset(&message, 0, sizeof(message));
  message.msg_iov = &iov;
  message.msg_iovlen = 1;
  message.msg_control = space;
  message.msg_controllen = sizeof(space);

  ssize_t got = recvmsg(sock, &message, 0);
  int received = -1;
  if (got == (ssize_t) sizeof(reply)) {
    struct cmsghdr *header = CMSG_FIRSTHDR(&message);
    if (header && header->cmsg_level == SOL_SOCKET && header->cmsg_type == SCM_RIGHTS &&
        header->cmsg_len == CMSG_LEN(sizeof(int))) {
      memcpy(&received, CMSG_DATA(header), sizeof(int));
    }
  }
  close(sock);

  if (got != (ssize_t) sizeof(reply) || reply[0] != 0) {
    if (received >= 0) {
      close(received);
    }
    return -1;
  }
  if (stride_out) {
    *stride_out = reply[1];
  }
  if (size_out) {
    *size_out = reply[2];
  }
  if (id_out) {
    *id_out = reply[3];
  }
  return received;
}

static int dumb_create(int fd, unsigned long request, void *arg, int *rc) {
  if (request != DRM_MODE_CREATE_DUMB || !arg || !is_kgsl(fd)) {
    return 0;
  }
  struct drm_mode_create_dumb *create = arg;
  if (!create->width || !create->height || !create->bpp) {
    errno = EINVAL;
    *rc = -1;
    return 1;
  }
  /* 64-byte stride alignment: what every Mesa software path expects, and what the Adreno driver
   * wants if a later version of this hands the buffer to the app instead. */
  uint64_t pitch = ((uint64_t) create->width * create->bpp + 7) / 8;
  pitch = (pitch + 63) & ~63ULL;
  uint64_t size = pitch * create->height;
  if (!size || pitch > 0xffffffffULL) {
    errno = EINVAL;
    *rc = -1;
    return 1;
  }

  /* Ask the app first. Only 32-bit pixels are offered, which is what the app allocates
   * (R8G8B8A8_UNORM) and what every compositor asks for here; anything else falls back. */
  int memfd = -1;
  uint32_t buffer_id = 0;
  if (create->bpp == 32) {
    uint32_t app_stride = 0, app_size = 0;
    int app_fd = allocator_request(ALLOCATOR_OP_ALLOC, create->width, create->height, 0,
                                   &app_stride, &app_size, &buffer_id);
    if (app_fd >= 0 && app_stride >= pitch && (uint64_t) app_size >= (uint64_t) app_stride * create->height) {
      memfd = app_fd;
      pitch = app_stride;
      size = app_size;
    } else if (app_fd >= 0) {
      /* A buffer that does not cover what was asked for is worse than none: the compositor would
       * read past it. Give it back and use a memfd. */
      close(app_fd);
      if (buffer_id) {
        int spare = allocator_request(ALLOCATOR_OP_FREE, 0, 0, buffer_id, NULL, NULL, NULL);
        if (spare >= 0) {
          close(spare);
        }
      }
      buffer_id = 0;
    }
  }

  if (memfd < 0) {
    buffer_id = 0;
    memfd = syscall(SYS_memfd_create, "localdesktop-dumb", MFD_CLOEXEC);
    if (memfd < 0) {
      *rc = -1;
      return 1;
    }
    if (ftruncate(memfd, (off_t) size) != 0) {
      int saved = errno;
      close(memfd);
      errno = saved;
      *rc = -1;
      return 1;
    }
  }
  int ret = -1;
  pthread_mutex_lock(&lock);
  for (int i = 0; i < MAX_HANDLES; i++) {
    if (handle_entries[i].handle == 0) {
      uint32_t token = alloc_handle_locked();
      if (!token) {
        break;
      }
      handle_entries[i].handle = token;
      handle_entries[i].dma_fd = memfd;
      handle_entries[i].drm_fd = fd;
      handle_entries[i].size = size;
      handle_entries[i].map_offset = DUMB_OFFSET_BASE + (uint64_t) i * DUMB_OFFSET_STRIDE;
      handle_entries[i].buffer_id = buffer_id;
      create->handle = token;
      create->pitch = (uint32_t) pitch;
      create->size = size;
      ret = 0;
      break;
    }
  }
  pthread_mutex_unlock(&lock);
  if (ret) {
    close(memfd);
    errno = ENOMEM;
    *rc = -1;
  } else {
    *rc = 0;
  }
  return 1;
}

static int dumb_map(int fd, unsigned long request, void *arg, int *rc) {
  if (request != DRM_MODE_MAP_DUMB || !arg || !is_kgsl(fd)) {
    return 0;
  }
  struct drm_mode_map_dumb *map = arg;
  pthread_mutex_lock(&lock);
  int index = find_handle_locked(fd, map->handle);
  int found = index >= 0 && handle_entries[index].map_offset != 0;
  if (found) {
    map->offset = handle_entries[index].map_offset;
  }
  pthread_mutex_unlock(&lock);
  if (!found) {
    errno = EINVAL;
    *rc = -1;
    return 1;
  }
  *rc = 0;
  return 1;
}

static int dumb_destroy(int fd, unsigned long request, void *arg, int *rc) {
  if (request != DRM_MODE_DESTROY_DUMB || !arg || !is_kgsl(fd)) {
    return 0;
  }
  if (release_handle(fd, ((struct drm_mode_destroy_dumb *) arg)->handle)) {
    *rc = 0;
  } else {
    errno = EINVAL;
    *rc = -1;
  }
  return 1;
}

/* mmap on the render node at an offset MAP_DUMB handed out maps that buffer's memfd. Everything
 * else — every other fd, every other offset — goes straight through, so this cannot disturb an
 * ordinary mapping.
 *
 * The real mmap is resolved in the constructor, not here: dlsym may allocate, allocation may mmap,
 * and resolving lazily inside this function would then call itself. If resolution ever fails we go
 * to the syscall directly rather than fail the mapping. */
static void *(*real_mmap)(void *, size_t, int, int, int, off_t);

static void *passthrough_mmap(void *addr, size_t length, int prot, int flags, int fd, off_t offset) {
  if (real_mmap) {
    return real_mmap(addr, length, prot, flags, fd, offset);
  }
  return (void *) syscall(SYS_mmap, addr, length, prot, flags, fd, offset);
}

void *mmap(void *addr, size_t length, int prot, int flags, int fd, off_t offset) {
  if (fd >= 0 && (uint64_t) offset >= DUMB_OFFSET_BASE && is_kgsl(fd)) {
    int memfd = -1;
    pthread_mutex_lock(&lock);
    for (int i = 0; i < MAX_HANDLES; i++) {
      if (handle_entries[i].handle != 0 && handle_entries[i].map_offset == (uint64_t) offset &&
          same_file_description(handle_entries[i].drm_fd, fd)) {
        memfd = handle_entries[i].dma_fd;
        break;
      }
    }
    pthread_mutex_unlock(&lock);
    if (memfd >= 0) {
      return passthrough_mmap(addr, length, prot, flags, memfd, 0);
    }
  }
  return passthrough_mmap(addr, length, prot, flags, fd, offset);
}

/* PRIME is emulated above (drmPrimeFDToHandle/drmPrimeHandleToFD over dmabufs), but KGSL
 * rejects DRM_IOCTL_GET_CAP, and wlroots' GBM allocator checks DRM_CAP_PRIME before using it
 * ("PRIME export not supported"). Report import and export; other capabilities go on (the
 * syncobj ones to kgsl-syncobj). */
struct drm_get_cap {
  uint64_t capability;
  uint64_t value;
};
#define DRM_GET_CAP _IOWR('d', 0x0c, struct drm_get_cap)
#define DRM_CAP_PRIME 0x5
#define DRM_PRIME_CAP_IMPORT 0x1
#define DRM_PRIME_CAP_EXPORT 0x2

static int drm_get_cap_prime(int fd, unsigned long request, void *arg, int *rc) {
  if (request != DRM_GET_CAP || !arg || !is_kgsl(fd)) {
    return 0;
  }
  struct drm_get_cap *cap = arg;
  /* Dumb buffers: Mesa's software KMS driver asks this before it will allocate, and the dumb
   * ioctls below answer for real, so say yes. Without it kms_swrast refuses the device outright
   * and a compositor that allocates through DRM has nothing to render into. */
  if (cap->capability == DRM_CAP_DUMB_BUFFER) {
    cap->value = 1;
    *rc = 0;
    return 1;
  }
  if (cap->capability != DRM_CAP_PRIME) {
    return 0;
  }
  cap->value = DRM_PRIME_CAP_IMPORT | DRM_PRIME_CAP_EXPORT;
  *rc = 0;
  return 1;
}

/* Turnip-KGSL allocates every shareable buffer (KWin's output buffers among them) from
 * /dev/dma_heap/system. Android's Adreno driver, in the Local Desktop app, can texture from
 * these buffers without copying them, but only when their last 8 KiB hold the metadata block it
 * keeps there in its own exports; the app writes that block (smithay patch,
 * GlesRenderer::import_dmabuf_shared). Give every allocation a page-aligned size plus those
 * 8 KiB, which nothing in the guest uses: buffers are described by offset and stride. */
struct dma_heap_alloc {
  uint64_t len;
  uint32_t fd;
  uint32_t fd_flags;
  uint64_t heap_flags;
};
#define DMA_HEAP_ALLOC _IOWR('H', 0x0, struct dma_heap_alloc)
#define ADRENO_METADATA_AREA 8192

static int is_dma_heap(int fd) {
  static int state;
  static dev_t heap_dev;
  struct stat st;
  if (state == 0) {
    state = stat("/dev/dma_heap/system", &st) == 0 ? 1 : -1;
    heap_dev = st.st_rdev;
  }
  /* All heaps share one major number. */
  return state > 0 && fstat(fd, &st) == 0 && S_ISCHR(st.st_mode) && major(st.st_rdev) == major(heap_dev);
}

static void pad_dma_heap_alloc(int fd, unsigned long request, void *arg) {
  if (request == DMA_HEAP_ALLOC && arg && is_dma_heap(fd)) {
    struct dma_heap_alloc *alloc = arg;
    alloc->len = ((alloc->len + 4095) & ~(uint64_t) 4095) + ADRENO_METADATA_AREA;
  }
}

static void drm_lock_before_fork(void) { pthread_mutex_lock(&lock); }
static void drm_unlock_after_fork(void) { pthread_mutex_unlock(&lock); }
static void drm_reset_after_fork(void) { pthread_mutex_init(&lock, NULL); }

__attribute__((constructor)) static void install_drm_fork_handlers(void) {
  pthread_atfork(drm_lock_before_fork, drm_unlock_after_fork, drm_reset_after_fork);
  /* Resolve mmap now, while nothing is mapping anything through us yet. */
  real_mmap = (void *(*)(void *, size_t, int, int, int, off_t)) real("mmap");
}

#include <stdarg.h>
int ioctl(int fd, unsigned long request, ...) {
  va_list ap;
  va_start(ap, request);
  void *arg = va_arg(ap, void *);
  va_end(ap);
  int rc;
  if (bl_drm_gem_close(fd, request, arg, &rc) || drm_version(fd, request, arg, &rc) ||
      drm_auth_magic(fd, request, &rc) || drm_get_cap_prime(fd, request, arg, &rc) ||
      dumb_create(fd, request, arg, &rc) || dumb_map(fd, request, arg, &rc) ||
      dumb_destroy(fd, request, arg, &rc)) {
    return rc;
  }
  pad_dma_heap_alloc(fd, request, arg);
  static int (*fn)(int, unsigned long, ...);
  if (!fn) {
    fn = (int (*)(int, unsigned long, ...)) dlsym(RTLD_NEXT, "ioctl");
  }
  return fn(fd, request, arg);
}
