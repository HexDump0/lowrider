# Lowrider art

Art for Lowrider, the RX 580 build. Everything here is generated from files in this folder and
`../concepts/assets/`.

| File | Use |
|---|---|
| `png/banner.png` (2400x1200) | README header |
| `png/social-preview.png` (1280x640) | GitHub social preview |
| `wordmark*.svg`, `png/wordmark*.png` | Text logo: GTA style, mono, white |
| `wordmark-sunset.svg`, `stacked*.svg` | Logo lockups with "RX 580 BUILD" |
| `icon.svg`, `png/icon/`, `lowrider.ico` | Launcher and app icon, 16 to 512 px |
| `hud-badge.svg`, `png/hud-badge.png` | Badge baked into the in-game overlay |
| `png/hud-full.png` | Detailed overlay (full mode) at 1920x1080, sample numbers |
| `png/hud-modes.png` | Full, compact and fps modes side by side |
| `hud.css` | Overlay colours, sizes and layout to copy into the real overlay |
| `png/loading.png` | Loading screen for the first-launch shader warm-up |
| `loading-bg.html` | The loading screen without text: baked to `crates/victory-gpu/assets/lowrider/loading-bg.png` (1280x720); the game draws the text |
| `png/mugshot.png` | The card's booking photo, used in the banner |

## Rebuilding

- Logos: `python3 make_logos.py <path to Pricedown Bl.otf> .` then `rsvg-convert` for PNGs.
- Banner, HUD mockups, loading screen: open the `.html` files in Chromium, or
  `chromium --headless=new --allow-file-access-from-files --window-size=W,H --screenshot=out.png file://...`.

## Sources and licences

- Pricedown Black, Typodermic Desktop EULA: rendered into images and outlined logos only.
  The font file is not in this repository and must not be added, and it must not be used as a
  font in the game or overlay. The overlay shows the logo as the baked `hud-badge` image.
- Oswald (SIL OFL), used for overlay text: may ship with the game. The build embeds static ASCII
  cuts with tabular digits from `crates/victory-gpu/assets/lowrider/`.
- Photos: see `../concepts/assets/SOURCES.txt` (public domain: Carol M. Highsmith, Marc Averette,
  Radomianin). The graphics card photo is a placeholder of unknown licence: replace it with your own
  photo before publishing.
