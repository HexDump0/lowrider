<p align="center"><img src="docs/art/lowrider/png/banner.png" alt="Lowrider, RX 580 build" width="100%"></p>

# Lowrider

Lowrider runs your own copy of the Xbox Series title on Linux with an **AMD Radeon RX 580**,
a 2017 card with 8 GB that has no mesh shaders and no ray tracing. It is a fork of
[VIctory-xmem](https://github.com/lobomfz/VIctory-xmem), tuned and partly rewritten for that card.

On an RX 580 with an i3-12100F and 16 GB of RAM, it shows a 1920x1080 picture rendered at
1280x720. It runs at **about 8 real frames a second**, or about 16 with frame generation. It
started at 5.7 fps at 720p. It is playable for long sessions, but it is not smooth. Read the
known issues first.

> [!IMPORTANT]
> No game files are included, and none ever will be. You need your own, legally obtained copy of
> the game. This project is not affiliated with or endorsed by the game's developer or
> publisher.

> [!NOTE]
> **Built with a lot of AI help.** Most of the code in this fork, the research behind it and
> this README were written with Claude, an AI model by Anthropic. I directed the work, tested every
> change on my own RX 580 and played the result. AI-written code can be wrong in ways that are hard
> to spot, so treat this as experimental software.

## Known issues

Read this before you install.

| Issue | What you see | Why, and what helps |
|---|---|---|
| **Floating, bouncing boats** | Boats moored in the bay near the start bounce, flip or fly. | The game simulates physics in steps of up to 100 ms here (`VICTORY_GAME_STEP_MS=100`), and boat buoyancy overshoots at that size. At 67 ms the boats are calm, but the whole game then runs in slow motion. Splitting the physics into smaller steps fixed the boats but broke walking, so it is off. Not fixed yet. |
| **Black flashes on the player** | The player's shirt or skin shows black triangles for a frame or two when turning. | Rare, and rarer since `VICTORY_SETTINGS_PIN=1` forced the game's ray-traced shadows off. The cause is not confirmed. |
| **Low frame rate** | About 8 real fps; busy streets go lower. | The card is the limit. Mesh shaders have to be emulated (about 40% of the card's time), and Polaris runs the game's compute shaders slowly. Lowering detail further gains almost nothing (level of detail 0.35 vs 1.0: 8.33 vs 8.19 fps). |
| **Frame generation smear** | Smearing around fast-moving cars and at screen edges while driving. | FSR 3.1 frame generation has little to work with at 8 fps. `VICTORY_FG_MOTION_GUARD` stops generating frames during fast camera turns. Turn frame generation off with `VICTORY_FIDELITYFX_FRAMEGEN=0`. |
| **Slight visual bugs** | Dithered foliage and some blotchy distant buildings; textures take a few seconds to sharpen. | The 720p render and the memory budget for an 8 GB card. |
| **Long first start** | 50 to 80 minutes of shader building before the first play. | Once only, while the loading screen is up. See [First start](#first-start). |
| **Memory** | With 16 GB, the game can be stopped when RAM runs out. | Close the browser and other large programs before playing. Save often. |
| **Render scale crash** | `VICTORY_FFX_SCALE=0.5` crashes. | Use 0.55 or more, or leave it unset (2/3). |

## Requirements

| | |
|---|---|
| **Graphics card** | AMD Radeon RX 580 8 GB, the only card tested. Other 8 GB Polaris cards (RX 470, 480, 570, 590) use the same chip family and should behave the same, but are untested. 4 GB cards do not have enough memory. |
| **CPU** | Tested on an Intel Core i3-12100F (4 cores, 8 threads). |
| **RAM** | 16 GB works, but it is tight. See [16 GB of RAM](docs/UPSTREAM-README.md#16-gb-of-ram). |
| **System** | Linux with the `amdgpu` kernel driver, tested on Arch Linux. Proton (tested with Proton Experimental) or Wine. |
| **Disk** | An SSD. The pipeline cache alone is about 8 GB; with the build tools and the patched Mesa, plan for roughly 30 GB. |
| **Game** | Your own Xbox Series copy of the game: the folder with `game_scarlett_master.exe` in it. Tested with build 1.0.2.1. |

**Windows is not supported, and this fork cannot simply be ported to it.** The game's memory is
mapped into the GPU by a patched Linux GPU driver (`patches/mesa.patch`) and a patched Wine
(`patches/wine.patch`). Windows has no equivalent of either. If you are on Windows with an
RX 580, look at [Old Wolf](https://github.com/bymsec/victory-rx580), a Windows launcher for the
same card. It needs 32 GB of RAM.

## Install

```sh
git clone https://github.com/HexDump0/lowrider.git
cd lowrider
./setup.sh                                # builds the patched Mesa, vkd3d-proton and Lowrider (takes a while)
./run.sh shaders                          # asks for your game folder, translates its shaders
echo "VICTORY_PRESET=lowrider" >> run.conf
./run.sh play
```

- `setup.sh` lists any missing tools and packages. The full list is in [docs/BUILD.md](docs/BUILD.md).
- Proton is found automatically. `PROTON=/path/to/proton` picks a different one;
  `USE_SYSTEM_WINE=1` uses your system Wine instead.
- On 16 GB of RAM, let the GPU use more system memory by adding
  `amdgpu.gttsize=11264 ttm.pages_limit=3145728` to the kernel command line, then reboot.

### First start

The first `./run.sh play` takes a long time, once:

1. **Learning** (in game, a few minutes). The game opens and records which shader pipelines it
   uses. A box at the bottom right counts them. Leave the game alone: it presses Enter by itself
   and closes when it is done.
2. **Building** (50 to 80 minutes). A Lowrider loading screen shows the count and time left
   while every pipeline is built for your card. If you close it or it stops, the next start
   picks up where it left off. More parallel jobs can finish sooner if you have the RAM:
   `./run.sh play VICTORY_WARM_JOBS=6`.
3. **Playing.** The game opens again, ready to play.

After a Lowrider update that changes the shader translator, the building step runs again.

### Playing

| Key | |
|---|---|
| `F3` | Hide or show the overlay |
| `Shift+F3` | Overlay mode: full, compact, fps only |
| `F3` + arrows | Move the overlay to another corner |
| `F1` | Settings menu (changes apply at the next start; `F10` saves and restarts) |

A controller works. For keyboard and mouse, set `VICTORY_KBM_PC=1`.
The layout is in [docs/CONTROLS.md](docs/CONTROLS.md).

The full overlay shows two big numbers. Yellow is the real frame rate the card renders. Cream
is the rate shown, which includes generated frames.

## The lowrider preset

[`presets/lowrider.conf`](presets/lowrider.conf) is the setup played on the RX 580.
It sets the Series S profile, low detail, a 1280x720 render shown at 1920x1080 with FSR 3.1,
FSR 3.1 frame generation, memory limits for an 8 GB card, and these changes for the card:

| Setting | What it does | Measured on the RX 580 |
|---|---|---|
| `VICTORY_MESH_VS=1` | Runs the game's mesh shaders as compute + vertex shaders (Polaris has no mesh shaders) | +20% in Old Wolf's tests; here part of a set of changes worth +5 to 15% at 1080p |
| `VICTORY_MESH_BATCH=8`, `VICTORY_MESH_BATCH_DIRECT=128` | Batches the emulated mesh draws: one barrier per batch instead of per draw | 4.5 to 7.9 fps at the start scene; +24 to 48% in busy scenes |
| `VICTORY_MESH_PRUNE=1` | Emulated mesh shaders write only what the pixel shader reads | about -9% registers and instructions per shader |
| `VICTORY_PACK_GROUPS=1` | Runs two of the console's 32-thread groups per 64-wide Polaris wave (clouds, fog) | card time 138 to 125 ms per frame |
| `VICTORY_GCN_LEGACY=1` | Uses GCN's own legacy multiply for the console's | about -18% instructions in sampled shaders |
| `VICTORY_WATER_SYNC=2`, `VICTORY_WATER_SYNC_TICK=2` | Boats read water heights two frames back | 7.8 to 8.5 real fps (no more waiting) |
| `VICTORY_SETTINGS_PIN=1` | Forces motion blur and ray-traced shadows off (the game ignores its settings file here) | Fixes glowing characters and cars |
| `VICTORY_FG_ASYNC=1` | Frame generation runs on its own compute queue | about +2% |
| `VKD3D_SWAPCHAIN_LATENCY_FRAMES=2` | Shorter presentation queue | Input lag from about 1 s to normal |

The switches marked (T) in the preset file are part of the pipeline cache. Changing one makes the
next start rebuild every pipeline. Any setting can be overridden in `run.conf`, or after the mode:
`./run.sh play VICTORY_FIDELITYFX_FRAMEGEN=0`. Every setting is listed in
[docs/SETTINGS.md](docs/SETTINGS.md).

## FAQ

**Why not FSR 4?**
FSR 4 needs a much newer card (RDNA 4; even RDNA 2 and 3 fall back to FSR 3.1 upstream).
Polaris gets FSR 3.1 for both upscaling and frame generation.

**Can I get more fps by lowering the settings?**
Barely. Most of the card's time goes to emulating mesh shaders and to the game's compute work,
not to detail. Draw distance and level of detail changes measured within noise. Effects that
cost the most are listed in [rx580/skip/README.md](rx580/skip/README.md) and can be switched
off individually with `VICTORY_SKIP_FILE`, at a visible cost.

**Can frame generation go past 2x?**
Not on Polaris. FSR 3.1 frame generation makes one frame between two real ones.

**The game's own graphics settings don't change anything.**
Under this layer the game ignores the advanced graphics settings in its settings file.
`VICTORY_SETTINGS_PIN=1` sets the important ones directly in the running game.

**Is it safe for my card?**
It runs the card at full load for as long as you play, like any demanding game. Temperatures are
on the overlay. Nothing is overclocked.

## Building and development

`./build.sh` builds the Windows executable. `./update.sh` merges upstream and rebuilds. The
upstream documentation, including diagnostics, benchmarks and patches, is in
[docs/UPSTREAM-README.md](docs/UPSTREAM-README.md), [docs/BUILD.md](docs/BUILD.md) and
[docs/DIAGNOSTICS.md](docs/DIAGNOSTICS.md).

## Credits

- [VIctory](https://github.com/Marvisak/VIctory) by Marvisak and contributors: the runtime itself.
- [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) by lobomfz and contributors: the Linux
  version with the shared-memory driver this fork is built on. Its own credits are in
  [docs/UPSTREAM-README.md](docs/UPSTREAM-README.md#credits).
- [victory-rx580 / Old Wolf](https://github.com/bymsec/victory-rx580) by bymsec: the idea of
  running mesh shaders as vertex shaders on the RX 580, the skip lists, the game step and ambient
  floor switches.
- [larp](https://github.com/larpcity/larp) and jaxe: fixes ported from them (stream budget,
  vertex range checks, water read-backs).
- Art: photos by Carol M. Highsmith (Library of Congress) and Marc Averette, public domain.
  Overlay font Oswald (SIL Open Font License). Details in [docs/art/lowrider/README.md](docs/art/lowrider/README.md).

## License

GPL-3.0-or-later, like the projects it is built on. See [LICENSE](LICENSE). Third-party notices
are in [THIRD-PARTY.md](THIRD-PARTY.md).
