# pgessentials

[English](README.md) | **Türkçe**

pgAdmin kurmadan PostgreSQL'in temel işleri: Windows, macOS ve Linux için tek ve küçük bir çalıştırılabilir dosya.

- Veritabanlarını boyut, bağlı oturum sayısı, sahip ve kodlama bilgisiyle listeleme
- Veritabanı oluşturma ve silme (adı elle yazarak onay, silmeden önce otomatik yedek)
- Düz `pg_dump` SQL'i içeren, tek dosyalık taşınabilir `.zip` yedek alma
- `.zip`, `.sql` veya özel biçimli (custom-format) dump dosyalarından güvenli geri yükleme: önce her zaman geçici bir veritabanına yüklenir, sonra yerine geçirilir. Canlı veritabanının üzerine asla yazılmaz; önceki veritabanı `<ad>_old_<zaman>` adıyla saklanır.
- Tabloları salt-okunur, birincil anahtara göre sayfalanmış olarak görüntüleme; milyon satırlık tablolarda da hızlı
- SQL sorgu aracı: ifadeler pgAdmin'in sorgu aracındaki gibi autocommit ile çalışır; `BEGIN` … `COMMIT` birden fazla çalıştırmaya yayılabilir

Parolalar, bağlantı dizeleri, SQL metni ve hücre değerleri hiçbir zaman loga ya da diske yazılmaz.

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

## Kendi derlemeniz

Ürünler, depoyu çatallamadan kendi markalı derlemelerini çıkarabilir: `pgessentials` crate'ine bir git etiketi üzerinden bağımlı olup bir `Profile` verin.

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
            .sql_rules([SqlRule::forbid_prefix(&["TRUNCATE"], Text::new("TRUNCATE is disabled.", "TRUNCATE kapalı."))]),
    );
}
```

## Lisans

Tercihinize göre [Apache License, Version 2.0](LICENSE-APACHE) veya [MIT lisansı](LICENSE-MIT) altında lisanslanmıştır.

Aksini açıkça belirtmediğiniz sürece, bu çalışmaya dahil edilmek üzere bilerek gönderdiğiniz her katkı, Apache-2.0 lisansında tanımlandığı şekliyle, ek bir şart olmaksızın yukarıdaki gibi çift lisanslı olur.
