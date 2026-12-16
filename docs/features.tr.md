# Özellikler

[English](features.md) | **Türkçe** · [README'ye dön](../README.tr.md)

## Gezgin ağacı

pgAdmin tarzı ikonlu ağaç: sunucu → veritabanları → şemalar → tablolar, görünümler, somut görünümler, fonksiyonlar, sequence'lar ve tipler → sütunlar, kısıtlar, indexler, trigger'lar ve bölümler; eklentiler, giriş/grup rolleri ve tablespace'ler. Alt düğümler açılınca yüklenir. Yüklü ağaçta süzme ya da Alt+Shift+S ile bütün veritabanında arama.

Her düğümde sağ tık menüsü: veriyi göster, satır say, sorgu aracı, CREATE/SELECT/INSERT/UPDATE/DELETE betikleri, bakım, tablo yedeği, somut görünüm yenileme, ad ya da bağlantı URL'si kopyalama (parola asla), boşaltma ve silme (adı yazarak onay, varsayılan olarak önce tablo yedeği).

![Genel bakış](screenshots/overview.png)

## Veritabanları

- Boyut, bağlı oturum sayısı, sahip ve kodlama bilgisiyle liste
- Oluşturma ve silme; silmek için ad elle yazılır ve önce yedek alınır

## Tablolar

Salt-okunur, birincil anahtara (yoksa `ctid`'e) göre sayfalanır; milyon satırlık tablolarda da hızlıdır. Sütuna göre süzme, sayfayı CSV olarak kopyalama.

![Tablolar](screenshots/tables.png)

## SQL sorgu aracı

Sekmeli, her sekme bir veritabanında. İfadeler pgAdmin'in sorgu aracındaki gibi autocommit ile çalışır; `BEGIN` … `COMMIT` birden fazla çalıştırmaya yayılabilir, açık transaction rozeti ve Kaydet/Geri al düğmeleriyle.

| Tuş | İşlem |
|---|---|
| F5, Ctrl/Cmd+Enter | Seçili metni, yoksa tümünü çalıştır |
| F7 / Shift+F7 | EXPLAIN / EXPLAIN ANALYZE |
| F8 | Sonucu CSV olarak kaydet |

Sözdizimi renklendirme, tabloda sonuçlar, bellekte sorgu geçmişi.

![SQL](screenshots/sql.png)

## Nesne paneli

Seçili düğüm için Özellikler, SQL (katalogdan üretilen DDL), İstatistikler, Bağımlılıklar ve Bağımlılar.

![Nesne](screenshots/object.png)

## Sunucu panosu ve bakım

- Canlı oturumlar, çalışma süresi, beklemeler, engelleyen oturumlar ve kilitler; sorguyu iptal etme ya da oturumu sonlandırma
- Veritabanı ya da tablo için VACUUM (ANALYZE), ANALYZE ve REINDEX; ilerleme ve iptal ile

![Sunucu](screenshots/server.png)

## Yedekleme ve geri yükleme

- Düz `pg_dump` SQL'i içeren, tek dosyalık taşınabilir `.zip` yedek; istenirse yalnız şema, yalnız veri ya da seçili tablolar
- `.zip`, `.sql` veya özel biçimli (custom-format) dump dosyalarından geri yükleme. Önce her zaman geçici bir veritabanına yüklenir, sonra yerine geçirilir. Canlı veritabanının üzerine asla yazılmaz; önceki veritabanı `<ad>_old_<zaman>` adıyla saklanır.

PostgreSQL istemci araçları (`pg_dump`, `psql`, `pg_restore`) her PostgreSQL sunucu kurulumuyla gelir. Otomatik bulunurlar (Windows kayıt defteri, standart kurulum klasörleri, `PATH`); uygulama içinden klasör de seçilebilir. Araçların sürümü sunucununkinden eski olmamalıdır.

## Bağlantılar

Kayıtlı sunucular ve SSL modları: disable, prefer, require, verify-full.

## Gizlilik

Parolalar, bağlantı dizeleri, SQL metni ve hücre değerleri hiçbir zaman loga yazılmaz. Parolalar ve SQL metni diske kaydedilmez.
