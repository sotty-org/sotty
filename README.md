# Sotty

Sotty is a terminal for macOS built for working with AI coding agents. Its terminal emulator (`sotty-vt`) and GPU renderer (`sotty-render`, wgpu) are written in Rust; the macOS app is a thin AppKit shell around them. The companion iPhone app lives in `ios/`.

## Download

Get the notarized disk image from [Releases](https://github.com/sotty-org/sotty/releases/latest). Sotty checks for updates itself: when a new version is downloaded, a restart button appears in the corner of the sidebar.

## Build

Requires a Rust toolchain and a full Xcode.

```sh
scripts/macos-dev.sh debug --run      # build and run a debug app
scripts/macos-dev.sh release          # build target/xcode/Release/Sotty.app
```

Design notes are in `docs/design/` (in Chinese).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option. Third-party code carries its own license next to it; `scripts/third-party-licenses.sh` collects them for the app bundle.
