# Derleme

[English](building.md) | **Türkçe** · [README'ye dön](../README.tr.md)

```sh
cargo build --release -p pgessentials
cargo test
# kullanıcının veritabanı oluşturabildiği bir sunucuya karşı entegrasyon testleri:
PGESSENTIALS_TEST_URL="host=127.0.0.1 port=5432 user=postgres dbname=postgres" cargo test -p pgessentials-core --test integration
```

Linux'ta GPUI'nin olağan paketleri gerekir: `libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan-dev libssl-dev pkg-config`.

## Windows için çapraz derleme

Windows release derlemeleri, yalnız Windows'ta çalışan `fxc.exe` ile derlenmiş D3D11 shader'larını gömer. macOS veya Linux'tan çapraz derleme için (`cargo xwin build --release`) bir sürümdeki `gpui_renderer_d3d11-<sürüm>-shaders.zip` dosyasını açın (sürüm, `Cargo.lock` içindeki `gpui_renderer_d3d11` ile aynı olmalı) ve `GPUI_SHADERS_DIR` değişkenine o klasörü verin.

## Sürümler

CI her push'ta değil; pull request'lerde ve sürüm çıkarılırken ilk adım olarak çalışır. `v*` etiketi push'lanınca önce kontroller çalışır, ardından her platform için derlenir ve `SHA256SUMS` ile birlikte GitHub release yayımlanır.
