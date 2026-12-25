/* test-game: the SDK's reference game. A colored screen that counts seconds of play and saves the
 * counter. It exercises the whole protocol: ready, pause/resume, reset, flush_saves, quit,
 * game-initiated saves and the "player gone" rule.
 *
 * Game dir:  title.txt (shown on screen); slots.txt containing 2-4 makes it a game for that
 *            many memory cards (one per player)
 * Save dir:  counter.txt (seconds played), per card slot
 * Controls:  A / Enter saves now; up / down, A / Enter and B / Escape answer the card question.
 *            Everything else belongs to the player.
 * Cards:     at boot, before nd_ready, it asks which memory card to load from (nd_choose_card),
 *            as a console game reads its card at boot. When the player lists several places
 *            (ND_CMD_CARDS) the game asks the person itself (draw_cards, choose_key), and sends
 *            ready once ND_CMD_CARD_CHOSEN came. A game with
 *            more cards then asks for slot 2, 3... in turn (one per player); each player's counter
 *            counts along while their slot has a card.
 * Language:  logs the player's language (locale.language), as a game with several languages
 *            would start in it.
 * Device:    logs nd_device() at start and on ND_CMD_DEVICE, and draws calmer colors in saver mode.
 * Reset:     nd_reexec: the program starts over in the same process, connection kept, as a
 *            recompiled game would.
 * Cache:     counts its launches in launches.txt in the cache dir (nd_cache_dir).
 * Testing:   readfile.txt in the game folder lists files read in full once ready (read_named_files);
 *            TEST_GAME_PICKS names a file with an answer to the card question (a number from 1, or
 *            "cancel"), read and deleted while the game asks;
 *            TEST_GAME_IGNORE_QUIT=1 makes it ignore quit (to test the player's SIGTERM path); a title.txt
 *            of "FAIL: <reason>" fails at start with that reason. */

#include <SDL3/SDL.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "novadisc_core.h"

#define AUTOSAVE_EVERY 10 /* seconds of play */

typedef struct {
    char title[128];
    long long counter;      /* seconds of play */
    long long saved_value;  /* counter as last written */
    double play_time;       /* seconds, fractional part feeds the counter */
    bool paused;
    bool choosing;          /* waiting for a memory card */
    bool asking;            /* the "which memory card?" question is on screen */
    size_t row;             /* the question's highlighted row; the last one is Cancel */
    char card[64];          /* the chosen card */
    int slots;              /* card slots the game uses (1-4) */
    struct {                /* players 2-4: index = slot */
        bool has;           /* the slot has a card */
        long long counter, saved;
        char card[64];
    } p[5];
    double last_save_at;    /* wall time of the last save, for the on-screen note */
    double hue_speed;       /* degrees per second of play */
} Game;

static double now_s(void) { return (double)SDL_GetTicksNS() / 1e9; }

static void path_join(char *out, size_t n, const char *dir, const char *name) {
    snprintf(out, n, "%s/%s", dir, name);
}

/* Testing: every path listed in readfile.txt (one per line, relative to the game folder) is read in
 * full once the game is ready, as a game streaming its data would, and the result is reported.
 * Used to check that files not copied from a disc yet are served (the disc cache's read-through). */
static void read_named_files(void) {
    char path[4096], name[1024];
    path_join(path, sizeof path, nd_game_dir(), "readfile.txt");
    FILE *list = fopen(path, "r");
    if (!list) return;
    while (fgets(name, sizeof name, list)) {
        name[strcspn(name, "\r\n")] = 0;
        if (!name[0]) continue;
        path_join(path, sizeof path, nd_game_dir(), name);
        FILE *f = fopen(path, "rb");
        if (!f) { fprintf(stderr, "test-game: read %s: can't open (%s)\n", name, strerror(errno)); continue; }
        unsigned char buf[65536];
        unsigned long long total = 0, sum = 0;
        size_t n;
        while ((n = fread(buf, 1, sizeof buf, f)) > 0) {
            for (size_t i = 0; i < n; i++) sum = sum * 31 + buf[i];
            total += n;
        }
        fclose(f);
        fprintf(stderr, "test-game: read %s: %llu bytes, checksum %016llx\n", name, total, sum);
    }
    fclose(list);
}

static bool load_title(Game *g) {
    char path[4096];
    path_join(path, sizeof path, nd_game_dir(), "title.txt");
    FILE *f = fopen(path, "r");
    if (!f) return false;
    if (!fgets(g->title, sizeof g->title, f)) g->title[0] = 0;
    fclose(f);
    g->title[strcspn(g->title, "\r\n")] = 0;
    return true;
}

static void load_slots(Game *g) {
    char path[4096];
    path_join(path, sizeof path, nd_game_dir(), "slots.txt");
    FILE *f = fopen(path, "r");
    g->slots = 1;
    if (f) {
        if (fscanf(f, "%d", &g->slots) != 1 || g->slots < 1 || g->slots > 4) g->slots = 1;
        fclose(f);
    }
}

static long long read_counter(const char *dir) {
    char path[4096];
    long long v = 0;
    if (!dir) return 0;
    path_join(path, sizeof path, dir, "counter.txt");
    FILE *f = fopen(path, "r");
    if (f) {
        if (fscanf(f, "%lld", &v) != 1) v = 0;
        fclose(f);
    }
    return v;
}

/* Counts launches in the cache dir: proves the dir exists, is writable and stays off the card. */
static void touch_cache(void) {
    char path[4096];
    long long n = 0;
    path_join(path, sizeof path, nd_cache_dir(), "launches.txt");
    FILE *f = fopen(path, "r");
    if (f) {
        if (fscanf(f, "%lld", &n) != 1) n = 0;
        fclose(f);
    }
    f = fopen(path, "w");
    if (f) {
        fprintf(f, "%lld\n", n + 1);
        fclose(f);
    }
    fprintf(stderr, "test-game: cache: launch %lld\n", n + 1);
}

/* The player's language (ISO 639-2), empty when it has none. */
static const char *language(void) {
    const char *l = nd_config_str("locale.language");
    return l ? l : "";
}

/* (Re)starts the game from the last save, as a fresh launch would. */
static void boot(Game *g) {
    char path[4096];
    path_join(path, sizeof path, nd_save_dir(), "counter.txt");
    g->counter = 0;
    FILE *f = fopen(path, "r");
    if (f) {
        if (fscanf(f, "%lld", &g->counter) != 1) g->counter = 0;
        fclose(f);
    }
    g->saved_value = g->counter;
    g->play_time = (double)g->counter;
    g->paused = false;
    g->last_save_at = -100;
    g->hue_speed = 12.0;
    fprintf(stderr, "test-game: language %s\n", language());
}

/* Writes the counters that changed. Returns false on a write error. */
static bool save(Game *g) {
    for (int k = 2; k <= g->slots; k++) {
        if (!g->p[k].has || g->p[k].counter == g->p[k].saved) continue;
        char buf[32];
        int n = snprintf(buf, sizeof buf, "%lld\n", g->p[k].counter);
        if (nd_slot_save_file(k, "counter.txt", (const uint8_t *)buf, (size_t)n) != 0) {
            fprintf(stderr, "test-game: %s\n", nd_last_error());
            nd_error(nd_last_error(), false);
            return false;
        }
        g->p[k].saved = g->p[k].counter;
        g->last_save_at = now_s();
    }
    if (g->counter == g->saved_value) return true;
    char buf[32];
    int n = snprintf(buf, sizeof buf, "%lld\n", g->counter);
    if (nd_save_file("counter.txt", (const uint8_t *)buf, (size_t)n) != 0) {
        fprintf(stderr, "test-game: %s\n", nd_last_error());
        nd_error(nd_last_error(), false);
        return false;
    }
    g->saved_value = g->counter;
    g->last_save_at = now_s();
    return true;
}

static void hsv(double h, double s, double v, Uint8 *r, Uint8 *gg, Uint8 *b) {
    double c = v * s, x = c * (1 - SDL_fabs(SDL_fmod(h / 60.0, 2) - 1)), m = v - c, R, G, B;
    if (h < 60) { R = c; G = x; B = 0; }
    else if (h < 120) { R = x; G = c; B = 0; }
    else if (h < 180) { R = 0; G = c; B = x; }
    else if (h < 240) { R = 0; G = x; B = c; }
    else if (h < 300) { R = x; G = 0; B = c; }
    else { R = c; G = 0; B = x; }
    *r = (Uint8)((R + m) * 255); *gg = (Uint8)((G + m) * 255); *b = (Uint8)((B + m) * 255);
}

static void text(SDL_Renderer *r, float scale, float x, float y, const char *s) {
    SDL_SetRenderScale(r, scale, scale);
    SDL_RenderDebugText(r, x / scale, y / scale, s);
    SDL_SetRenderScale(r, 1, 1);
}

/* The card question's rows: every place, then Cancel ("No card" for a second player). */
static void draw_cards(SDL_Renderer *r, const Game *g, float unit, float y) {
    char line[160];
    size_t n = nd_cards_len();
    if (n == 0) snprintf(line, sizeof line, "Insert a memory card");
    else if (nd_cards_slot() > 1) snprintf(line, sizeof line, "Player %d: choose a memory card", nd_cards_slot());
    else snprintf(line, sizeof line, "Choose a memory card");
    text(r, unit * 0.8f, unit * 6, y, line);
    for (size_t i = 0; i <= n; i++) {
        NdCardInfo c;
        if (i < n && nd_card(i, &c))
            snprintf(line, sizeof line, "%c %s%s", i == g->row ? '>' : ' ', c.name, c.has_save ? "  (has a save)" : "");
        else
            snprintf(line, sizeof line, "%c %s", i == g->row ? '>' : ' ', nd_cards_slot() > 1 ? "No card" : "Cancel");
        text(r, unit * 0.5f, unit * 8, y + unit * (float)(9 + 6 * i), line);
    }
}

/* The list as one log line, for the tests. */
static void log_cards(void) {
    char line[1024];
    size_t at = 0;
    if (nd_cards_slot() > 1) at = (size_t)snprintf(line, sizeof line, " for slot %d", nd_cards_slot());
    at += (size_t)snprintf(line + at, sizeof line - at, " to load:");
    NdCardInfo c;
    for (size_t i = 0; nd_card(i, &c) && at < sizeof line; i++)
        at += (size_t)snprintf(line + at, sizeof line - at, "%s%zu) %s%s", i ? "  " : " ", i + 1, c.name, c.has_save ? " [has a save]" : "");
    fprintf(stderr, "test-game: CHOOSE CARD%s.\n", line);
}

/* Row `row` is the person's answer. */
static void answer_cards(Game *g, size_t row) {
    g->asking = !nd_pick_card(row < nd_cards_len() ? (int)row : -1);
}

/* A key while the question is up: -1 up, 1 down, 0 choose. */
static void choose_key(Game *g, int step) {
    size_t rows = nd_cards_len() + 1;
    if (step == 0) answer_cards(g, g->row);
    else g->row = (g->row + (step > 0 ? 1 : rows - 1)) % rows;
}

/* Testing: an answer from the file TEST_GAME_PICKS names. */
static void read_pick(Game *g) {
    const char *path = getenv("TEST_GAME_PICKS");
    char word[16] = "";
    FILE *f = path ? fopen(path, "r") : NULL;
    if (!f) return;
    bool got = fscanf(f, "%15s", word) == 1;
    fclose(f);
    if (!got) return;
    remove(path);
    int n = atoi(word);
    answer_cards(g, n > 0 ? (size_t)n - 1 : nd_cards_len());
}

static void log_device(void) {
    static const char *const power[] = {"mains", "fast", "slow", "battery"};
    const NdDevice *d = nd_device();
    fprintf(stderr, "test-game: device: %s, %s, %s%s, %ux%u at %u Hz\n", d->mode == ND_MODE_SAVER ? "saver" : "full",
            power[d->power], d->handheld ? "handheld" : "console", d->docked ? ", docked" : "", d->width, d->height, d->refresh);
}

static void draw(SDL_Renderer *r, const Game *g) {
    int w, h;
    SDL_GetCurrentRenderOutputSize(r, &w, &h);
    Uint8 cr, cg, cb;
    hsv(SDL_fmod(g->play_time * g->hue_speed, 360.0), nd_device()->mode == ND_MODE_SAVER ? 0.25 : 0.55, g->paused ? 0.25 : 0.75, &cr, &cg, &cb);
    SDL_SetRenderDrawColor(r, cr, cg, cb, 255);
    SDL_RenderClear(r);

    float unit = (float)(h < w ? h : w) / 90.0f; /* scale everything with the screen */
    char line[160];
    SDL_SetRenderDrawColor(r, 255, 255, 255, 255);
    text(r, unit * 0.5f, unit * 6, unit * 6, g->title);
    if (g->asking) {
        draw_cards(r, g, unit, unit * 22);
        SDL_RenderPresent(r);
        return;
    }
    snprintf(line, sizeof line, "%lld", g->counter);
    text(r, unit * 3.0f, unit * 6, (float)h * 0.4f, line);
    text(r, unit * 0.35f, unit * 6, (float)h * 0.4f + unit * 28, "seconds played");
    if (g->paused) text(r, unit * 1.2f, unit * 6, (float)h * 0.75f, "PAUSED");
    if (g->card[0]) text(r, unit * 0.35f, unit * 6, unit * 14, g->card);
    for (int k = 2; k <= g->slots; k++) {
        if (g->p[k].has) snprintf(line, sizeof line, "Player %d: %lld s  (%s)", k, g->p[k].counter, g->p[k].card);
        else snprintf(line, sizeof line, "Player %d: no memory card in slot %d", k, k);
        text(r, unit * 0.4f, unit * 50, unit * (22 + 7 * (k - 2)), line);
    }
    if (now_s() - g->last_save_at < 2.0) text(r, unit * 0.5f, unit * 6, (float)h - unit * 10, "Saved");
    snprintf(line, sizeof line, "%s  |  autosave every %d s  |  A / Enter: save now",
             nd_connected() ? "player connected" : "standalone", AUTOSAVE_EVERY);
    text(r, unit * 0.25f, unit * 6, (float)h - unit * 5, line);
    SDL_RenderPresent(r);
}

int main(int argc, char **argv) {
    if (nd_init(argc, (const char *const *)argv) != 0) {
        fprintf(stderr, "test-game: %s\n", nd_last_error());
        return 1;
    }
    Game g = {0};
    if (!load_title(&g)) {
        nd_error("No game found: title.txt is missing", true);
        fprintf(stderr, "test-game: no title.txt in %s\n", nd_game_dir());
        return 1;
    }
    // Testing: a title of "FAIL: <reason>" fails at start with that reason (the console shows it).
    if (!strncmp(g.title, "FAIL: ", 6)) {
        nd_error(g.title + 6, true);
        fprintf(stderr, "test-game: %s\n", g.title + 6);
        return 1;
    }
    load_slots(&g);
    boot(&g);

    if (!SDL_Init(SDL_INIT_VIDEO | SDL_INIT_GAMEPAD)) {
        char msg[512];
        snprintf(msg, sizeof msg, "SDL_Init: %s", SDL_GetError());
        nd_error(msg, true);
        fprintf(stderr, "test-game: %s\n", msg);
        return 1;
    }
    for (size_t i = 0, n = nd_config_array_len("input.mappings"); i < n; i++)
        SDL_AddGamepadMapping(nd_config_array_str("input.mappings", i));

    bool fullscreen = nd_config_bool("display.fullscreen", true);
    int w = (int)nd_config_int("display.width", 0), h = (int)nd_config_int("display.height", 0);
    if (w <= 0 || h <= 0) { w = 1280; h = 720; }
    SDL_Window *win = SDL_CreateWindow(g.title, w, h, fullscreen ? SDL_WINDOW_FULLSCREEN : SDL_WINDOW_RESIZABLE);
    SDL_Renderer *ren = win ? SDL_CreateRenderer(win, NULL) : NULL;
    if (!ren) {
        char msg[512];
        snprintf(msg, sizeof msg, "can't open a window: %s", SDL_GetError());
        nd_error(msg, true);
        fprintf(stderr, "test-game: %s\n", msg);
        return 1;
    }
    bool vsync = nd_config_bool("display.vsync", true) && SDL_SetRenderVSync(ren, 1);
    bool ignore_quit = getenv("TEST_GAME_IGNORE_QUIT") != NULL;

    touch_cache();
    draw(ren, &g);
    /* Like a console game reading its card at boot: before ready; ready once a card is chosen. With
     * only one place to load from it is chosen at once and nobody is asked. */
    bool ready_sent = false;
    g.choosing = true;
    nd_choose_card(ND_CARD_LOAD);
    fprintf(stderr, "test-game: running \"%s\" from %lld s (%s)\n", g.title, g.counter,
            nd_connected() ? "connected" : "standalone");

    log_device();

    double last = now_s();
    bool running = true;
    while (running) {
        for (NdCmd c; (c = nd_poll()) != ND_CMD_NONE;) {
            switch (c) {
            case ND_CMD_PAUSE: g.paused = true; nd_paused(); break;
            case ND_CMD_RESUME: g.paused = false; nd_resumed(); break;
            case ND_CMD_RESET:
                /* Start over as a fresh launch, in the same process (connection kept). */
                nd_reexec(argc, (const char *const *)argv);
                fprintf(stderr, "test-game: %s; resetting in-process\n", nd_last_error());
                boot(&g); ready_sent = false; g.choosing = true; nd_choose_card(ND_CARD_LOAD);
                break;
            case ND_CMD_CARDS:
                g.asking = true;
                if (g.row > nd_cards_len()) g.row = 0;
                log_cards();
                break;
            case ND_CMD_DEVICE: log_device(); break;
            case ND_CMD_CARD_CHOSEN: {
                g.asking = false;
                g.row = 0;
                const char *card = nd_chosen_card();
                int k = nd_chosen_slot();
                if (k >= 2 && k <= g.slots) {
                    g.p[k].has = card != NULL;
                    g.p[k].counter = g.p[k].saved = read_counter(nd_slot_save_dir(k));
                    snprintf(g.p[k].card, sizeof g.p[k].card, "%s", card ? card : "");
                    fprintf(stderr, "test-game: slot %d card: %s (counter %lld)\n", k, card ? card : "(none)", g.p[k].counter);
                    if (k < g.slots) nd_choose_card_slot(k + 1, ND_CARD_LOAD); /* the next player's card */
                    else g.choosing = false;
                    break;
                }
                if (card) {
                    bool paused = g.paused; /* a pause that came while choosing still holds */
                    boot(&g); /* the save dir now holds that card's save */
                    g.paused = paused;
                    snprintf(g.card, sizeof g.card, "Memory card: %s", card);
                } else {
                    snprintf(g.card, sizeof g.card, "No card chosen: new game");
                }
                fprintf(stderr, "test-game: card chosen: %s (counter %lld)\n", card ? card : "(cancelled)", g.counter);
                if (!ready_sent) { nd_ready(); ready_sent = true; read_named_files(); }
                if (g.slots > 1) nd_choose_card_slot(2, ND_CARD_LOAD); /* then player 2's card */
                else g.choosing = false;
                break;
            }
            case ND_CMD_FLUSH_SAVES: save(&g); nd_saved(); break;
            case ND_CMD_QUIT:
                if (ignore_quit) { fprintf(stderr, "test-game: ignoring quit\n"); break; }
                running = false;
                break;
            case ND_CMD_NONE: break;
            }
        }
        if (g.asking && !g.paused) read_pick(&g);
        SDL_Event e;
        while (SDL_PollEvent(&e)) {
            if (g.asking && !g.paused && e.type == SDL_EVENT_KEY_DOWN) {
                switch (e.key.key) {
                case SDLK_UP: choose_key(&g, -1); break;
                case SDLK_DOWN: choose_key(&g, 1); break;
                case SDLK_RETURN: case SDLK_KP_ENTER: if (!e.key.repeat) choose_key(&g, 0); break;
                case SDLK_ESCAPE: answer_cards(&g, nd_cards_len()); break;
                default: break;
                }
                continue;
            }
            if (g.asking && !g.paused && e.type == SDL_EVENT_GAMEPAD_BUTTON_DOWN) {
                switch (e.gbutton.button) {
                case SDL_GAMEPAD_BUTTON_DPAD_UP: choose_key(&g, -1); break;
                case SDL_GAMEPAD_BUTTON_DPAD_DOWN: choose_key(&g, 1); break;
                case SDL_GAMEPAD_BUTTON_SOUTH: choose_key(&g, 0); break;
                case SDL_GAMEPAD_BUTTON_EAST: answer_cards(&g, nd_cards_len()); break;
                default: break;
                }
                continue;
            }
            switch (e.type) {
            case SDL_EVENT_QUIT: running = false; break;
            case SDL_EVENT_GAMEPAD_ADDED: SDL_OpenGamepad(e.gdevice.which); break;
            case SDL_EVENT_KEY_DOWN:
                if (!g.paused && !e.key.repeat && (e.key.key == SDLK_RETURN || e.key.key == SDLK_KP_ENTER) && save(&g)) nd_saved();
                break;
            case SDL_EVENT_GAMEPAD_BUTTON_DOWN:
                if (!g.paused && e.gbutton.button == SDL_GAMEPAD_BUTTON_SOUTH && save(&g)) nd_saved();
                break;
            default: break;
            }
        }

        double t = now_s(), dt = t - last;
        last = t;
        if (!g.paused && !g.choosing && running) {
            g.play_time += dt > 0.25 ? 0.25 : dt; /* don't jump after a stall */
            long long c = (long long)g.play_time;
            if (c != g.counter) {
                for (int k = 2; k <= g.slots; k++)
                    if (g.p[k].has) g.p[k].counter += c - g.counter;
                g.counter = c;
                if (g.counter % AUTOSAVE_EVERY == 0 && save(&g)) nd_saved();
            }
        }
        draw(ren, &g);
        if (!vsync) SDL_DelayNS(16000000); /* ~60 fps without vsync (e.g. the dummy video driver) */
    }

    save(&g);
    nd_saved();
    nd_exited();
    SDL_DestroyRenderer(ren);
    SDL_DestroyWindow(win);
    SDL_Quit();
    fprintf(stderr, "test-game: exited at %lld s\n", g.counter);
    return 0;
}
