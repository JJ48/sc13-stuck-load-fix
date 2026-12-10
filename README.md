# sc13-stuck-load-fix

A [Simoder](https://github.com/SimCity13-Modders/Simoder) v0.4 native mod that fixes the random 0–8.5 minute stall on
SimCity (2013)'s city loading screen.

## The bug
SimCity's EAWebKit time callback (`SimCity.exe+0x6419a0`) does its arithmetic at Direct3D 9's 24-bit x87 precision,
so the time it returns moves in 1024-second steps. In the upper half of each step it rounds into the future, and
EAWebKit's never-go-back `WTF::currentTime` latches that future time. Every UI timer, including the one that starts the
city load, then waits for real time to catch up: anywhere from 0 to 512 s.

## Install (Simoder v0.4)
1. Download `sc13-stuck-load-fix.zip` from Releases (or the latest build artifact).
2. Extract it into your SimCity install folder, so you have `mods\sc13.stuck-load-fix\`.
3. Start the game and approve the native mod once when Simoder asks.

Requires SimCity 10.3.6.0 (EAWebkit.dll 12.4.2.2) and Simoder alpha v0.4 with Simoder-Base.

## Build
`rustup target add i686-pc-windows-msvc`, then `cargo build --release --target i686-pc-windows-msvc`. Copy
`target/i686-pc-windows-msvc/release/stuck_load_fix.dll` next to `mod/mod.toml`.

## Safety
The mod writes only after byte-for-byte checks of the code it touches; on any other build it does nothing. It allocates
one page, swaps one pointer and resets the stuck clock value. It never edits files on disk. Disabling the mod restores
the original pointer.

MIT licensed.
