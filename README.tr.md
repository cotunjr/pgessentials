# pgessentials

[English](README.md) | **Türkçe**

pgAdmin kurmadan PostgreSQL'in temel işleri: Windows, macOS ve Linux için tek ve küçük bir çalıştırılabilir dosya.

- Veritabanlarını boyut, bağlı oturum sayısı, sahip ve kodlama bilgisiyle listeleme
- Veritabanı oluşturma ve silme (adı elle yazarak onay, silmeden önce otomatik yedek)
- Düz `pg_dump` SQL'i içeren, tek dosyalık taşınabilir `.zip` yedek alma; istenirse yalnız şema, yalnız veri ya da seçili tablolar
- `.zip`, `.sql` veya özel biçimli (custom-format) dump dosyalarından güvenli geri yükleme: önce her zaman geçici bir veritabanına yüklenir, sonra yerine geçirilir. Canlı veritabanının üzerine asla yazılmaz; önceki veritabanı `<ad>_old_<zaman>` adıyla saklanır.
- Tabloları salt-okunur, birincil anahtara göre sayfalanmış olarak görüntüleme; milyon satırlık tablolarda da hızlı
- Sekmeli SQL sorgu aracı, her sekme bir veritabanında: ifadeler pgAdmin'in sorgu aracındaki gibi autocommit ile çalışır; `BEGIN` … `COMMIT` birden fazla çalıştırmaya yayılabilir, açık transaction rozeti ve Kaydet/Geri al düğmeleriyle. F5 ya da Ctrl/Cmd+Enter seçili metni (yoksa tümünü) çalıştırır, F7 / Shift+F7 planı gösterir, F8 sonucu CSV olarak kaydeder; sözdizimi renklendirme, tabloda sonuçlar, bellekte sorgu geçmişi
- pgAdmin tarzı ikonlu gezgin ağacı: sunucu → veritabanları → şemalar → tablolar, görünümler, somut görünümler, fonksiyonlar, sequence'lar ve tipler → sütunlar, kısıtlar, indexler, trigger'lar ve bölümler; eklentiler, giriş/grup rolleri ve tablespace'ler. Alt düğümler açılınca yüklenir; yüklü ağaçta süzme ya da bütün veritabanında arama (Alt+Shift+S)
- Her düğümde sağ tık menüsü: veriyi göster, satır say, sorgu aracı, CREATE/SELECT/INSERT/UPDATE/DELETE betikleri, bakım, tablo yedeği, somut görünüm yenileme, ad ya da bağlantı URL'si kopyalama (parola asla), boşaltma ve silme (adı yazarak onay, varsayılan olarak önce tablo yedeği)
- Nesne paneli: Özellikler, SQL (katalogdan üretilen DDL), İstatistikler, Bağımlılıklar ve Bağımlılar
- Sunucu panosu: canlı oturumlar, çalışma süresi, beklemeler, engelleyen oturumlar ve kilitler; sorguyu iptal etme ya da oturumu sonlandırma
- Bakım: veritabanı ya da tablo için VACUUM (ANALYZE), ANALYZE ve REINDEX; ilerleme ve iptal ile
- Kayıtlı sunucular ve SSL modları (disable, prefer, require, verify-full)

Parolalar, bağlantı dizeleri, SQL metni ve hücre değerleri hiçbir zaman loga yazılmaz. Parolalar ve SQL metni diske kaydedilmez.

![Genel bakış](docs/screenshots/overview.png)
![Tablolar](docs/screenshots/tables.png)
![SQL](docs/screenshots/sql.png)

## İndirme

Sisteminize uygun arşivi [Releases](https://github.com/cotunjr/pgessentials/releases) sayfasından indirin ve `SHA256SUMS` ile doğrulayın.

- **Windows:** exe henüz kod imzalı değil, bu yüzden ilk açılışta SmartScreen uyarı verebilir: *Ek bilgi → Yine de çalıştır* seçin. Yönetici yetkisi gerektirmez.
- **macOS:** imzasız; ilk açılışta dosyaya sağ tıklayıp *Aç* seçin.
- **Linux:** Vulkan gerekir. GPU sürücüsü olmayan makinelerde (sanal makineler) Mesa'nın yazılımsal sürücüsünü kurun (`mesa-vulkan-drivers`, lavapipe).

Yedekleme ve geri yükleme, her PostgreSQL sunucu kurulumuyla gelen istemci araçlarını (`pg_dump`, `psql`, `pg_restore`) kullanır. Bu araçlar otomatik bulunur (Windows kayıt defteri, standart kurulum klasörleri, `PATH`); uygulama içinden klasör de seçilebilir. Araçların sürümü sunucununkinden eski olmamalıdır.

## Derleme

```sh
cargo build --release -p pgessentials
cargo test
# kullanıcının veritabanı oluşturabildiği bir sunucuya karşı entegrasyon testleri:
PGESSENTIALS_TEST_URL="host=127.0.0.1 port=5432 user=postgres dbname=postgres" cargo test -p pgessentials-core --test integration
```

Windows release derlemeleri, yalnız Windows'ta çalışan `fxc.exe` ile derlenmiş D3D11 shader'larını gömer. macOS veya Linux'tan çapraz derleme için (`cargo xwin build --release`) bir sürümdeki `gpui_renderer_d3d11-<sürüm>-shaders.zip` dosyasını açın (sürüm, `Cargo.lock` içindeki `gpui_renderer_d3d11` ile aynı olmalı) ve `GPUI_SHADERS_DIR` değişkenine o klasörü verin.

## Kendi derlemeniz

Ürünler, depoyu çatallamadan kendi markalı derlemelerini çıkarabilir: `pgessentials` crate'ine bir git etiketi üzerinden bağımlı olup bir `Profile` verin. `ConnectionDefaults::password` maskeli parola alanını doldurur (yalnız bellekte, kaydedilmez); `auto_connect(true)` pencere açılır açılmaz varsayılanlara bağlanır; `tool_dirs` istemci araç klasörü ekler (ör. programla birlikte dağıtılan araçlar).

```rust
use pgessentials::{ConnectionDefaults, Profile, SqlRule, Text};

fn main() {
    pgessentials::run(
        Profile::new()
            .app_name("My DB Tool")
            .app_id("my-db-tool")
            .connection_defaults(ConnectionDefaults { port: Some(5433), ..Default::default() })
            .backup_prefix("mytool")
            .guarded_processes(["MyApp.exe"])
            .tool_dirs(["pg/bin"])
            .auto_connect(true)
            .ssl_mode(pgessentials::SslMode::Require)
            .sql_rules([SqlRule::forbid_prefix(&["TRUNCATE"], Text::new("TRUNCATE is disabled.", "TRUNCATE kapalı."))]),
    );
}
```

## Lisans

Tercihinize göre [Apache License, Version 2.0](LICENSE-APACHE) veya [MIT lisansı](LICENSE-MIT) altında lisanslanmıştır.

Aksini açıkça belirtmediğiniz sürece, bu çalışmaya dahil edilmek üzere bilerek gönderdiğiniz her katkı, Apache-2.0 lisansında tanımlandığı şekliyle, ek bir şart olmaksızın yukarıdaki gibi çift lisanslı olur.
