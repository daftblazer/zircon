/* A Windows program that lists the game controllers a game would find: XInput slots 0-3 and
 * DirectInput's attached game controllers. No C library (see ../windows-game). It waits a few
 * seconds first, as Wine's winebus takes a moment to see the pads. */
#include <stdint.h>
typedef void *HANDLE;
typedef uint32_t DWORD;
typedef int BOOL;
#define WINAPI __stdcall
#define DECL __declspec(dllimport) WINAPI
DECL HANDLE GetStdHandle(DWORD);
DECL BOOL WriteFile(HANDLE, const void *, DWORD, DWORD *, void *);
DECL void Sleep(DWORD);
DECL void ExitProcess(unsigned);
DECL HANDLE GetModuleHandleA(const char *);
DECL HANDLE CreateFileA(const char *, DWORD, DWORD, void *, DWORD, DWORD, HANDLE);
DECL DWORD GetEnvironmentVariableA(const char *, char *, DWORD);
DECL BOOL CloseHandle(HANDLE);
DECL DWORD XInputGetState(DWORD, void *);
DECL long DirectInput8Create(HANDLE, DWORD, const void *, void **, void *);

typedef struct { DWORD a; uint16_t b, c; uint8_t d[8]; } GUID_;
static const GUID_ IID_DInput8A = {0xBF798030, 0x483A, 0x4DA2, {0xAA, 0x99, 0x5D, 0x64, 0xED, 0x36, 0x97, 0x00}};

/* The compiler asks for these when it initialises a buffer. */
void *memcpy(void *d, const void *s, unsigned long long n) {
    unsigned char *p = d;
    const unsigned char *q = s;
    while (n--) *p++ = *q++;
    return d;
}
void *memset(void *d, int c, unsigned long long n) {
    unsigned char *p = d;
    while (n--) *p++ = (unsigned char)c;
    return d;
}

static int len(const char *s) { int n = 0; while (s[n]) n++; return n; }
/* Output goes to stdout and to %APPDATA%\pad-probe.txt (the save's Windows folder): Wine does not
 * hand a console program's stdout on, so the test reads the file. */
static HANDLE out_file = (HANDLE)(intptr_t)-1;
static void put(const char *s) {
    DWORD w;
    WriteFile(GetStdHandle((DWORD)-11), s, (DWORD)len(s), &w, 0);
    if (out_file != (HANDLE)(intptr_t)-1) WriteFile(out_file, s, (DWORD)len(s), &w, 0);
}
static void open_out(void) {
    char path[300];
    DWORD n = GetEnvironmentVariableA("APPDATA", path, 260);
    if (!n || n > 260) return;
    const char *name = "\\pad-probe.txt";
    for (const char *p = name; (path[n] = *p) != 0; p++) n++;
    out_file = CreateFileA(path, 0x40000000, 1, 0, 2, 0x80, 0);
}
static int hex4(char *d, unsigned v) {
    for (int i = 3; i >= 0; i--) *d++ = "0123456789abcdef"[(v >> (i * 4)) & 15];
    return 4;
}

/* DIDEVICEINSTANCEA: guidProduct at 20 (Data1 = product << 16 | vendor), product name at 300. */
static int di_count;
static BOOL WINAPI on_device(const unsigned char *inst, void *ref) {
    unsigned prod = *(const unsigned *)(inst + 20);
    char line[400] = "pad-probe: directinput ";
    int n = len(line);
    n += hex4(line + n, prod & 0xffff);
    line[n++] = ':';
    n += hex4(line + n, prod >> 16);
    line[n++] = ' ';
    for (const char *p = (const char *)inst + 300; *p && n < 380; ) line[n++] = *p++;
    line[n++] = '\n';
    line[n] = 0;
    put(line);
    di_count++;
    (void)ref;
    return 1;
}

static void total(const char *what, int count) {
    char out[80];
    int n = 0;
    for (const char *p = what; *p; ) out[n++] = *p++;
    out[n++] = ' ';
    out[n++] = '0' + count;
    out[n++] = '\n';
    out[n] = 0;
    put(out);
}

void start(void) {
    open_out();
    put("pad-probe: windows probe starts\n");
    Sleep(4000);
    int xi = 0;
    for (DWORD i = 0; i < 4; i++) {
        unsigned char state[16];
        if (XInputGetState(i, state) == 0) { xi++; put("pad-probe: xinput slot connected\n"); }
    }
    void *di = 0;
    if (DirectInput8Create(GetModuleHandleA(0), 0x0800, &IID_DInput8A, &di, 0) == 0 && di) {
        void **vtbl = *(void ***)di;
        ((long (WINAPI *)(void *, DWORD, void *, void *, DWORD))vtbl[4])(di, 4, (void *)on_device, 0, 1);
    } else {
        put("pad-probe: DirectInput8Create failed\n");
    }
    total("pad-probe: xinput pads", xi);
    total("pad-probe: directinput devices", di_count);
    if (out_file != (HANDLE)(intptr_t)-1) CloseHandle(out_file);
    ExitProcess(0);
}
