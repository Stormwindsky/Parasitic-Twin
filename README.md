# Covetous - unofficial 3DS port tool (by Stormwindsky)

> **WARNING** - Covetous was created by **Austin Breed**. Not for the general public, not for
> children: vulgar words, disturbing imagery, flashing colors and screen shaking (risk for
> people with photosensitive epilepsy). See `NOTICE.md`.

A Rust program (Linux and Windows) that reads your own `Covetous.swf`, converts its graphics,
sounds and timeline, and builds a native 3DS game. There is no Flash player on the console.

## Requirements
1. **Rust** (https://rustup.rs), recent stable.
2. **devkitPro** with 3DS support.
   - Windows: installer from https://github.com/devkitPro/installer/releases (select 3DS).
   - Linux: install devkitPro pacman (https://devkitpro.org/wiki/devkitPro_pacman), then
     `sudo dkp-pacman -S 3ds-dev`.

`makerom` and `bannertool` are **downloaded automatically** into `tools/` on the first build
(pinned versions from their official GitHub releases, SHA-256 checked). Internet is needed once.

## Use
    cargo run --release
Accept the warning, then drag and drop the `.swf` on the window.
If drag and drop does not work (some Wayland desktops): `cargo run --release -- "path/to/game.swf"`

Results: `build_3ds/covetous.cia` (install with FBI on a console with custom firmware) and
`build_3ds/covetous.3ds` (emulators).

## On the console
- Warning at every start, press A to continue. Touch the button to switch flashing between
  REDUCED (default: no strobing clips, no screen shake) and FULL. Reduced mode lowers the
  risk but cannot guarantee safety.
- D-Pad / Circle Pad: move, everything. SELECT: bigger view (turn the console clockwise).
- START: quit (after an ending: play again).
- Sound uses the DSP if `sdmc:/3ds/dspfirm.cdc` exists, otherwise CSND (no file needed).
  The bottom screen shows which one is used; press Y to test. The title and story text screens
  are silent, as in the original: music starts with the first level.

## Differences from the original
- The Newgrounds preloader, advertisement and links are removed.
- The HOME menu banner sound is limited to 3 seconds by the console: a 2.9 s extract is used.
- Very large shapes are drawn at a lower resolution to save 3DS memory.
- There is no saving (the original has none).
