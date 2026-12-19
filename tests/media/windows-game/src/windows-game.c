/* A Windows test game (see "Windows games" in docs/zircon.md): no C
 * library, only kernel32 and advapi32. Like cores/plain-test, it counts in its save (here
 * %APPDATA%\windows-game\count) and in the registry (HKCU\Software\NovaDisc\windows-game), printing
 * where it started. It also counts in `beside-exe.txt` next to its .exe (a Windows game that writes
 * into its own folder: the game dir is writable), and opens a plain window (the console counts
 * the game as ready when its window shows). WINDOWS_GAME_EXIT_AFTER=<n> quits by itself (status 0)
 * after n ticks. */
#include <stdint.h>
typedef void *HANDLE;
typedef uint32_t DWORD;
typedef int BOOL;
typedef void *HKEY;
#define WINAPI __stdcall
#define DECL __declspec(dllimport) WINAPI
DECL HANDLE GetStdHandle(DWORD);
DECL BOOL WriteFile(HANDLE, const void *, DWORD, DWORD *, void *);
DECL DWORD GetEnvironmentVariableA(const char *, char *, DWORD);
DECL BOOL CreateDirectoryA(const char *, void *);
DECL HANDLE CreateFileA(const char *, DWORD, DWORD, void *, DWORD, DWORD, HANDLE);
DECL BOOL ReadFile(HANDLE, void *, DWORD, DWORD *, void *);
DECL BOOL CloseHandle(HANDLE);
DECL void Sleep(DWORD);
DECL DWORD GetModuleFileNameA(HANDLE, char *, DWORD);
DECL HANDLE GetModuleHandleA(const char *);
DECL unsigned short RegisterClassA(const void *);
DECL HANDLE CreateWindowExA(DWORD, const char *, const char *, DWORD, int, int, int, int, HANDLE, HANDLE, HANDLE, void *);
DECL BOOL PeekMessageA(void *, HANDLE, DWORD, DWORD, DWORD);
DECL BOOL TranslateMessage(const void *);
DECL intptr_t DispatchMessageA(const void *);
DECL intptr_t DefWindowProcA(HANDLE, DWORD, uintptr_t, intptr_t);
DECL void ExitProcess(unsigned);
DECL long RegCreateKeyExA(HKEY, const char *, DWORD, char *, DWORD, DWORD, void *, HKEY *, DWORD *);
DECL long RegSetValueExA(HKEY, const char *, DWORD, DWORD, const void *, DWORD);
DECL long RegQueryValueExA(HKEY, const char *, DWORD *, DWORD *, void *, DWORD *);

/* WNDCLASSA, 64-bit layout. */
typedef struct {
    DWORD style; void *proc; int cls_extra, wnd_extra; HANDLE instance, icon, cursor, brush;
    const char *menu, *name;
} WNDCLASSA;
#define WS_OVERLAPPEDWINDOW_VISIBLE 0x10CF0000u
#define CW_USEDEFAULT ((int)0x80000000)

#define HKCU ((HKEY)(uintptr_t)0x80000001)
#define STD_OUTPUT ((DWORD)-11)
#define INVALID ((HANDLE)(intptr_t)-1)

void *memset(void *d, int c, unsigned long long n) {
    unsigned char *p = d;
    while (n--) *p++ = (unsigned char)c;
    return d;
}

static void put(const char *s) {
    DWORD n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle(STD_OUTPUT), s, n, &w, 0);
}
static void cat(char *d, const char *s) { while (*d) d++; while ((*d++ = *s++)); }
static void num(char *d, DWORD v) {
    char b[16]; int i = 0;
    do { b[i++] = '0' + v % 10; v /= 10; } while (v);
    while (*d) d++;
    while (i) *d++ = b[--i];
    *d = 0;
}
static DWORD parse(const char *s) { DWORD v = 0; while (*s >= '0' && *s <= '9') v = v * 10 + (*s++ - '0'); return v; }

/* Counts in beside-exe.txt in the .exe's own folder; returns the count before this start. */
static DWORD count_beside_exe(void) {
    char path[600] = {0}, buf[64] = {0};
    DWORD n = GetModuleFileNameA(0, path, 512), count = 0;
    while (n && path[n - 1] != '\\') n--;
    path[n] = 0;
    cat(path, "beside-exe.txt");
    HANDLE f = CreateFileA(path, 0x80000000, 1, 0, 3, 0x80, 0);
    if (f != INVALID) { if (ReadFile(f, buf, 63, &n, 0)) { buf[n] = 0; count = parse(buf); } CloseHandle(f); }
    HANDLE o = CreateFileA(path, 0x40000000, 0, 0, 2, 0x80, 0);
    if (o != INVALID) { buf[0] = 0; num(buf, count + 1); n = 0; while (buf[n]) n++; WriteFile(o, buf, n, &n, 0); CloseHandle(o); }
    else put("windows-game: can't write beside the exe\n");
    return count;
}

/* Closing the window ends the game, as a Windows game does (the console's quit asks its windows
 * to close first). */
static intptr_t WINAPI wndproc(HANDLE h, DWORD msg, uintptr_t wp, intptr_t lp) {
    if (msg == 2 /* WM_DESTROY */) ExitProcess(0);
    return DefWindowProcA(h, msg, wp, lp);
}

static void open_window(void) {
    WNDCLASSA wc = {0};
    wc.proc = (void *)wndproc;
    wc.instance = GetModuleHandleA(0);
    wc.brush = (HANDLE)(uintptr_t)6; /* COLOR_WINDOW + 1 */
    wc.name = "WindowsGame";
    RegisterClassA(&wc);
    CreateWindowExA(0, "WindowsGame", "windows-game", WS_OVERLAPPEDWINDOW_VISIBLE,
                    CW_USEDEFAULT, CW_USEDEFAULT, 640, 360, 0, 0, wc.instance, 0);
}

static void pump(void) {
    uint64_t msg[8];
    while (PeekMessageA(msg, 0, 0, 0, 1)) { TranslateMessage(msg); DispatchMessageA(msg); }
}

void start(void) {
    char path[600] = {0}, buf[64] = {0}, line[800] = {0};
    DWORD n;
    if (!GetEnvironmentVariableA("APPDATA", path, 512)) { put("windows-game: no APPDATA\n"); ExitProcess(2); }
    cat(path, "\\windows-game");
    CreateDirectoryA(path, 0);
    cat(path, "\\count");
    DWORD count = 0, limit = 0;
    HANDLE f = CreateFileA(path, 0x80000000, 1, 0, 3, 0x80, 0);
    if (f != INVALID) { if (ReadFile(f, buf, 63, &n, 0)) { buf[n] = 0; count = parse(buf); } CloseHandle(f); }
    HKEY key = 0; DWORD reg = 0, size = 4;
    RegCreateKeyExA(HKCU, "Software\\NovaDisc\\windows-game", 0, 0, 0, 0xF003F, 0, &key, 0);
    RegQueryValueExA(key, "count", 0, 0, &reg, &size);
    if (GetEnvironmentVariableA("WINDOWS_GAME_EXIT_AFTER", buf, 63)) limit = parse(buf);
    DWORD beside = count_beside_exe();
    open_window();
    cat(line, "windows-game: start at "); num(line, count);
    cat(line, ", beside-exe "); num(line, beside);
    cat(line, ", registry "); num(line, reg);
    cat(line, ", appdata "); n = 0; while (line[n]) n++;
    GetEnvironmentVariableA("APPDATA", line + n, 400);
    cat(line, "\n");
    put(line);
    for (DWORD ticks = 1;; ticks++) {
        count++; reg++;
        HANDLE o = CreateFileA(path, 0x40000000, 0, 0, 2, 0x80, 0);
        if (o != INVALID) { buf[0] = 0; num(buf, count); n = 0; while (buf[n]) n++; WriteFile(o, buf, n, &n, 0); CloseHandle(o); }
        RegSetValueExA(key, "count", 0, 4, &reg, 4);
        if (limit && ticks >= limit) { put("windows-game: done\n"); ExitProcess(0); }
        pump();
        Sleep(50);
    }
}
