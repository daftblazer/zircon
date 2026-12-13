/* Lists the gamepads SDL sees, for a native Linux game started through the console: one line per
 * pad, "pad-probe: gamepad <vendor>:<product> <name>", then the total. Quits by itself. */
#include <SDL3/SDL.h>
#include <stdio.h>

int main(void) {
    SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, "1");
    if (!SDL_Init(SDL_INIT_GAMEPAD)) { printf("pad-probe: SDL_Init failed: %s\n", SDL_GetError()); return 2; }
    for (int i = 0; i < 30; i++) { SDL_PumpEvents(); SDL_Delay(50); }
    int n = 0;
    SDL_JoystickID *ids = SDL_GetGamepads(&n);
    for (int i = 0; i < n; i++)
        printf("pad-probe: gamepad %04x:%04x %s\n", SDL_GetGamepadVendorForID(ids[i]),
               SDL_GetGamepadProductForID(ids[i]), SDL_GetGamepadNameForID(ids[i]));
    printf("pad-probe: SDL sees %d gamepads\n", n);
    fflush(stdout);
    SDL_free(ids);
    SDL_Quit();
    return 0;
}
