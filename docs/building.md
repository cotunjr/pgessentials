# Building

**English** | [Türkçe](building.tr.md) · [Back to README](../README.md)

```sh
cargo build --release -p pgessentials
cargo test
# integration tests against a server where the user may create databases:
PGESSENTIALS_TEST_URL="host=127.0.0.1 port=5432 user=postgres dbname=postgres" cargo test -p pgessentials-core --test integration
```

Linux needs the usual GPUI packages: `libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan-dev libssl-dev pkg-config`.

## Cross-compiling for Windows

Windows release builds embed D3D11 shaders compiled by `fxc.exe`, which runs only on Windows. To cross-compile from macOS or Linux (`cargo xwin build --release`), unpack `gpui_renderer_d3d11-<version>-shaders.zip` from a release (the version must match `gpui_renderer_d3d11` in your `Cargo.lock`) and set `GPUI_SHADERS_DIR` to that folder.

## Releases

CI runs on pull requests and as the first step of a release, not on every push. Pushing a `v*` tag runs the checks, then builds for every platform and publishes a GitHub release with `SHA256SUMS`.
