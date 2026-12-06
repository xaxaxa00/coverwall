# coverwall

**Author:** zefi  
**License:** MIT

A small Hyprland utility that follows MPRIS players with `playerctl`, extracts a palette from album art, and recolors a base wallpaper in OKLab. By default it creates a smooth spatial gradient: colors are sampled from a 3×3 grid on the cover and softly blended across matching wallpaper areas, while preserving the wallpaper's luminance and detail. It uses `awww` when available and falls back to `swww`.

## Screenshots

### Before

![Wallpaper before coverwall effects](screenshots/coverwall-before.png)

### Gradient effect

<p align="center">
  <img src="screenshots/coverwall-gradient-01.png" width="48%" alt="Gradient effect, sample 1">
  <img src="screenshots/coverwall-gradient-02.png" width="48%" alt="Gradient effect, sample 2">
  <img src="screenshots/coverwall-gradient-03.png" width="48%" alt="Gradient effect, sample 3">
</p>

### Uniform effect

<p align="center">
  <img src="screenshots/coverwall-uniform-01.png" width="48%" alt="Uniform effect, sample 1">
  <img src="screenshots/coverwall-uniform-02.png" width="48%" alt="Uniform effect, sample 2">
  <img src="screenshots/coverwall-uniform-03.png" width="48%" alt="Uniform effect, sample 3">
</p>

## Requirements

- `awww` (preferred) or `swww`
- `playerctl`
- `hyprctl` for automatic transition FPS

## Build

```sh
cargo build --release
install -Dm755 target/release/coverwall ~/.local/bin/coverwall
```

## Run

```sh
coverwall --wallpaper "$HOME/Pictures/wallpaper.png"
```

Options: `--effect gradient|uniform` (default `gradient`), `--strength` (0–1, default 0.75), `--duration` (seconds, default 1.5), `--fps` (override detected monitor refresh), `--debounce` (seconds, default 4), and `--player` (playerctl player name filter). Use `--effect uniform` for the original whole-cover palette mapping.

`coverwall` starts the wallpaper daemon if needed, applies the default wallpaper at startup, then watches `playerctl --follow`. Album art supports local files, HTTP(S), and base64 image data URLs. Generated artwork is written to `/tmp/coverwall_active.png`; Ctrl+C and SIGTERM are handled cleanly.

## License

This project is licensed under the MIT License. See [LICENSE](LICENSE) for details.
