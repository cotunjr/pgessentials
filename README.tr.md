# pgessentials

[English](README.md) | **Türkçe**

pgAdmin kurmadan PostgreSQL'in temel işleri: Windows, macOS ve Linux için tek ve küçük bir çalıştırılabilir dosya.

- Sunucu, veritabanı, şema ve nesneler pgAdmin tarzı bir ağaçta
- Sekmeli SQL sorgu aracı: gerçek transaction, EXPLAIN ve CSV dışa aktarma
- Taşınabilir `.zip` yedek ve güvenli geri yükleme: canlı veritabanının üzerine asla yazılmaz
- Tabloları salt-okunur gezme, milyon satırlık tablolarda da hızlı
- Oturumları ve kilitleri izleme, sorgu iptali, VACUUM / ANALYZE / REINDEX

![Genel bakış](docs/screenshots/overview.png)

## İndirme

Sisteminize uygun arşivi [Releases](https://github.com/cotunjr/pgessentials/releases) sayfasından indirin ve `SHA256SUMS` ile doğrulayın.

- **Windows:** henüz kod imzalı değil; SmartScreen uyarırsa *Ek bilgi → Yine de çalıştır* seçin. Yönetici yetkisi gerekmez.
- **macOS:** imzasız; ilk açılışta dosyaya sağ tıklayıp *Aç* seçin.
- **Linux:** Vulkan gerekir (GPU sürücüsü olmayan makinelerde `mesa-vulkan-drivers`).

Yedekleme ve geri yükleme, herhangi bir PostgreSQL kurulumundaki `pg_dump`, `psql` ve `pg_restore` araçlarını kullanır; araçlar otomatik bulunur.

## Belgeler

- [Özellikler](docs/features.tr.md): uygulamanın yaptığı her şey, güvenlik kuralları, ekran görüntüleri
- [Derleme](docs/building.tr.md): derleme, testler, Windows için çapraz derleme
- [Kendi derlemeniz](docs/embedding.tr.md): `Profile` ile markalı derleme çıkarma

## Lisans

Tercihinize göre [Apache License, Version 2.0](LICENSE-APACHE) veya [MIT lisansı](LICENSE-MIT) altında lisanslanmıştır.

Aksini açıkça belirtmediğiniz sürece, bu çalışmaya dahil edilmek üzere bilerek gönderdiğiniz her katkı, Apache-2.0 lisansında tanımlandığı şekliyle, ek bir şart olmaksızın yukarıdaki gibi çift lisanslı olur.
