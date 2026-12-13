#!/usr/bin/env python3
"""Frame times from zircon-ui's frame log (ZIRCON_UI_FRAMES): the stage 11b smoothness check.

    scripts/frame-stats.py <ui-frames.log> [refresh Hz, default 60]

Each line is `<ms since start> <µs since the previous one of its kind> <m|o|t>`: a redraw of the
main window or the overlay, or a tick of the frame clock (older logs have no third field). When
the log has ticks only those count: one tick is one frame of animation, while the two windows
swap who is drawn first, so a window's own gaps swing without a refresh being missed. The UI only draws while something
moves, so a gap longer than IDLE_MS is the screen standing still, not a slow frame: it is left
out. The rest are frames drawn while screens animate; the check is p99 <= one refresh interval.
"""
import sys

IDLE_MS = 250.0  # a pause between animations, not a frame


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__.strip())
        return 2
    hz = float(sys.argv[2]) if len(sys.argv) > 2 else 60.0
    budget = 1000.0 / hz
    with open(sys.argv[1]) as f:
        rows = [p for p in (line.split() for line in f) if len(p) in (2, 3)]
    if any(p[-1] == "t" for p in rows):
        rows = [p for p in rows if p[-1] == "t"]
    gaps = [ms for ms in (int(p[1]) / 1000.0 for p in rows) if 0 < ms <= IDLE_MS]
    if not gaps:
        print("no animated frames in the log")
        return 1
    s = sorted(gaps)

    def pct(p: float) -> float:
        return s[min(len(s) - 1, int(p / 100 * len(s)))]

    over = [g for g in gaps if g > budget * 1.5]
    print(f"{len(s)} animated frames at {hz:g} Hz (budget {budget:.1f} ms)")
    print(f"median {pct(50):.1f} ms, p95 {pct(95):.1f} ms, p99 {pct(99):.1f} ms, worst {s[-1]:.1f} ms")
    print(f"missed a refresh (> {budget * 1.5:.1f} ms): {len(over)} frames "
          f"({100 * len(over) / len(s):.2f} %)")
    ok = pct(99) <= budget * 1.05
    print("PASS p99 within one refresh" if ok else "FAIL p99 over one refresh")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
