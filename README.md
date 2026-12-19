# sc13-stuck-load-fix

A pure-Luau [Simoder](https://github.com/SimCity13-Modders/Simoder) Base mod that fixes the random 0-8.5 minute
stall on SimCity (2013)'s loading screens (main-menu data or city load).

## The bug

SimCity's EAWebKit time callback (`SimCity.exe+0x6419a0`) raises x87 precision and then restores the caller's
precision before it computes `ft * 1e-7 - 11644473600`. Direct3D 9 runs the main thread at 24-bit x87 precision, so
the returned time moves in 1024-second steps. In the upper half of each step it rounds into the future, EAWebKit's
never-go-back `WTF::currentTime` latches that future time in `lastTime`, and every UI timer (including the one that
starts the loading-surface transition) waits for real time to catch up: anywhere from 0 to 8.5 minutes.

## How it works

The mod uses only the public Simoder v0.4 Engine Hook API and `api.time`; it ships no DLL and patches no bytes:

- `api.hooks.post("clock.SimCity.appTimeCallback", ...)` returns `api.time.unixSeconds()`, computed by the host
  with integer/SSE2 arithmetic immune to the 24-bit x87 setting. Post runs on the free-entry clock seam that
  Simoder bootstraps, so the adapter stays in place and other clock hooks can chain.
- `api.hooks.install({ target = "clock.EAWebKit.lastTime", kind = "data" })` acquires a data lease. If `lastTime`
  is already latched more than one second ahead, the mod passes `latched + 1s` once so overdue timers fire, then
  writes real time back from `onTick` after 0.4 s (the same two-phase unlatch as the old native mod).
- `onDisable` removes the post hook and releases the data lease.

Simoder's loader still owns the verified `E9` free-entry adapter at `SimCity.exe+0x6419a0`; this mod no longer
competes with it or checks stock bytes. No Native Trust prompt is involved.

Note: Simoder alpha v0.4's clock pointer/data-slot probe verifies the stock `appTimeCallback` bytes, so while
the free-entry adapter is installed the `clock.EAWebKit.lastTime` data lease can report not-ready. The mod logs
that once and keeps the post hook active; the fix still prevents the latch on startup, and the unlatch path
becomes available as soon as the host probe accepts its own adapter.

## Requirements

- Simoder alpha v0.4 (or newer) with Simoder Base (`simoder.base`).
- `api.hooks` v2, the clock free-entry/data seams and `api.time` are part of Simoder alpha v0.4.

## Install

1. Copy this folder as `mods/sc13.stuck-load-fix/` into your SimCity install.
2. Start SimCity; enable `sc13.stuck-load-fix` in Mods UI if it is not enabled.

The mod is a script mod: there is no DLL, no SHA-256 trust pin and no approval prompt.

## Behaviour and fallback

- If the Hook API targets are not ready yet at enable time, the mod retries from `onTick` and logs once.
- If a required seam is unavailable, it logs and leaves the clock untouched (fail-closed, no raw memory writes).
- `onDisable` / hot reload removes the hook and releases the data lease; Simoder's dormant adapter then falls back
  to the stock callback.

## History

- 0.2.0 - rewritten as a pure-Luau Hook API mod (no native DLL, no byte checks, no Native Trust).
- 0.1.x - native ABI v2 prototype; retired.

## Safety

The mod only calls Simoder's documented Hook API and `api.time`. It never writes code bytes, never allocates
executable memory and never edits files on disk. It never exposes raw addresses from Luau.

MIT licensed.
