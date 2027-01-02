/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * The program that bench_compare.py shows under every compositor.
 *
 *   first_window stamp FILE COMMAND...         write the time to FILE, then become COMMAND
 *   first_window show DIRECTORY SECONDS RUNS   wait for a compositor's socket in DIRECTORY, open a window, and say when
 *                                              its first picture was on the screen; then measure RUNS round trips
 *
 * Both times come from CLOCK_MONOTONIC, so their difference is the time from the start of a compositor until a person
 * sees a window in it.
 */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#include <wayland-client.h>

#include "fractional-scale-v1.h"
#include "presentation-time.h"
#include "xdg-shell.h"

#define WIDTH 640
#define HEIGHT 360
#define NS_PER_S 1000000000LL
#define WARMUP 100

struct window {
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct xdg_wm_base *shell;
    struct wp_presentation *presentation;
    struct wp_fractional_scale_manager_v1 *scales;
    struct wl_output *output;
    struct wl_surface *surface;
    struct xdg_surface *xdg;
    struct xdg_toplevel *toplevel;
    struct wl_buffer *buffer;
    clockid_t clock;
    int width, height;
    int mode_width, mode_height, mode_mhz;
    double scale;
    bool closed;
    int64_t shown; /* CLOCK_MONOTONIC in ns */
    const char *source;
};

static int64_t now_on(clockid_t clock)
{
    struct timespec t;
    if (clock_gettime(clock, &t) != 0) {
        perror("clock_gettime");
        exit(1);
    }
    return t.tv_sec * NS_PER_S + t.tv_nsec;
}

static void draw(struct window *w);

static void feedback_output(void *data, struct wp_presentation_feedback *feedback, struct wl_output *output)
{
    (void)data, (void)feedback, (void)output;
}

static void feedback_presented(void *data, struct wp_presentation_feedback *feedback, uint32_t sec_hi, uint32_t sec_lo,
                               uint32_t nsec, uint32_t refresh, uint32_t seq_hi, uint32_t seq_lo, uint32_t flags)
{
    struct window *w = data;
    (void)refresh, (void)seq_hi, (void)seq_lo, (void)flags;
    int64_t at = (int64_t)(((uint64_t)sec_hi << 32) + sec_lo) * NS_PER_S + nsec;
    if (w->clock != CLOCK_MONOTONIC)
        at += now_on(CLOCK_MONOTONIC) - now_on(w->clock);
    if (!w->shown) {
        w->shown = at;
        w->source = "presentation";
    }
    wp_presentation_feedback_destroy(feedback);
}

static void feedback_discarded(void *data, struct wp_presentation_feedback *feedback)
{
    struct window *w = data;
    wp_presentation_feedback_destroy(feedback);
    if (!w->shown)
        draw(w); /* this picture never was on the screen: show another one */
}

static const struct wp_presentation_feedback_listener feedback_listener = {
    .sync_output = feedback_output, .presented = feedback_presented, .discarded = feedback_discarded};

static void frame_done(void *data, struct wl_callback *callback, uint32_t time)
{
    struct window *w = data;
    (void)time;
    wl_callback_destroy(callback);
    if (!w->shown) {
        w->shown = now_on(CLOCK_MONOTONIC);
        w->source = "frame callback";
    }
}

static const struct wl_callback_listener frame_listener = {.done = frame_done};

static void draw(struct window *w)
{
    if (w->presentation) {
        struct wp_presentation_feedback *feedback = wp_presentation_feedback(w->presentation, w->surface);
        wp_presentation_feedback_add_listener(feedback, &feedback_listener, w);
    } else {
        struct wl_callback *callback = wl_surface_frame(w->surface);
        wl_callback_add_listener(callback, &frame_listener, w);
    }
    wl_surface_attach(w->surface, w->buffer, 0, 0);
    wl_surface_damage_buffer(w->surface, 0, 0, WIDTH, HEIGHT);
    wl_surface_commit(w->surface);
}

static void presentation_clock(void *data, struct wp_presentation *presentation, uint32_t id)
{
    struct window *w = data;
    (void)presentation;
    w->clock = (clockid_t)id;
}

static const struct wp_presentation_listener presentation_listener = {.clock_id = presentation_clock};

static void shell_ping(void *data, struct xdg_wm_base *shell, uint32_t serial)
{
    (void)data;
    xdg_wm_base_pong(shell, serial);
}

static const struct xdg_wm_base_listener shell_listener = {.ping = shell_ping};

static void surface_configure(void *data, struct xdg_surface *xdg, uint32_t serial)
{
    struct window *w = data;
    xdg_surface_ack_configure(xdg, serial);
    if (!w->shown)
        draw(w); /* a program answers every configure with a picture, until one was shown */
}

static const struct xdg_surface_listener surface_listener = {.configure = surface_configure};

static void toplevel_configure(void *data, struct xdg_toplevel *toplevel, int32_t width, int32_t height, struct wl_array *states)
{
    struct window *w = data;
    (void)toplevel, (void)states;
    w->width = width;
    w->height = height;
}

static void toplevel_close(void *data, struct xdg_toplevel *toplevel)
{
    struct window *w = data;
    (void)toplevel;
    w->closed = true;
}

static void toplevel_bounds(void *data, struct xdg_toplevel *toplevel, int32_t width, int32_t height)
{
    (void)data, (void)toplevel, (void)width, (void)height;
}

static void toplevel_capabilities(void *data, struct xdg_toplevel *toplevel, struct wl_array *capabilities)
{
    (void)data, (void)toplevel, (void)capabilities;
}

static const struct xdg_toplevel_listener toplevel_listener = {.configure = toplevel_configure,
                                                               .close = toplevel_close,
                                                               .configure_bounds = toplevel_bounds,
                                                               .wm_capabilities = toplevel_capabilities};

static void scale_preferred(void *data, struct wp_fractional_scale_v1 *scale, uint32_t part)
{
    struct window *w = data;
    (void)scale;
    w->scale = part / 120.0;
}

static const struct wp_fractional_scale_v1_listener scale_listener = {.preferred_scale = scale_preferred};

static void output_geometry(void *data, struct wl_output *output, int32_t x, int32_t y, int32_t width, int32_t height,
                            int32_t subpixel, const char *make, const char *model, int32_t transform)
{
    (void)data, (void)output, (void)x, (void)y, (void)width, (void)height;
    (void)subpixel, (void)make, (void)model, (void)transform;
}

static void output_mode(void *data, struct wl_output *output, uint32_t flags, int32_t width, int32_t height, int32_t mhz)
{
    struct window *w = data;
    (void)output;
    if (flags & WL_OUTPUT_MODE_CURRENT) {
        w->mode_width = width;
        w->mode_height = height;
        w->mode_mhz = mhz;
    }
}

static void output_done(void *data, struct wl_output *output)
{
    (void)data, (void)output;
}

static void output_scale(void *data, struct wl_output *output, int32_t factor)
{
    struct window *w = data;
    (void)output;
    if (!w->scales)
        w->scale = factor;
}

static const struct wl_output_listener output_listener = {
    .geometry = output_geometry, .mode = output_mode, .done = output_done, .scale = output_scale};

static void global_added(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version)
{
    struct window *w = data;
    if (strcmp(interface, wl_compositor_interface.name) == 0) {
        w->compositor = wl_registry_bind(registry, name, &wl_compositor_interface, version < 4 ? version : 4);
    } else if (strcmp(interface, wl_shm_interface.name) == 0) {
        w->shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    } else if (strcmp(interface, xdg_wm_base_interface.name) == 0) {
        w->shell = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
        xdg_wm_base_add_listener(w->shell, &shell_listener, w);
    } else if (strcmp(interface, wp_presentation_interface.name) == 0) {
        w->presentation = wl_registry_bind(registry, name, &wp_presentation_interface, 1);
        wp_presentation_add_listener(w->presentation, &presentation_listener, w);
    } else if (strcmp(interface, wp_fractional_scale_manager_v1_interface.name) == 0) {
        w->scales = wl_registry_bind(registry, name, &wp_fractional_scale_manager_v1_interface, 1);
    } else if (strcmp(interface, wl_output_interface.name) == 0 && !w->output && version >= 2) {
        w->output = wl_registry_bind(registry, name, &wl_output_interface, 2);
        wl_output_add_listener(w->output, &output_listener, w);
    }
}

static void global_removed(void *data, struct wl_registry *registry, uint32_t name)
{
    (void)data, (void)registry, (void)name;
}

static const struct wl_registry_listener registry_listener = {.global = global_added, .global_remove = global_removed};

static struct wl_buffer *picture(struct wl_shm *shm)
{
    const int stride = WIDTH * 4, size = stride * HEIGHT;
    int fd = memfd_create("first-window", MFD_CLOEXEC);
    if (fd < 0 || ftruncate(fd, size) != 0)
        return NULL;
    uint32_t *pixels = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        return NULL;
    for (int i = 0; i < WIDTH * HEIGHT; i++)
        pixels[i] = 0xff000000u | (uint32_t)(i % WIDTH) * 255 / WIDTH << 16 | (uint32_t)(i / WIDTH) * 255 / HEIGHT;
    munmap(pixels, size);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    struct wl_buffer *buffer = wl_shm_pool_create_buffer(pool, 0, WIDTH, HEIGHT, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    return buffer;
}

/* The compositor picks the number in wayland-N itself, so look for its socket. Gamescope's is gamescope-N. */
static struct wl_display *join(const char *directory, int64_t until, char *name, size_t room)
{
    while (now_on(CLOCK_MONOTONIC) < until) {
        DIR *d = opendir(directory);
        for (struct dirent *e; d && (e = readdir(d));) {
            int number = 0, used = 0;
            bool named = sscanf(e->d_name, "wayland-%d%n", &number, &used) == 1 ||
                         sscanf(e->d_name, "gamescope-%d%n", &number, &used) == 1;
            if (!named || e->d_name[used] != '\0')
                continue;
            snprintf(name, room, "%s/%s", directory, e->d_name);
            struct wl_display *display = wl_display_connect(name);
            if (display) {
                closedir(d);
                return display;
            }
        }
        if (d)
            closedir(d);
        usleep(500);
    }
    return NULL;
}

static int by_size(const void *a, const void *b)
{
    int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
    return (x > y) - (x < y);
}

static int show(const char *directory, double seconds, int runs)
{
    char name[4096];
    int64_t until = now_on(CLOCK_MONOTONIC) + (int64_t)(seconds * (double)NS_PER_S);
    struct window w = {.clock = CLOCK_MONOTONIC, .scale = 1.0};
    struct wl_display *display = join(directory, until, name, sizeof name);
    if (!display) {
        fprintf(stderr, "no compositor in %s\n", directory);
        return 1;
    }
    int64_t joined = now_on(CLOCK_MONOTONIC);
    wl_registry_add_listener(wl_display_get_registry(display), &registry_listener, &w);
    if (wl_display_roundtrip(display) < 0 || wl_display_roundtrip(display) < 0 || !w.compositor || !w.shm || !w.shell) {
        fprintf(stderr, "the compositor lacks a needed protocol\n");
        return 1;
    }
    w.buffer = picture(w.shm);
    w.surface = wl_compositor_create_surface(w.compositor);
    if (w.scales)
        wp_fractional_scale_v1_add_listener(wp_fractional_scale_manager_v1_get_fractional_scale(w.scales, w.surface),
                                            &scale_listener, &w);
    w.xdg = xdg_wm_base_get_xdg_surface(w.shell, w.surface);
    xdg_surface_add_listener(w.xdg, &surface_listener, &w);
    w.toplevel = xdg_surface_get_toplevel(w.xdg);
    xdg_toplevel_add_listener(w.toplevel, &toplevel_listener, &w);
    xdg_toplevel_set_title(w.toplevel, "First window");
    xdg_toplevel_set_app_id(w.toplevel, "first-window");
    wl_surface_commit(w.surface);
    while (!w.shown && !w.closed) {
        if (wl_display_dispatch(display) < 0) {
            fprintf(stderr, "the compositor closed the connection: %s\n", strerror(errno));
            return 1;
        }
        if (now_on(CLOCK_MONOTONIC) > until) {
            fprintf(stderr, "the window was not shown in time\n");
            return 1;
        }
    }
    printf("socket %s\njoined_ns %" PRId64 "\nshown_ns %" PRId64 "\nsource %s\nconfigured %dx%d\n", name, joined, w.shown,
           w.source ? w.source : "closed", w.width, w.height);
    printf("mode %dx%d@%.2f\nscale %.3f\n", w.mode_width, w.mode_height, w.mode_mhz / 1000.0, w.scale);
    if (runs > 0) {
        int64_t *took = calloc((size_t)runs, sizeof *took);
        if (!took)
            return 1;
        for (int i = -WARMUP; i < runs; i++) {
            int64_t start = now_on(CLOCK_MONOTONIC);
            if (wl_display_roundtrip(display) < 0)
                return 1;
            if (i >= 0)
                took[i] = now_on(CLOCK_MONOTONIC) - start;
        }
        qsort(took, (size_t)runs, sizeof *took, by_size);
        printf("roundtrip_ns %" PRId64 " %" PRId64 " %" PRId64 "\n", took[runs / 2], took[runs * 95 / 100], took[runs * 99 / 100]);
        free(took);
    }
    fflush(stdout);
    wl_display_disconnect(display);
    return 0;
}

static int stamp(const char *file, char **command)
{
    FILE *f = fopen(file, "w");
    if (!f) {
        perror(file);
        return 1;
    }
    fprintf(f, "%" PRId64 "\n", now_on(CLOCK_MONOTONIC));
    if (fclose(f) != 0) {
        perror(file);
        return 1;
    }
    execvp(command[0], command);
    perror(command[0]);
    return 127;
}

int main(int argc, char **argv)
{
    if (argc >= 4 && strcmp(argv[1], "stamp") == 0)
        return stamp(argv[2], argv + 3);
    if (argc == 5 && strcmp(argv[1], "show") == 0)
        return show(argv[2], atof(argv[3]), atoi(argv[4]));
    fprintf(stderr, "usage: first_window stamp FILE COMMAND... | show DIRECTORY SECONDS RUNS\n");
    return 2;
}
