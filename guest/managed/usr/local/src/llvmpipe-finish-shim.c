// llvmpipe-finish-shim: LD_PRELOAD that makes a CPU-rendered frame complete before the client
// commits it. Build in the guest like the shipped shims:
//   gcc -O2 -Wall -fPIC -shared -o llvmpipe-finish-shim.so llvmpipe-finish-shim.c -ldl
//
// # Why this exists
//
// A Wayland client must finish drawing before it commits. A GPU client gets that for free: the
// dmabuf it attaches carries the driver's implicit fence, and the consumer waits on it. llvmpipe
// attaches no fence — the pixels are written by CPU worker threads the kernel knows nothing about —
// so KWin's commit can overtake its own rasteriser, and this app then imports and displays memory
// that is still being filled. The screen shows the finished part above the unfinished part, split
// wherever the fill had reached, the boundary stepped in rasteriser tiles.
//
// Measured on the test phone (Adreno 850, no Turnip, everything on the CPU) on 2026-12-29 with the
// flat-frame detector in src/android/backend/wayland/frame_stats.rs: 15 of 101 full-screen frames
// arrived already torn (15%), 18 of 117 on a repeat. `LP_NUM_THREADS=0` took it to 0 of 70 — which
// proved the cause — but also threw away the parallelism: probed frames per two-second window fell
// from ~114 to 18.
//
// # Where the wait goes, and the three places it does not
//
// It goes immediately before the client's own `wl_surface.commit`, the one moment that means "this
// frame is finished" — the claim that is false here. libwayland's protocol requests are `static
// inline` wrappers, so there is no `wl_surface_commit` symbol to interpose; the real symbols are
// the marshalling entry points, and the opcode identifies the request.
//
// DroidDeck (GPL-3.0) used exactly this hook to diagnose the same class of bug and measured the
// wait at under 6 ms a frame. Their merge request !3004 then fixed it properly for *fenced* buffers
// by holding the whole commit until the dmabuf polls readable, and they record the unfenced
// case — ours — as the gap that approach cannot cover (their issue #3410): a buffer with no fence
// polls readable immediately, so there is nothing for a consumer to wait on. The wait has to happen
// on the producer side, which is here.
//
// Tried and rejected on 2026-12-29, all on hardware:
//   - `glFlush`: never called. KWin resolves GL through libepoxy, which dlopens libGLESv2 and looks
//     symbols up in that handle, so an LD_PRELOAD definition of a GL entry point is bypassed.
//   - a wrapper libGLESv2: impossible, it would need the real library as a dependency under the
//     same SONAME.
//   - `wl_display_flush`: deadlocks. Mesa's EGL calls it internally, so the hook re-entered itself
//     (black screen, and the app would not reopen); a depth guard fixed the recursion, and it then
//     deadlocked again as soon as a second client started, because KWin also flushes while
//     servicing other clients and blocking there inverts its locks. A socket flush is not a frame
//     boundary; a commit is.
//
// # Scope
//
// Preloaded only by the no-GPU branch of startplasmamobile-localdesktop, and this shim additionally
// refuses to wait in any process that is not KWin. guest/tools/kgsl-commit-wait.c (not shipped)
// hooked these same functions for the GPU path and crashed kactivitymanagerd and Brave: it was
// preloaded into every GPU client, and a program that carries its own libwayland or loads it in a
// local scope could call a hook whose RTLD_NEXT lookup found nothing. The `wayland_function`
// fallback below is that fix, kept verbatim. A session with a working GPU driver has real fences
// and never loads this.

#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wayland-client-core.h>
#include <wayland-util.h>

#define WL_SURFACE_COMMIT 6
#define WL_CLOSURE_MAX_ARGS 20  // libwayland's limit (wayland-private.h)

static void (*gl_finish)(void);
static void *(*egl_current_context)(void);
// -1 until the first commit: whether this process is one whose frames need the wait.
static int active = -1;

static void mark(const char *path) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0666);
    if (fd >= 0) {
        (void)!write(fd, "1\n", 2);
        close(fd);
    }
}

// KWin only. Children that inherit LD_PRELOAD through DBus activation must pass straight through.
static int in_kwin(void) {
    char comm[64] = {0};
    int fd = open("/proc/self/comm", O_RDONLY);
    if (fd < 0) {
        return 0;
    }
    ssize_t n = read(fd, comm, sizeof(comm) - 1);
    close(fd);
    return n > 0 && strstr(comm, "kwin") != NULL;
}

// The real libwayland function behind a hook. RTLD_NEXT only searches libraries in the global
// scope; programs that get libwayland through a dlopen()ed plugin (Qt's Wayland platform plugin,
// e.g. in kactivitymanagerd) have it in a local scope, where only a handle to the library itself
// finds it. Without this fallback the hook called NULL and crashed those programs.
static void *wayland_function(const char *name) {
    void *fn = dlsym(RTLD_NEXT, name);
    if (!fn) {
        void *library = dlopen("libwayland-client.so.0", RTLD_LAZY | RTLD_NOLOAD);
        if (library) {
            fn = dlsym(library, name);
            dlclose(library);
        }
    }
    if (!fn) {
        fprintf(stderr, "llvmpipe-finish-shim: %s not found\n", name);
        abort();
    }
    return fn;
}

static void resolve_gl(void) {
    if (active >= 0) {
        return;
    }
    active = in_kwin();
    if (!active) {
        return;
    }
    // Resolved by hand rather than interposed: epoxy's own lookups bypass LD_PRELOAD, but nothing
    // stops this shim from calling the real entry points itself.
    void *gles = dlopen("libGLESv2.so.2", RTLD_LAZY | RTLD_NOLOAD);
    if (!gles) {
        gles = dlopen("libGLESv2.so.2", RTLD_LAZY);
    }
    void *egl = dlopen("libEGL.so.1", RTLD_LAZY | RTLD_NOLOAD);
    if (!egl) {
        egl = dlopen("libEGL.so.1", RTLD_LAZY);
    }
    if (gles) {
        gl_finish = dlsym(gles, "glFinish");
    }
    if (egl) {
        egl_current_context = dlsym(egl, "eglGetCurrentContext");
    }
    mark(gl_finish ? "/tmp/llvmpipe-finish-shim.ready" : "/tmp/llvmpipe-finish-shim.no-glfinish");
}

// Runs before every marshalled request, and waits only before a wl_surface.commit.
static void before_request(struct wl_proxy *proxy, uint32_t opcode) {
    // Looked up at run time: this preload also loads into programs without libwayland (which never
    // reach this, as only libwayland's callers call the hooks).
    static const char *(*get_class)(struct wl_proxy *);
    if (opcode != WL_SURFACE_COMMIT) {
        return;
    }
    resolve_gl();
    if (!active || !gl_finish) {
        return;
    }
    if (!get_class) {
        get_class = (const char *(*)(struct wl_proxy *))wayland_function("wl_proxy_get_class");
    }
    // Opcode 6 means commit on wl_surface and something else on every other interface.
    if (strcmp(get_class(proxy), "wl_surface") != 0) {
        return;
    }
    // Only on a thread holding a GL context: KWin renders and commits on the same thread, and
    // glFinish without a current context is meaningless.
    if (!egl_current_context || egl_current_context()) {
        gl_finish();
    }
}

// Fills wl_argument values from a request's varargs, as libwayland does internally
// (wl_argument_from_va_list is private), so the request can go on to the array variant.
static void arguments_from_va_list(const char *signature, union wl_argument *args, int count,
                                   va_list ap) {
    int i = 0;
    for (const char *s = signature; *s && i < count; s++) {
        switch (*s) {
            case 'i': args[i++].i = va_arg(ap, int32_t); break;
            case 'u': args[i++].u = va_arg(ap, uint32_t); break;
            case 'f': args[i++].f = va_arg(ap, wl_fixed_t); break;
            case 's': args[i++].s = va_arg(ap, const char *); break;
            case 'o': args[i++].o = va_arg(ap, struct wl_object *); break;
            case 'n': args[i++].o = va_arg(ap, struct wl_object *); break;
            case 'a': args[i++].a = va_arg(ap, struct wl_array *); break;
            case 'h': args[i++].h = va_arg(ap, int32_t); break;
            default: break;  // '?' (nullable) and the version digits
        }
    }
}

static int argument_count(const char *signature) {
    int count = 0;
    for (const char *s = signature; *s; s++) {
        if (strchr("iufsonah", *s)) count++;
    }
    return count;
}

// wl_proxy_get_interface() only exists in newer libwayland; the class name is enough to find
// wl_surface, and the signature comes from the interface libwayland stores first in wl_proxy
// (struct wl_object { const struct wl_interface *interface; ... }).
static const struct wl_interface *proxy_interface(struct wl_proxy *proxy) {
    return *(const struct wl_interface *const *)proxy;
}

struct wl_proxy *wl_proxy_marshal_flags(struct wl_proxy *proxy, uint32_t opcode,
                                        const struct wl_interface *interface, uint32_t version,
                                        uint32_t flags, ...) {
    static struct wl_proxy *(*marshal_array_flags)(struct wl_proxy *, uint32_t,
                                                   const struct wl_interface *, uint32_t, uint32_t,
                                                   union wl_argument *);
    if (!marshal_array_flags) {
        marshal_array_flags = wayland_function("wl_proxy_marshal_array_flags");
    }
    before_request(proxy, opcode);
    const char *signature = proxy_interface(proxy)->methods[opcode].signature;
    union wl_argument args[WL_CLOSURE_MAX_ARGS];
    memset(args, 0, sizeof args);
    va_list ap;
    va_start(ap, flags);
    arguments_from_va_list(signature, args, argument_count(signature), ap);
    va_end(ap);
    return marshal_array_flags(proxy, opcode, interface, version, flags, args);
}

void wl_proxy_marshal(struct wl_proxy *proxy, uint32_t opcode, ...) {
    static void (*marshal_array)(struct wl_proxy *, uint32_t, union wl_argument *);
    if (!marshal_array) {
        marshal_array = wayland_function("wl_proxy_marshal_array");
    }
    before_request(proxy, opcode);
    const char *signature = proxy_interface(proxy)->methods[opcode].signature;
    union wl_argument args[WL_CLOSURE_MAX_ARGS];
    memset(args, 0, sizeof args);
    va_list ap;
    va_start(ap, opcode);
    arguments_from_va_list(signature, args, argument_count(signature), ap);
    va_end(ap);
    marshal_array(proxy, opcode, args);
}

// Requests that already come as arrays need no unpacking.
struct wl_proxy *wl_proxy_marshal_array_flags(struct wl_proxy *proxy, uint32_t opcode,
                                              const struct wl_interface *interface,
                                              uint32_t version, uint32_t flags,
                                              union wl_argument *args) {
    static struct wl_proxy *(*real_fn)(struct wl_proxy *, uint32_t, const struct wl_interface *,
                                       uint32_t, uint32_t, union wl_argument *);
    if (!real_fn) {
        real_fn = wayland_function("wl_proxy_marshal_array_flags");
    }
    before_request(proxy, opcode);
    return real_fn(proxy, opcode, interface, version, flags, args);
}
