<p align="center">
  <img src="docs/art/lowrider/png/banner.png" alt="Lowrider" width="100%">
</p>

<p align="center">
  <img src="docs/art/lowrider/png/wordmark.png" alt="Lowrider" width="380">
</p>

<p align="center">
  <b>The Xbox Series title on an AMD RX 580, on Linux.</b><br>
  No mesh shaders, no ray tracing, 8 GB, 16 GB of RAM. Still playable.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/GPU-RX%20580%208GB-ff3f7a?style=for-the-badge" alt="GPU: RX 580 8GB">
  <img src="https://img.shields.io/badge/OS-Linux%20only-ff7a4f?style=for-the-badge" alt="OS: Linux only">
  <img src="https://img.shields.io/badge/FPS-8%20real%20%7C%2016%20shown-ffb347?style=for-the-badge" alt="FPS: 8 real, 16 shown">
  <br>
  <img src="https://img.shields.io/badge/status-experimental-2c2930?style=for-the-badge" alt="Status: experimental">
  <img src="https://img.shields.io/badge/built%20with-AI%20help-2c2930?style=for-the-badge" alt="Built with AI help">
  <img src="https://img.shields.io/badge/license-GPL--3.0-2c2930?style=for-the-badge" alt="License: GPL-3.0">
</p>

<p align="center">
  <a href="#install">Install</a> &nbsp;|&nbsp;
  <a href="#known-issues">Known issues</a> &nbsp;|&nbsp;
  <a href="#the-preset">The preset</a> &nbsp;|&nbsp;
  <a href="#faq">FAQ</a>
</p>

<table>
  <tr>
    <td width="50%"><img src="docs/art/lowrider/png/hud-full.png" alt="Overlay"></td>
    <td width="50%"><img src="docs/art/lowrider/png/loading.png" alt="Loading screen"></td>
  </tr>
  <tr>
    <td align="center"><sub>Overlay: real fps in yellow, shown fps in cream</sub></td>
    <td align="center"><sub>First start: shaders built once, resumes if stopped</sub></td>
  </tr>
</table>

> [!NOTE]
> Made with a lot of AI help (Claude, by Anthropic). Every change was tested and played on a real
> RX 580, but expect rough edges.

> [!IMPORTANT]
> No game files included. Bring your own legal copy. Not affiliated with the game's developer or
> publisher.

## Known issues

| Issue | What you see |
|---|---|
| **Boats** | Boats near the start bounce, flip or fly. Physics steps are too long at this frame rate. |
| **Player flashing** | Rare black triangles on the player's clothes for a frame when turning. |
| **Frame rate** | About 8 real fps, lower in busy streets. The card is the limit, not the settings. |
| **Frame generation** | Smears around fast cars. Off: `VICTORY_FIDELITYFX_FRAMEGEN=0`. |
| **Visual bugs** | Dithered foliage, blotchy far buildings, textures slow to sharpen. |
| **First start** | 50 to 80 min of shader building, once. |
| **RAM** | With 16 GB, close the browser first and save often. |

## Performance

RX 580 8 GB, i3-12100F, 16 GB RAM, 1080p output from a 720p render.

| | Real fps | Shown fps |
|---|---|---|
| First run on this card (720p) | 5.7 | |
| Lowrider (1080p output) | **8.5** | **~16** |

## Install

Needs: Linux, an 8 GB Polaris card (RX 470/480/570/580/590, only the 580 tested), 16 GB RAM,
an SSD with ~30 GB free, Proton or Wine, and your copy of the game (the folder with
`game_scarlett_master.exe`).

```sh
git clone https://github.com/HexDump0/lowrider.git && cd lowrider
./setup.sh                                  # patched Mesa, vkd3d-proton, Lowrider
./run.sh shaders                            # asks for your game folder
echo "VICTORY_PRESET=lowrider" >> run.conf
./run.sh play
```

**First start:** the game opens, learns its shaders and closes by itself. Then the loading screen
builds them (50 to 80 min). Then the game opens, ready to play.

On 16 GB, add `amdgpu.gttsize=11264 ttm.pages_limit=3145728` to the kernel command line.
More in [docs/BUILD.md](docs/BUILD.md).

**Windows?** No. The memory sharing needs a patched Linux GPU driver and Wine. For Windows, see
[Old Wolf](https://github.com/bymsec/victory-rx580) (needs 32 GB RAM).

## Controls

| Key | Does |
|---|---|
| `F3` / `Shift+F3` | Hide overlay / change overlay mode |
| `F1` | Settings menu |
| Controller | Works. Keyboard and mouse: `VICTORY_KBM_PC=1` ([layout](docs/CONTROLS.md)) |

## The preset

[`presets/lowrider.conf`](presets/lowrider.conf): Series S profile, low detail, 720p render to
1080p with FSR 3.1, FSR 3.1 frame generation. What makes the RX 580 work:

| Change | Gain |
|---|---|
| Mesh shaders run as compute + vertex shaders | Makes it run at all (Polaris has none) |
| Batched mesh draws | +24 to 48% in busy scenes |
| Two 32-thread groups per GCN wave (clouds, fog) | card time 138 to 125 ms |
| GCN legacy multiply, pruned mesh outputs | ~10 to 18% fewer instructions |
| Water read two frames back | 7.8 to 8.5 fps |
| Short present queue | input lag from ~1 s to normal |

Override anything in `run.conf`. All settings: [docs/SETTINGS.md](docs/SETTINGS.md).

## FAQ

<details>
<summary><b>Why not FSR 4?</b></summary>
FSR 4 needs RDNA 4. Polaris gets FSR 3.1 for upscaling and frame generation.
</details>

<details>
<summary><b>Will lower settings give more fps?</b></summary>
Barely. Lowering level of detail measured 8.19 vs 8.33 fps. The time goes to emulating mesh
shaders and the game's compute work.
</details>

<details>
<summary><b>Why do the game's own graphics settings do nothing?</b></summary>
The game ignores them here. The preset sets the important ones directly (<code>VICTORY_SETTINGS_PIN=1</code>).
</details>

<details>
<summary><b>Will it hurt my card?</b></summary>
No more than any heavy game. Nothing is overclocked. Temperatures are on the overlay.
</details>

## Credits

[VIctory](https://github.com/Marvisak/VIctory) (Marvisak and contributors) |
[VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) (lobomfz), the base of this fork |
[Old Wolf](https://github.com/bymsec/victory-rx580) (bymsec), mesh-as-vertex-shader idea and skip lists |
[larp](https://github.com/larpcity/larp) and jaxe, ported fixes.
Photos: Carol M. Highsmith and Marc Averette (public domain). Font: Oswald (OFL).
Upstream docs: [docs/UPSTREAM-README.md](docs/UPSTREAM-README.md).

GPL-3.0-or-later. See [LICENSE](LICENSE).
