// hdr-bars: an HDR test window for the guest desktop. Five grey bars, PQ-encoded (BT.2100):
// 100, 203 (SDR white), 400, 600 and 1000 cd/m², with the surface tagged BT.2020 / PQ through
// wp_color_management_v1. On a screen showing HDR, the right-hand bars are brighter than the
// SDR-white one; on SDR they all clip to white from the second on. See docs/color.md.
//
// Build in the guest (needs gcc, wayland-scanner and wayland-protocols):
//   P=/usr/share/wayland-protocols
//   wayland-scanner client-header $P/stable/xdg-shell/xdg-shell.xml xdg-shell.h
//   wayland-scanner private-code  $P/stable/xdg-shell/xdg-shell.xml xdg-shell.c
//   wayland-scanner client-header $P/staging/color-management/color-management-v1.xml cm.h
//   wayland-scanner private-code  $P/staging/color-management/color-management-v1.xml cm.c
//   gcc -O2 -o hdr-bars hdr-bars.c xdg-shell.c cm.c -lwayland-client -lm
// Run in the session (WAYLAND_DISPLAY etc. set): ./hdr-bars [seconds]   (default 60)

#define _GNU_SOURCE
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

#include "cm.h"
#include "xdg-shell.h"

static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct xdg_wm_base *wm_base;
static struct wp_color_manager_v1 *color_manager;
static int width = 900, height = 900, configured, closed, description_ready = -1;

static void global(void *data, struct wl_registry *registry, uint32_t name, const char *interface,
                   uint32_t version) {
    if (!strcmp(interface, wl_compositor_interface.name))
        compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 4);
    else if (!strcmp(interface, wl_shm_interface.name))
        shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    else if (!strcmp(interface, xdg_wm_base_interface.name))
        wm_base = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
    else if (!strcmp(interface, wp_color_manager_v1_interface.name))
        color_manager = wl_registry_bind(registry, name, &wp_color_manager_v1_interface, 1);
}
static void global_remove(void *data, struct wl_registry *registry, uint32_t name) {}
static const struct wl_registry_listener registry_listener = {global, global_remove};

static void ping(void *data, struct xdg_wm_base *base, uint32_t serial) { xdg_wm_base_pong(base, serial); }
static const struct xdg_wm_base_listener wm_base_listener = {ping};

static void surface_configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    xdg_surface_ack_configure(surface, serial);
    configured = 1;
}
static const struct xdg_surface_listener xdg_surface_listener = {surface_configure};

static void toplevel_configure(void *data, struct xdg_toplevel *toplevel, int32_t w, int32_t h,
                               struct wl_array *states) {
    if (w > 0 && h > 0) {
        width = w;
        height = h;
    }
}
static void toplevel_close(void *data, struct xdg_toplevel *toplevel) { closed = 1; }
static const struct xdg_toplevel_listener toplevel_listener = {toplevel_configure, toplevel_close};

// The manager's capability events: not needed beyond knowing it exists.
static void cm_intent(void *d, struct wp_color_manager_v1 *m, uint32_t v) {}
static void cm_feature(void *d, struct wp_color_manager_v1 *m, uint32_t v) {}
static void cm_tf(void *d, struct wp_color_manager_v1 *m, uint32_t v) {}
static void cm_primaries(void *d, struct wp_color_manager_v1 *m, uint32_t v) {}
static void cm_done(void *d, struct wp_color_manager_v1 *m) {}
static const struct wp_color_manager_v1_listener color_manager_listener = {
    cm_intent, cm_feature, cm_tf, cm_primaries, cm_done};

static void description_failed(void *d, struct wp_image_description_v1 *desc, uint32_t cause,
                               const char *msg) {
    fprintf(stderr, "hdr-bars: image description failed (%u): %s\n", cause, msg);
    description_ready = 0;
}
static void description_ready_v1(void *d, struct wp_image_description_v1 *desc, uint32_t identity) {
    description_ready = 1;
}
static const struct wp_image_description_v1_listener description_listener = {
    description_failed, description_ready_v1};

// PQ (SMPTE ST 2084) encoding of an absolute luminance in cd/m².
static double pq(double nits) {
    const double m1 = 0.1593017578125, m2 = 78.84375, c1 = 0.8359375, c2 = 18.8515625, c3 = 18.6875;
    double y = pow(nits / 10000.0, m1);
    return pow((c1 + c2 * y) / (1 + c3 * y), m2);
}

static struct wl_buffer *draw(void) {
    static const double levels[] = {100, 203, 400, 600, 1000};
    int stride = width * 4, size = stride * height;
    int fd = memfd_create("hdr-bars", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, size) < 0) return NULL;
    uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    for (int x = 0; x < width; x++) {
        uint32_t v = (uint32_t)lround(pq(levels[x * 5 / width]) * 255.0);
        uint32_t pixel = 0xff000000u | v << 16 | v << 8 | v;
        for (int y = 0; y < height; y++) pixels[y * width + x] = pixel;
    }
    munmap(pixels, size);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, width, height, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    return buffer;
}

int main(int argc, char **argv) {
    int seconds = argc > 1 ? atoi(argv[1]) : 60;
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) {
        fprintf(stderr, "hdr-bars: no Wayland display\n");
        return 1;
    }
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &registry_listener, NULL);
    wl_display_roundtrip(display);
    if (!compositor || !shm || !wm_base) {
        fprintf(stderr, "hdr-bars: missing wl_compositor, wl_shm or xdg_wm_base\n");
        return 1;
    }
    if (!color_manager) {
        fprintf(stderr, "hdr-bars: the compositor has no wp_color_manager_v1\n");
        return 1;
    }
    xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
    wp_color_manager_v1_add_listener(color_manager, &color_manager_listener, NULL);
    wl_display_roundtrip(display);

    struct wl_surface *surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *xdg_surface = xdg_wm_base_get_xdg_surface(wm_base, surface);
    xdg_surface_add_listener(xdg_surface, &xdg_surface_listener, NULL);
    struct xdg_toplevel *toplevel = xdg_surface_get_toplevel(xdg_surface);
    xdg_toplevel_add_listener(toplevel, &toplevel_listener, NULL);
    xdg_toplevel_set_title(toplevel, "HDR bars");
    xdg_toplevel_set_app_id(toplevel, "hdr-bars");
    xdg_toplevel_set_fullscreen(toplevel, NULL);
    wl_surface_commit(surface);
    while (!configured && wl_display_dispatch(display) != -1) {}

    // BT.2020 primaries, PQ, mastered for 1000 cd/m² (HDR10).
    struct wp_color_management_surface_v1 *color_surface =
        wp_color_manager_v1_get_surface(color_manager, surface);
    struct wp_image_description_creator_params_v1 *creator =
        wp_color_manager_v1_create_parametric_creator(color_manager);
    wp_image_description_creator_params_v1_set_primaries_named(creator, WP_COLOR_MANAGER_V1_PRIMARIES_BT2020);
    wp_image_description_creator_params_v1_set_tf_named(creator, WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ);
    wp_image_description_creator_params_v1_set_mastering_luminance(creator, 1, 1000);
    wp_image_description_creator_params_v1_set_max_cll(creator, 1000);
    wp_image_description_creator_params_v1_set_max_fall(creator, 400);
    struct wp_image_description_v1 *description = wp_image_description_creator_params_v1_create(creator);
    wp_image_description_v1_add_listener(description, &description_listener, NULL);
    while (description_ready < 0 && wl_display_dispatch(display) != -1) {}
    if (description_ready != 1) return 1;
    wp_color_management_surface_v1_set_image_description(
        color_surface, description, WP_COLOR_MANAGER_V1_RENDER_INTENT_PERCEPTUAL);

    struct wl_buffer *buffer = draw();
    wl_surface_attach(surface, buffer, 0, 0);
    wl_surface_damage_buffer(surface, 0, 0, width, height);
    wl_surface_commit(surface);
    printf("hdr-bars: showing %dx%d for %d s\n", width, height, seconds);
    fflush(stdout);

    int drawn_width = width, drawn_height = height;
    time_t end = time(NULL) + seconds;
    while (!closed && time(NULL) < end) {
        wl_display_flush(display);
        wl_display_roundtrip(display);
        if (width != drawn_width || height != drawn_height) {
            wl_buffer_destroy(buffer);
            buffer = draw();
            drawn_width = width;
            drawn_height = height;
            wl_surface_attach(surface, buffer, 0, 0);
            wl_surface_damage_buffer(surface, 0, 0, width, height);
            wl_surface_commit(surface);
        }
        usleep(200000);
    }
    wl_display_disconnect(display);
    return 0;
}
