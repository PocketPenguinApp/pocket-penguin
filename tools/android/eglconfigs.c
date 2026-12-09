// Lists the EGL window configs with more than 8 bits per color channel (10-bit and float),
// with their alpha, depth, stencil and caveat, to see what a 10-bit window can ask for.
// Also prints the colorspace extensions. Usage: eglconfigs
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <stdio.h>

int main(void) {
    EGLDisplay d = eglGetDisplay(EGL_DEFAULT_DISPLAY);
    eglInitialize(d, NULL, NULL);
    const char *ext = eglQueryString(d, EGL_EXTENSIONS);
    printf("colorspace extensions:");
    for (const char *p = ext; p && *p;) {
        const char *e = p; while (*e && *e != ' ') e++;
        if (e - p > 13 && !__builtin_memcmp(p, "EGL_EXT_gl_co", 13)) printf(" %.*s", (int)(e - p), p);
        p = *e ? e + 1 : e;
    }
    printf("\n");
    EGLConfig cfgs[512]; EGLint n = 0;
    eglGetConfigs(d, cfgs, 512, &n);
    for (int i = 0; i < n; i++) {
        EGLint r, g, b, a, dep, st, surf, rt, cav, ct = EGL_COLOR_COMPONENT_TYPE_FIXED_EXT, id;
        eglGetConfigAttrib(d, cfgs[i], EGL_RED_SIZE, &r);
        if (r <= 8) continue;
        eglGetConfigAttrib(d, cfgs[i], EGL_GREEN_SIZE, &g);
        eglGetConfigAttrib(d, cfgs[i], EGL_BLUE_SIZE, &b);
        eglGetConfigAttrib(d, cfgs[i], EGL_ALPHA_SIZE, &a);
        eglGetConfigAttrib(d, cfgs[i], EGL_DEPTH_SIZE, &dep);
        eglGetConfigAttrib(d, cfgs[i], EGL_STENCIL_SIZE, &st);
        eglGetConfigAttrib(d, cfgs[i], EGL_SURFACE_TYPE, &surf);
        eglGetConfigAttrib(d, cfgs[i], EGL_RENDERABLE_TYPE, &rt);
        eglGetConfigAttrib(d, cfgs[i], EGL_CONFIG_CAVEAT, &cav);
        eglGetConfigAttrib(d, cfgs[i], EGL_COLOR_COMPONENT_TYPE_EXT, &ct);
        eglGetConfigAttrib(d, cfgs[i], EGL_CONFIG_ID, &id);
        EGLint conf; eglGetConfigAttrib(d, cfgs[i], EGL_CONFORMANT, &conf);
        printf("  surface_type %#x conformant %#x\n", surf, conf);
        printf("id %3d rgba %d%d%d%d depth %2d stencil %d window %d es3 %d caveat %#x %s\n", id, r, g, b, a, dep, st,
               !!(surf & EGL_WINDOW_BIT), !!(rt & EGL_OPENGL_ES3_BIT_KHR), cav, ct == EGL_COLOR_COMPONENT_TYPE_FLOAT_EXT ? "float" : "fixed");
    }
    return 0;
}
