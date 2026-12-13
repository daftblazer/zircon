/* Stage 1 prototype for the open question "Overlay in gamescope": can a second process draw the
 * shell's in-game menu over a fullscreen core window?
 *
 *   overlay-probe plain     a normal transparent window, mapped after the core's
 *   overlay-probe external  the same window marked GAMESCOPE_EXTERNAL_OVERLAY 
 *   overlay-probe xlib-plain the same raw window without the atom (control)
 *   overlay-probe xlib      a raw Xlib ARGB window that gets GAMESCOPE_EXTERNAL_OVERLAY in the same
 *                           request batch as its creation, so gamescope sees it when it adds the window
 *
 * Draws a translucent panel with a label for a few seconds. Run it inside gamescope next to a core
 * (tests/proto/overlay-test.sh) and look at the screenshot. X11 only (gamescope's Xwayland). */

#include <SDL3/SDL.h>
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <stdio.h>
#include <string.h>

/* Raw Xlib: create + set the atom + map before the first flush. Draws an opaque panel on a
 * fully transparent 32-bit window. */
static int xlib_probe(double seconds, bool tag) {
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) { fprintf(stderr, "no X display\n"); return 1; }
    XVisualInfo vi;
    if (!XMatchVisualInfo(dpy, DefaultScreen(dpy), 32, TrueColor, &vi)) { fprintf(stderr, "no ARGB visual\n"); return 1; }
    XSetWindowAttributes a = {0};
    a.colormap = XCreateColormap(dpy, DefaultRootWindow(dpy), vi.visual, AllocNone);
    a.background_pixel = 0; /* fully transparent */
    a.border_pixel = 0;
    a.override_redirect = False;
    int W = DisplayWidth(dpy, DefaultScreen(dpy)), H = DisplayHeight(dpy, DefaultScreen(dpy));
    Window w = XCreateWindow(dpy, DefaultRootWindow(dpy), 0, 0, W, H, 0, 32, InputOutput, vi.visual,
                             CWColormap | CWBackPixel | CWBorderPixel, &a);
    unsigned long one = 1;
    if (tag)
        XChangeProperty(dpy, w, XInternAtom(dpy, "GAMESCOPE_EXTERNAL_OVERLAY", False), XA_CARDINAL, 32,
                        PropModeReplace, (unsigned char *)&one, 1);
    XStoreName(dpy, w, "Zircon overlay probe (xlib)");
    XMapWindow(dpy, w);
    XFlush(dpy);
    GC gc = XCreateGC(dpy, w, 0, NULL);
    fprintf(stderr, "overlay-probe: xlib window shown\n");
    Uint64 end = SDL_GetTicks() + (Uint64)(seconds * 1000);
    while (SDL_GetTicks() < end) {
        XSetForeground(dpy, gc, 0xC80A0A28); /* ARGB, premultiplied-ish dark blue */
        XFillRectangle(dpy, w, gc, (int)(W * 0.55), (int)(H * 0.15), (unsigned)(W * 0.38), (unsigned)(H * 0.7));
        XSetForeground(dpy, gc, 0xFFFFFFFF);
        XDrawString(dpy, w, gc, (int)(W * 0.55) + 30, (int)(H * 0.15) + 40, "SHELL MENU (xlib external overlay)", 34);
        XFlush(dpy);
        SDL_Delay(16);
    }
    XCloseDisplay(dpy);
    return 0;
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "plain";
    double seconds = argc > 2 ? SDL_atof(argv[2]) : 4.0;
    if (strcmp(mode, "xlib") == 0) return xlib_probe(seconds, true);
    if (strcmp(mode, "xlib-plain") == 0) return xlib_probe(seconds, false);
    SDL_SetHint(SDL_HINT_VIDEO_DRIVER, "x11");
    if (!SDL_Init(SDL_INIT_VIDEO)) { fprintf(stderr, "SDL_Init: %s\n", SDL_GetError()); return 1; }
    SDL_Window *w = SDL_CreateWindow("Zircon overlay probe", 1280, 720,
                                     SDL_WINDOW_HIDDEN | SDL_WINDOW_TRANSPARENT | SDL_WINDOW_BORDERLESS);
    if (!w) { fprintf(stderr, "window: %s\n", SDL_GetError()); return 1; }
    /* The renderer may recreate the X window with another visual: tag the window only after it. */
    SDL_Renderer *r = SDL_CreateRenderer(w, NULL);
    if (strcmp(mode, "external") == 0) {
        SDL_PropertiesID p = SDL_GetWindowProperties(w);
        Display *dpy = SDL_GetPointerProperty(p, SDL_PROP_WINDOW_X11_DISPLAY_POINTER, NULL);
        Window xw = (Window)SDL_GetNumberProperty(p, SDL_PROP_WINDOW_X11_WINDOW_NUMBER, 0);
        if (!dpy || !xw) { fprintf(stderr, "not an X11 window\n"); return 1; }
        unsigned long one = 1;
        XChangeProperty(dpy, xw, XInternAtom(dpy, "GAMESCOPE_EXTERNAL_OVERLAY", False), XA_CARDINAL, 32,
                        PropModeReplace, (unsigned char *)&one, 1);
        XFlush(dpy);
    }
    SDL_ShowWindow(w);
    SDL_SetRenderDrawBlendMode(r, SDL_BLENDMODE_BLEND);
    fprintf(stderr, "overlay-probe: %s window shown\n", mode);
    Uint64 end = SDL_GetTicks() + (Uint64)(seconds * 1000);
    while (SDL_GetTicks() < end) {
        SDL_Event e;
        while (SDL_PollEvent(&e)) {}
        int ww, wh;
        SDL_GetCurrentRenderOutputSize(r, &ww, &wh);
        SDL_SetRenderDrawColor(r, 0, 0, 0, 0);
        SDL_RenderClear(r);
        SDL_FRect panel = {ww * 0.55f, wh * 0.15f, ww * 0.38f, wh * 0.7f};
        SDL_SetRenderDrawColor(r, 10, 10, 40, 200);
        SDL_RenderFillRect(r, &panel);
        SDL_SetRenderDrawColor(r, 255, 255, 255, 255);
        SDL_SetRenderScale(r, 3, 3);
        SDL_RenderDebugText(r, (panel.x + 30) / 3, (panel.y + 30) / 3, "SHELL MENU");
        SDL_RenderDebugText(r, (panel.x + 30) / 3, (panel.y + 90) / 3, mode);
        SDL_SetRenderScale(r, 1, 1);
        SDL_RenderPresent(r);
        SDL_Delay(16);
    }
    SDL_Quit();
    return 0;
}
