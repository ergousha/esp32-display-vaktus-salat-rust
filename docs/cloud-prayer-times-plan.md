# Bulut Tabanlı Namaz Vakitleri, Lazy-Cache Konum Arama ve Shadow Konfigürasyon Planı

## 1. Amaç

Bu belge, `esp32-display-vaktus-salat-rust` (Vaktu's-Salât) cihazının doğrudan harici API'a (`ezanvakti.emushaf.net`) yaptığı tüm HTTPS çağrılarını kaldırarak; namaz vakitlerini, konum aramasını ve cihaz konfigürasyonunu cihazın halihazırda bağlı olduğu **AWS IoT Core** altyapısı üzerinden yönetmenin mimarisini, gerekçelerini ve uygulama planını tanımlar.

Temel hedefler:

1. **Cihazdan harici API bağımlılığını tamamen kaldırmak:** Namaz vakitleri (`/vakitler/{ilce}`) ve konum listeleri (`/ulkeler`, `/sehirler/{id}`, `/ilceler/{id}`) yalnızca bulut katmanı üzerinden `ezanvakti.emushaf.net` servisine gider; ESP32 yalnızca mevcut AWS IoT Core mTLS/MQTT oturumunu kullanır.
2. **Yalnızca seçili ilçelerin vakitlerini çekmek ve yedeklemek:** `emushaf`'tan tüm ilçeleri toplu çekmek yerine, yalnızca aktif cihazların talep ettiği `district_id`'ler çekilir ve Amazon S3'te hem güncel önbellek hem tarihsel arşiv olarak yedeklenir.
3. **Konum listelerini lazy read-through cache olarak sunmak:** Tüm ülke/şehir/ilçe ağacını önceden kazımak (bulk-crawl) yerine, yalnızca kullanıcı arama yaptığında ilgili seviye çekilip S3'te önbelleklenir ve sunucu tarafında filtrelenerek cihaza en fazla 7 eşleşen sonuç gönderilir.
4. **Cihaz konfigürasyonunu `vaktus` Device Shadow üzerinden görünür ve düzenlenebilir yapmak:** Seçili konum, dil, tarih modu ve vakit önbelleği özeti `vaktus` named shadow üzerinden çift yönlü (`reported` / `desired`) senkronize edilir; mevcut platform portalında (`iot-platform-infra/portal`) ek portal kodu yazılmadan görüntülenebilir ve `Set desired state` üzerinden düzenlenebilir.
5. **Maliyet verimliliği ve platform kurallarına tam uyum:** Mevcut `iot-platform-infra` izinleri ve `iot-device-sdk/tflint/policies/cloud.rego` politika kurallarına %100 uyumlu olarak 1 cihaz (ve küçük filolar) için pratikte sıfıra yakın ek AWS maliyeti sağlamak.

### Kapsam ve Kabul Edilen Ödünleşimler

- Şu anda yerel olarak bağlı tek bir geliştirme cihazı vardır; NVS önbellek/konfigürasyon formatında geriye dönük uyumluluk zorunluluğu olmadan temiz değişiklik yapılabilir.
- Harici veri kaynağı olarak şimdilik **yalnızca `ezanvakti.emushaf.net`** kullanılacaktır; ikincil/yedek harici API eklenmeyecektir.
- Namaz vakitleri ve konum araması artık buluta bağlıdır (devreye alınmamış cihazlar veya guard kesintisi sırasında yeni veri çekilemez; cihaz mevcut NVS önbelleğiyle çalışmaya devam eder).
- **Zamanlanmış yenileme (EventBridge Scheduler) v1'de kapsam dışıdır:** Cihazlar önbellekte `< 7 gün` kaldığında zaten on-demand talep gönderir ve Lambda S3 verisi eskiyse yeniler. Scheduler'ın v1'den çıkarılması; ekstra IAM izinlerini (`ListThingsInThingGroup`, `GetThingShadow`), recursive canary grup kenar durumunu, kill-switch'i atlayan IAM publish riskini ve filo büyüdüğünde `publish-5m` alarmını tetikleme riskini tamamen ortadan kaldırır. *(İleride gerekirse yalnızca S3'ü ısıtan, MQTT publish yapmayan ve guard SSM durumunu kontrol eden ayrı bir görev olarak eklenebilir.)*
- **Platform UI (`iot-platform-infra/portal`) değiştirilmez:** `PLATFORM.md §10` gereği platform portalı ürün-bağımsız kalır; `Devices.tsx` mevcut `vaktus` shadow JSON'ını halihazırda gösterir ve owner'ların `desired` güncellemesine izin verir.

---

## 2. Sebepler ve Mimari Gerekçeler

### 2.1. Harici API Risklerinin İzolasyonu ve Yedeklilik

- Cihaz şu an doğrudan gönüllü barındırılan `ezanvakti.emushaf.net` servisini çağırıyor (`src/prayer.rs`, `src/location.rs`).
- Servisin domain, JSON şeması veya TLS politikası değiştiğinde tüm cihazlara acil OTA çıkarmak gerekir. Bulut katmanı bu bağımlılığı tek noktada izole eder: kaynak veya şema değişikliği yalnızca Lambda güncellenerek firmware'e dokunmadan çözülür.
- Aynı ilçeyi kullanan birden fazla cihaz harici API'a ayrı ayrı istek atmak yerine buluttaki S3 önbelleğini paylaşır; rate-limit / engel riski sıfırlanır.
- Harici API geçici kesintiye uğradığında (HTTP 502 / zaman aşımı), S3'teki son geçerli kopya (**stale-while-revalidate**) sunulmaya devam eder.

### 2.2. ESP32 Donanım, `device-sdk` ve `emushaf` API Kısıtları

Kod tabanı ve canlı API ölçümleri, tasarımın sınırlarını doğrudan belirler:

| Kısıt | Mevcut Durum / Ölçüm | Mimariye Etkisi |
| --- | --- | --- |
| **RAM / Heap** | Klasik ESP32, **PSRAM yok**, AWS IoT bağlıyken ~57 KB boş heap (`sdkconfig.defaults`) | Eşzamanlı ikinci HTTPS/mbedTLS bağlantısının kalkması heap parçalanması ve OOM riskini azaltır. |
| **Main task stack** | `CONFIG_ESP_MAIN_TASK_STACK_SIZE = 32768` — konum ekranındaki mbedTLS el sıkışması için 32 KB'ye çıkarıldı | Harici HTTPS kalkınca stack düşürülebilir; 16 KB altına inmeden önce klavye/ayarlar/framebuffer akışlarında `uxTaskGetStackHighWaterMark` ile doğrulama yapılır. *(Not: `CONFIG_MBEDTLS_CERTIFICATE_BUNDLE=y` OTA indirmesi için `device-sdk/src/ota.rs` tarafından kullanıldığından açık kalır.)* |
| **NVS bölümü** | `partitions.csv` içinde **24 KiB** (`0x6000`) ile dondurulmuş | 1 yıllık ham JSON (~54 KB) NVS'e sığmaz. Tarihsel arşiv S3'te tutulur; cihaza kompakt 32 günlük pencere (~2.4 KB) gönderilir. |
| **`device-sdk` MQTT limiti** | `MAX_MESSAGE = 16 KiB` (parçalı alım destekli), varsayılan `buffer_size = 4096 B` (`mqtt.rs`) | `/ilceler/721` (Hollanda) ham **18.2 KB** (282 ilçe) dönüyor ve **16 KiB sert sınırını aşıyor**. `src/location_setup.rs` ekranda zaten **en fazla 7 sonuç (`MAX_RESULTS = 7`)** gösterdiği için filtrelemeyi bulutta yapıp ~400 B yanıt dönmek 16 KiB sınırını ve OOM riskini kökten çözer. Vakit paketinin ~2.4 KB ile 4096 B buffer'a tek parça sığması da ek bir avantajdır. |
| **Cihaz publish bütçesi** | `device-core/src/limiter.rs`: kayan dakikada **10 publish** | Bağlantı anında Jobs + `platform` shadow get/report + `vaktus` shadow get/report + vakit talebi zaten ~6–7 publish tüketir. Her konum araması ek 1 publish'tir; firmware `RateLimited` hatasını kayıp istek değil "kısa bekleme sonrası tekrar dene" olarak ele almalıdır. |
| **`emushaf` API kapsamı ve saat dilimi** | OpenAPI v0.7.0 doğrulandı: yalnızca 4 endpoint (`/ulkeler`, `/sehirler/{ulke}`, `/ilceler/{sehir}`, `/vakitler/{ilce}`); tarih aralığı parametresi yok, sabit **~32 gün** (~19 KB ham JSON) döner. Canlı testte `GreenwichOrtalamaZamani` alanının Hollanda ve İngiltere için dahi yanlışlıkla `3.0` döndüğü, **gerçek yerel UTC farkının `MiladiTarihUzunIso8601` alanında** (`+01:00`, `+03:00`, `+00:00`) yer aldığı doğrulandı. | Her gün satırına `MiladiTarihUzunIso8601`'den ayrıştırılan `tz_offset_min` (dakika cinsinden UTC farkı) **v1'de** eklenir. Böylece `logic/src/time_utils.rs`'deki sabit Europe/Amsterdam kısıtı kalkar ve dünya genelindeki tüm ilçeler (örn. İstanbul UTC+3) doğru yerel saatle çalışır. Ayrıca varsayılan Python `User-Agent`'ına 403 döndüğü için Lambda açık bir `User-Agent` başlığı gönderir. |

### 2.3. Mevcut `iot-platform-infra` ve `cloud.rego` Kurallarıyla Tam Uyum

Bu plan, `iot-device-sdk/tflint/policies/cloud.rego` (CI'da çalışan OPA/tflint politikası) ve `iot-platform-infra` kurallarıyla tam uyumludur:

- **2048 byte `device_policy` sınırına dokunulmaz (`iot.tf`):**
  - Cihaz → Bulut: `$aws/rules/${product}_*/${thing}` (**Basic Ingest**) zaten izinli ve **mesajlaşma ücreti 0 USD**.
  - Bulut → Cihaz: `cmd/${thing}/*` için `Subscribe` ve `Receive` zaten izinli.
  - Konfigürasyon: `vaktus` named shadow için `get`, `update`, `update/delta`, `update/rejected` izinleri `aws_iot_policy.device_shadow["vaktus"]` ile fleet ve excluded gruplarına zaten bağlı.
- **Zorunlu `cloud.rego` kuralları:**
  - `aws` provider `default_tags { tags = { Product = "vaktus", ManagedBy = "terraform" } }` (`deny_product_tag`).
  - S3 backend key: `products/vaktus/cloud.tfstate` (`deny_backend`).
  - IoT kuralları: `vaktus_` ön ekli literal isim, `tags = { killable = "true" }`, `SELECT *` yasak (açık ve küçük alan listesi), kimlik mutlaka `clientid() AS thing`, `republish` aksiyonu yasak (`deny_rule_*`).
  - CloudWatch Log Group: `/aws/lambda/vaktus-cloud` ve **`retention_in_days = 3`** (`deny_log_retention`: ürün köklerinde 1–3 gün zorunlu).
  - İsimlendirme: `vaktus-*` (`vaktus-data-<account>`, `vaktus-requests`, `vaktus-cloud`, `vaktus-cloud-role`, `vaktus-rules-sqs-role`) (`deny_names`).
  - S3 güvenliği: `aws_s3_bucket.data` ile aynı kaynak adına sahip `aws_s3_bucket_public_access_block.data` (dört bayrak `true`) (`deny_s3_public`).
  - Lambda eşzamanlılığı: `reserved_concurrent_executions` yasak (`deny_lambda_concurrency` — hesabın 10 eşzamanlılık havuzu kill switch, OTA controller ve provisioning hook ile paylaşılır).
  - Platform gerçekleri: `esp32-ztp-*` gibi isimler sabit kodlanmaz; Terraform `data "aws_ssm_parameter"` ile `/iot-platform/products/vaktus/platform` üzerinden okur (`ssm.tf`).
- **Guard ve alarm uyumu (`guard.tf`):**
  - `vaktus_*` kuralları guard tetiklendiğinde kill switch tarafından otomatik devre dışı bırakılır.
  - 10 ücretsiz CloudWatch alarm metriğinin tamamı platform tarafından kullanıldığı için ek CloudWatch alarmı açılmaz.
- **Hesap Lambda eşzamanlılık koruması (Concurrency = 10):**
  - Hesabın toplam 10 Lambda eşzamanlılık sınırı kill switch, OTA controller ve provisioning hook ile ortaktır. Bu yüzden v1'den itibaren her iki IoT kuralı doğrudan Lambda yerine tek bir **SQS Standard** kuyruğuna (`vaktus-requests`) yazar ve Lambda Event Source Mapping üzerinde **`scaling_config.maximum_concurrency = 2`** (AWS API'nin izin verdiği en düşük değer; `1` kabul edilmez) ile sınırlandırılır.
  - Bu yaklaşım `reserved_concurrent_executions` kullanmadığı için `cloud.rego` (`deny_lambda_concurrency`) ile %100 uyumludur, hesabın 10'luk havuzundan kalıcı slot ayırmaz, kill switch + OTA + hook'a en az 8 slot bırakır ve SQS Always Free Tier (ayda 1M istek) içinde 0 USD'dir. Ayrıca `emushaf` HTTP zaman aşımı **<= 5 sn** ile kısa tutulur ve S3 cache-hit yolu hızlı döner (<100 ms).

### 2.4. Neden Vakitler İçin Shadow Değil `cmd/<thing>/prayers` (`retain=true`)? Neden DynamoDB Yok?

- **Shadow yerine `cmd/<thing>/prayers` (`retain=true`):**
  - Shadow doküman limiti 8 KB'dir ve **1 KB bloklarla** ücretlendirilir (`eu-central-1` ~1.50 USD / 1M işlem). Ayrıca 32 günlük vakit tablosunu shadow içine koymak konfigürasyon görünümünü kirletir.
  - Normal MQTT mesajları **5 KB bloklarla** ücretlendirilir (`eu-central-1` ~1.20 USD / 1M mesaj). Kompakt 32 günlük vakit paketi (`tz_offset_min` dahil **~2.4 KB**) tek 5 KB bloğuna sığar. `retain=true` sayesinde yeniden bağlanan cihaz son paketi Lambda'yı tetiklemeden broker'dan anında alır.
- **DynamoDB yok:** Scheduler v1'de olmadığı için cihaz-ilçe eşleme tablosuna gerek kalmaz; tüm önbellek ve arşiv tek bir S3 bucket'ta saklanır.

### 2.5. Neden Tüm Yer Listeleri Yerine Lazy Read-Through Cache?

- `ezanvakti.emushaf.net` üzerindeki tüm ülke → şehir → ilçe ağacını peşinen çekmek yüzlerce gereksiz istek atarak API limitlerine takılma riski doğurur ve kullanılmayacak verileri saklamaya yol açar.
- Lazy read-through cache ile yalnızca kullanıcının dokunduğu seviye (`/ulkeler`, seçili `/sehirler/{id}`, seçili `/ilceler/{id}`) ilk istekte çekilip S3'te **90 gün** önbelleklenir; sonraki aramalar harici API'a gitmeden S3'ten yanıtlanır.

---

## 3. Hedef Mimari

```mermaid
flowchart TD
    UI["Platform UI (portal/Devices.tsx - degisiklik yok)"]
    SHADOW["AWS IoT Named Shadow: vaktus"]
    ESP["ESP32 Cihaz (vaktus)"]
    RULE_P["IoT Rule: vaktus_prayers (Basic Ingest)"]
    RULE_L["IoT Rule: vaktus_location (Basic Ingest)"]
    SQS["SQS Standard: vaktus-requests"]
    LAMBDA["Go Lambda: vaktus-cloud (128 MB, ESM max_concurrency=2)"]
    S3["S3 Bucket: vaktus-data-account"]
    API["ezanvakti.emushaf.net (timeout <= 5s)"]

    UI <-->|"Get/Update Shadow"| SHADOW
    ESP <-->|"reported + desired delta"| SHADOW
    ESP -->|"Publish: $aws/rules/vaktus_prayers/thing"| RULE_P
    ESP -->|"Publish: $aws/rules/vaktus_location/thing"| RULE_L
    RULE_P --> SQS
    RULE_L --> SQS
    SQS -->|"ESM batch=1, max_concurrency=2"| LAMBDA
    LAMBDA <-->|"Read/Write cache & archive"| S3
    LAMBDA -->|"Cache miss / yenileme (HTTPS)"| API
    LAMBDA -->|"Publish retain=true: cmd/thing/prayers"| ESP
    LAMBDA -->|"Publish: cmd/thing/location (max 7)"| ESP
```

### 3.1. `vaktus` Named Shadow Şeması (Cihaz Konfigürasyonu)

Mevcut üst seviye `location`, `location_id` ve `language` alanları shadow birleştirme (merge) davranışı nedeniyle kalıcı olarak kalmasın diye ilk raporda açıkça `null` gönderilerek temizlenir.

**`reported` şeması:**

```json
{
  "state": {
    "reported": {
      "product": "vaktus",
      "fw": "0.10.0",
      "slot": "ota_0",
      "secure_element": "0123C471D3B627CFEE",
      "free_heap": 82000,
      "location": null,
      "location_id": null,
      "language": null,
      "config": {
        "language": "tr",
        "date_mode": "miladi",
        "location": {
          "country_id": "4",
          "country_name": "HOLLANDA",
          "city_id": "721",
          "city_name": "HOLLANDA",
          "district_id": "13877",
          "district_name": "HAARLEM"
        },
        "backlight": {
          "auto_dim": true,
          "day": 100,
          "evening": 75,
          "night": 50,
          "manual": 100
        }
      },
      "prayer_cache": {
        "district_id": "13877",
        "valid_from": "2026-12-09",
        "valid_until": "2027-01-09",
        "days": 32
      },
      "last_error": null
    }
  }
}
```

> **Tarih formatı kuralı:** Shadow (`valid_from`, `valid_until`), istek (`have_until`) ve S3 metadata alanlarında sözlükbilimsel sıralama/karşılaştırma hatası olmaması için daima **ISO `YYYY-MM-DD`** kullanılır. `DD.MM.YYYY` yalnızca gün satırlarında (`PrayerPack.d`) ekran/anahtar uyumu için korunur.

**`desired.config` şeması (Platform UI "Set desired state" veya AWS CLI için sözleşme):**

| Alan | Tip | İzinli Değerler / Kurallar |
| --- | --- | --- |
| `config.language` | string | `"tr"`, `"en"`, `"nl"` |
| `config.date_mode` | string | `"miladi"`, `"hijri"` |
| `config.location.country_id` | string | Sayısal ID (`^[0-9]{1,8}$`) |
| `config.location.country_name` | string | Boş olmayan görünen ad |
| `config.location.city_id` | string | Sayısal ID (`^[0-9]{1,8}$`) |
| `config.location.city_name` | string | Boş olmayan görünen ad |
| `config.location.district_id` | string | Sayısal ID (`^[0-9]{1,8}$`), `/vakitler` anahtarı |
| `config.location.district_name` | string | Boş olmayan başlık adı |
| `config.backlight.auto_dim` | boolean | `true` (gün doğumu/batımı + 2s otomatik karartma) veya `false` (sabit `manual`) |
| `config.backlight.day` | integer | `10..=100` algısal parlaklık yüzdesi (gündüz varsayılan: `100`) |
| `config.backlight.evening` | integer | `10..=100` algısal parlaklık yüzdesi (gün batımı + 2s varsayılan: `75`) |
| `config.backlight.night` | integer | `10..=100` algısal parlaklık yüzdesi (gece varsayılan: `50`) |
| `config.backlight.manual` | integer | `10..=100` algısal parlaklık yüzdesi (`auto_dim: false` iken kullanılır, varsayılan: `100`) |

Örnek `desired` güncellemesi (Platform UI "Set desired state" editöründen):

```json
{
  "config": {
    "language": "en",
    "date_mode": "hijri",
    "location": {
      "country_id": "2",
      "country_name": "TÜRKİYE",
      "city_id": "539",
      "city_name": "İSTANBUL",
      "district_id": "9541",
      "district_name": "İSTANBUL"
    },
    "backlight": {
      "auto_dim": true,
      "day": 100,
      "evening": 75,
      "night": 45
    }
  }
}
```

**Çift yönlü senkronizasyon, kısmi delta ve atomik konum geçişi kuralları:**

1. **Kısmi (leaf-only) delta birleştirme:** AWS IoT `update/delta` yalnızca `desired` ile `reported` arasında farklı olan yaprak alanları gönderir (ör. aynı ülke/şehirde sadece `district_id` ve `district_name` değişmişse delta yalnızca o iki alanı içerir). Cihaz, gelen delta alanlarını mevcut `SelectedLocation` ve `Settings` yapısının üzerine birleştirip (merge) doğrular.
2. **Konumu yalnızca verisi geldikten sonra kaydet (Atomik geçiş):**
   - Hem dokunmatik ekrandan hem uzaktan `desired` ile yeni konum seçildiğinde, konum önce `pending_location` olarak işaretlenir ve NVS'e hemen yazılmaz.
   - Cihaz `$aws/rules/vaktus_prayers/<thing>` üzerinden yeni `district_id` için vakit paketini ister.
   - Yalnızca eşleşen `id` ile geçerli `PrayerPack` geldiğinde yeni konum + vakit paketi birlikte NVS'e kalıcı olarak yazılır ve `reported` güncellenir (`last_error: null`).
   - Bulut hata dönerse (`error` alanı) veya zaman aşımı olursa eski konum ve eski vakitler bozulmadan korunur; hata `reported.last_error` alanında bildirilir (ve ekrandan tetiklendiyse `Msg::PrayerFetchFailed` gösterilir).
3. **Çevrimdışı yerel değişiklik vs. bekleyen `desired`:**
   - Kullanıcı cihaz çevrimdışıyken ekrandan ayar/konum değiştirirse NVS'te ilgili alan için `local_dirty` bayrağı işaretlenir.
   - Cihaz yeniden bağlandığında `get/accepted` deltasını uygulamadan **önce** yerel değişikliği `reported` olarak gönderir ve ilgili `desired.config.<alan>` anahtarını `null` ile temizler (böylece eski bir `desired` çevrimdışı yerel seçimin üzerine yazmaz).

### 3.2. MQTT Topic ve Mesaj Sözleşmesi

#### 1) Namaz Vakitleri Talebi (Cihaz → Bulut, Basic Ingest)
- **Publish Topic:** `$aws/rules/vaktus_prayers/<thing>`
- **IoT Rule Adı:** `vaktus_prayers` (`tags = { killable = "true" }`)
- **IoT Rule SQL:**
  ```sql
  SELECT 'prayers' AS kind, clientid() AS thing, district_id, have_until FROM 'vaktus/ingest/prayers'
  ```
  *(Basic Ingest `FROM` filtresini yoksayar; hiçbir cihaz politikasının normal publish izni olmayan `'vaktus/ingest/prayers'` filtresi yanlışlıkla başka bir MQTT mesajının kuralı tetiklemesini önler. `SELECT *` kullanılmaz; `'prayers' AS kind` alanı ortak SQS kuyruğunda istek tipini ayırt eder.)*
- **Payload:**
  ```json
  { "district_id": "13877", "have_until": "2027-01-09" }
  ```
- **Tetikleme zamanı:** NVS önbelleği boşsa, ilçe eşleşmiyorsa, `valid_until < bugün + 7 gün` ise veya yeni `pending_location` varsa.

#### 2) Namaz Vakitleri Paketi (Bulut → Cihaz, Retained)
- **Topic:** `cmd/<thing>/prayers` (`QoS=1`, `retain=true`)
- **Kompakt Payload (~2.4 KB / 32 gün):**
  ```json
  {
    "v": 1,
    "id": "13877",
    "valid_from": "2026-12-09",
    "valid_until": "2027-01-09",
    "d": [
      ["09.12.2026", "30.6.1448", "06:33", "12:39", "14:16", "16:35", "18:21", 60]
    ]
  }
  ```
  - Her gün satırı sırasıyla: `[MiladiTarihKisa, HicriTarihKisa, Imsak, Ogle, Ikindi, Aksam, Yatsi, tz_offset_min]`.
  - `tz_offset_min`: Lambda tarafından `emushaf`'ın `MiladiTarihUzunIso8601` alanındaki saat dilimi ekinden ayrıştırılan dakika cinsinden UTC farkı (`+01:00 → 60`, `+02:00 → 120`, `+03:00 → 180`, `+00:00 → 0`, `+05:30 → 330`).
  - Hata yanıtı (`retain=false`): `{"v": 1, "id": "13877", "error": "upstream_unavailable"}` (mevcut geçerli retained mesajı ezmemek için hata mesajı asla `retain=true` yayınlanmaz!).

#### 3) Konum Arama Talebi (Cihaz → Bulut, Basic Ingest)
- **Publish Topic:** `$aws/rules/vaktus_location/<thing>`
- **IoT Rule Adı:** `vaktus_location` (`tags = { killable = "true" }`)
- **IoT Rule SQL:**
  ```sql
  SELECT 'location' AS kind, clientid() AS thing, req, level, parent, q, limit FROM 'vaktus/ingest/location'
  ```
- **Payload:**
  ```json
  { "req": 1, "level": "districts", "parent": "721", "q": "haar", "limit": 7 }
  ```
  - `req`: Her açılışta 1'den başlayıp tekdüze artan `u32` istek kimliği; cihaz aktif `req` ile eşleşmeyen gecikmiş yanıtları yoksayar.
  - `level`: `"countries"` (`parent` boş `""` olmalıdır), `"cities"` (`parent` = `country_id`), `"districts"` (`parent` = `city_id`).
  - `q`: Güvenilmez girdi olarak işlenir (UTF-8, en fazla 24 karakter, kırpılıp katlanır).
  - `limit`: 1–7 arası (sunucu tarafında 7 ile sınırlandırılır).

#### 4) Konum Arama Yanıtı (Bulut → Cihaz)
- **Topic:** `cmd/<thing>/location` (`QoS=1`, `retain=false`)
- **Payload (~300–500 byte):**
  ```json
  {
    "req": 1,
    "items": [
      ["13877", "HAARLEM"]
    ],
    "truncated": false
  }
  ```
  - Hata durumunda: `{"req": 1, "error": "upstream_unavailable"}`.

### 3.3. Amazon S3 Anahtar Yapısı ve Önbellek Politikası

Tek bir özel S3 bucket (`aws_s3_bucket.data` + `aws_s3_bucket_public_access_block.data`, AES-256 SSE): **`vaktus-data-<account_id>`**

```text
s3://vaktus-data-<account_id>/
├── prayers/
│   └── <district_id>/
│       ├── current.json                # Son kompakt paket + ISO valid_from / valid_until / fetched_at
│       └── archive/
│           └── <YYYY-MM-DD>.json       # Çekim tarihine göre ham emushaf yedeği (üzerine yazmaz)
└── locations/
    ├── countries.json                  # Lazy cache (TTL: 90 gün)
    ├── cities/
    │   └── <country_id>.json           # Lazy cache (TTL: 90 gün)
    └── districts/
        └── <city_id>.json              # Lazy cache (TTL: 90 gün)
```

- **Vakit tazelik kuralı:** `current.json` içindeki ISO `valid_until >= (bugün_utc + 14 gün)` ise `emushaf`'a gidilmez, doğrudan S3'ten sunulur. Aksi halde `emushaf`'tan çekilir (`timeout <= 5s`), `current.json` ve `archive/<YYYY-MM-DD>.json` güncellenir.
- **S3 yaşam döngüsü (lifecycle):** `prayers/*/archive/*` objeleri için 365 gün sonra otomatik sonlandırma (expiration) + tamamlanmamış multipart upload'lar için 1 günde iptal kuralı tanımlanır.
- **Konum tazelik kuralı:** İlgili S3 objesi yoksa veya `LastModified > 90 gün` ise `emushaf`'tan çekilip S3'e yazılır; `emushaf` hata verirse eski S3 kopyası sunulur (**stale-while-revalidate**).
- **Güvenlik doğrulamaları:**
  - IoT Rule → SQS aksiyonunun kullandığı `vaktus-rules-sqs-role` rolü `aws:SourceAccount` + `aws:SourceArn` (`arn:aws:iot:<region>:<acct>:rule/vaktus_*`) koşuluyla confused-deputy korumasına sahiptir ve yalnızca `vaktus-requests` kuyruğuna `sqs:SendMessage` yapabilir.
  - Lambda, `clientid()` ile gelen `thing` değerini kullanır; `district_id` ve (`level != "countries"` için) `parent` değerlerini `^[0-9]{1,8}$` ile, `level == "countries"` için `parent == ""` koşulunu doğrular.
- **Operasyonel not (decommission):** Bir cihaz decommission edildiğinde `cmd/<thing>/prayers` altındaki retained mesaj sıfır byte retained publish yapılana kadar broker'da kalır (küçük bir temizlik notu; mevcut 100.000 retained kotasına etkisi önemsizdir).

---

## 4. Maliyet Analizi (`eu-central-1` Tarifeleri)

`eu-central-1` tarifeleri us-east-1'den yaklaşık %20 yüksektir (IoT Messaging ~1.20 USD/1M × 5 KB, IoT Rule + Action ~0.36 USD/1M, Shadow ~1.50 USD/1M × 1 KB). Cihazın bağlantı süresi maliyeti platformda zaten ödendiği için aşağıdakiler yalnızca **ek maliyettir** (Free Tier sonrası):

| Bileşen | 1 Cihaz / 1 İlçe | 10 Cihaz / 5 İlçe |
| --- | --- | --- |
| Basic Ingest (Uplink) | 0.00 USD | 0.00 USD |
| AWS IoT Rules (~0.36 USD / 1M) | <0.00001 USD | <0.00002 USD |
| AWS IoT Messaging — Downlink (`<5 KB`) | <0.00001 USD | <0.00005 USD |
| Go Lambda (128 MB) + SQS Standard (`max_concurrency=2`) | 0.00 USD *(Always Free)* | 0.00 USD *(Always Free)* |
| S3 (Depolama + PUT/GET) | <0.0001 USD | <0.0002 USD |
| **Toplam Aylık Ek Maliyet** | **~0.00 USD / ay** | **~0.0003 USD / ay** |

**Maliyet ve politika sınırları:**
- CloudWatch Logs grubu `retention_in_days = 3` ile sınırlandırılır (`cloud.rego` zorunluluğu).
- Ek CloudWatch alarm metriği açılmaz (mevcut 10 ücretsiz alarm metriği dolu).
- `vaktus-requests` SQS kuyruğu long polling (`receive_wait_time_seconds = 20`) ve kısa saklama (`message_retention_seconds = 300`) ile boş sorgu maliyetini önler; eşzamanlılık v1'den itibaren `scaling_config.maximum_concurrency = 2` (AWS alt sınırı) ile sabitlenir.

---

## 5. Aşamalı Uygulama Planı

> **Dağıtım sırası (kritik):** `main` dalına merge işlemi otomatik OTA yayını başlatır (24 saat canary soak). Bu nedenle **Faz 2 (`cloud/` Terraform apply) mutlaka Faz 3 firmware PR'ı merge edilmeden önce** uygulanmalıdır.

### Faz 1 — Paylaşılan Protokol, Saat Dilimi ve `logic` Crate (`esp32-display-vaktus-salat-rust/logic/`)

**Değişecek dosyalar:**
- `logic/src/cloud.rs`
- `logic/src/prayer_times.rs`
- `logic/src/time_utils.rs`
- `logic/src/location.rs`
- `testdata/location_search_cases.json` *(Rust ve Go arasında paylaşılan ortak arama test verisi)*

**İş kalemleri:**
1. **`vaktus` Shadow modelleri (`logic/src/cloud.rs`):**
   - `Report` içine `config: DeviceConfig` (`language`, `date_mode`, `location: SelectedLocation`), `prayer_cache: Option<PrayerCacheSummary>` (ISO `YYYY-MM-DD`), `last_error: Option<String>` ve eski üst seviye alanları temizleyen `null` alanları ekle.
   - `DesiredConfigDelta` (kısmi/leaf-only delta birleştirme destekli `apply_delta(&mut current)`) ve yerel değişiklikte `desired` temizleyen `shadow_report_clearing_desired(...)` yardımcıları.
   - Shadow topic yardımcıları (`get`, `get/accepted`, `get/rejected`, `update`, `update/delta`, `update/rejected`) + Basic Ingest (`$aws/rules/vaktus_prayers/{thing}`, `$aws/rules/vaktus_location/{thing}`) ve `cmd/{thing}/{prayers,location}` topic yardımcıları.
2. **Kompakt `PrayerPack` ve Saat Dilimi (`logic/src/prayer_times.rs`, `logic/src/time_utils.rs`):**
   - `DayTimes` yapısına `tz_offset_min: i16` ekle; kompakt `PrayerPack` (`v`, `id`, `valid_from`, `valid_until`, `d`, opsiyonel `error`) serde modeli ve `Vec<DayTimes>` dönüşümlerini yaz.
   - `LocalTime::from_epoch_with_offset(epoch, offset_secs)` ekle; gün satırının `tz_offset_min` değerini kullan (önbellek boşken fallback olarak mevcut `amsterdam_offset_seconds`).
   - ISO `YYYY-MM-DD` tarih karşılaştırma / kalan gün hesabı yardımcıları (`days_until`).
3. **Konum modelleri (`logic/src/location.rs`):**
   - `LocationSearchRequest` (`req: u32`, `level`, `parent`, `q`, `limit`) ve `LocationSearchResponse` (`req: u32`, `items`, `truncated`, `error`) serde modelleri.
   - Filtreleme buluta taşındıktan sonra tek doğruluk kaynağı (single source of truth) için cihaz içi `filter`/`matches` kodunu kaldır (ortak `testdata/location_search_cases.json` fixture'ı Go tarafında test edilir).

**Doğrulama:** `cd logic && cargo test` yeşil; 32 günlük `PrayerPack` JSON boyutu `< 3000 B`, kısmi shadow delta birleştirme, ISO tarih sınırları (ay/yıl geçişi) ve çoklu saat dilimi (Haarlem +60/+120, İstanbul +180, Londra 0) testleri geçer.

---

### Faz 2 — Ürün Bulut Altyapısı ve `cloud/` CI (`esp32-display-vaktus-salat-rust/cloud/`)

**Yeni dosyalar:**
- `cloud/versions.tf` (backend `esp32-ztp-tfstate-637423178579`, key `products/vaktus/cloud.tfstate`, `default_tags { tags = { Product = "vaktus", ManagedBy = "terraform" } }`)
- `cloud/.tflint.hcl`, `cloud/variables.tf`, `cloud/main.tf`, `cloud/outputs.tf`
  - `data "aws_ssm_parameter" "platform"` → `/iot-platform/products/vaktus/platform`
  - `aws_s3_bucket.data` (`vaktus-data-<account_id>`) + `aws_s3_bucket_public_access_block.data` + SSE AES256 + lifecycle (multipart 1 gün, `prayers/*/archive/*` 365 gün).
  - `aws_cloudwatch_log_group.cloud` (`/aws/lambda/vaktus-cloud`, **`retention_in_days = 3`**).
  - `aws_sqs_queue.requests` (`vaktus-requests`, Standard, `visibility_timeout_seconds = 30`, `message_retention_seconds = 300`, `receive_wait_time_seconds = 20`, `sqs_managed_sse_enabled = true`).
  - `aws_iam_role.rules_sqs` (`vaktus-rules-sqs-role`, `iot.amazonaws.com` assume policy + `aws:SourceAccount` / `aws:SourceArn = .../rule/vaktus_*` koşulu; yalnızca `sqs:SendMessage` on `vaktus-requests`).
  - `aws_iam_role.cloud` (`vaktus-cloud-role`) ve en az yetkili policy:
    - CloudWatch Logs (`logs:CreateLogStream`, `logs:PutLogEvents`)
    - SQS tüketimi (`sqs:ReceiveMessage`, `sqs:DeleteMessage`, `sqs:GetQueueAttributes` on `vaktus-requests`)
    - S3 bucket read/write (`vaktus-data-<account_id>/*`)
    - `iot:Publish` + **`iot:RetainPublish`** → `arn:aws:iot:<region>:<acct>:topic/cmd/*/prayers`
    - `iot:Publish` → `arn:aws:iot:<region>:<acct>:topic/cmd/*/location`
  - `aws_lambda_function.cloud` (`vaktus-cloud`, `provided.al2023`, `memory_size = 128`, `timeout = 10`) + `aws_lambda_event_source_mapping.requests` (`batch_size = 1`, `scaling_config { maximum_concurrency = 2 }`).
  - `aws_iot_topic_rule.prayers` (`vaktus_prayers`, `tags = { killable = "true" }`, `SELECT 'prayers' AS kind, clientid() AS thing, district_id, have_until FROM 'vaktus/ingest/prayers'`, `sqs {}` aksiyonu).
  - `aws_iot_topic_rule.location` (`vaktus_location`, `tags = { killable = "true" }`, `SELECT 'location' AS kind, clientid() AS thing, req, level, parent, q, limit FROM 'vaktus/ingest/location'`, `sqs {}` aksiyonu).
- `cloud/go.mod`, `cloud/lambda/vaktus_cloud/`:
  - `emushaf.go`: `ezanvakti.emushaf.net` istemcisi (açık `User-Agent`, **timeout <= 5s**, `^[0-9]{1,8}$` doğrulama, `MiladiTarihUzunIso8601`'den `tz_offset_min` ayrıştırma).
  - `cache.go`: S3 read-through cache (vakitler 14 gün ISO tazelik + `archive/<YYYY-MM-DD>.json`; konumlar 90 gün TTL + stale fallback).
  - `search.go`: Türkçe/aksan katlamalı filtreleme (`testdata/location_search_cases.json` ile birim testli).
  - `main.go`: SQS event handler (`events.SQSEvent` kayıtlarının body'sinden `kind: "prayers" | "location"` yönlendirmesi); hata yanıtlarında `retain=false`.
- `.github/workflows/cloud.yml` (veya mevcut CI'ya `cloud` job'ı): `iot-device-template` şablonundan kopyalanarak `terraform fmt -check`, `terraform validate`, `tflint` (pinlenmiş `iot-device-sdk` revizyonundaki `cloud.rego` ile) ve `go test ./...`.

**Doğrulama:**
- `tflint` (SDK OPA kurallarıyla) 0 hata, `terraform validate` ve `go test ./...` yeşil.
- `terraform apply` sonrası Lambda'ya doğrudan/IoT üzerinden test çağrılarıyla:
  - `district_id = 13877` (Haarlem, `tz_offset_min = 60`) ve `9541` (İstanbul, `tz_offset_min = 180`) için S3'te yalnızca bu iki ilçenin oluştuğu,
  - `level = districts, parent = 721, q = haar` sorgusunda max 7 sonucun döndüğü ve S3'te yalnızca `locations/districts/721.json` oluştuğu doğrulanır.

---

### Faz 3 — Firmware Entegrasyonu (`esp32-display-vaktus-salat-rust/src/`)

**Değişecek dosyalar:**
- `src/cloud.rs`
- `src/location.rs`, `src/location_setup.rs`
- `src/prayer.rs`, `src/cache.rs`
- `src/main.rs`
- `sdkconfig.defaults`

**İş kalemleri:**
1. **`src/cloud.rs` (Çift yönlü MQTT köprüsü):**
   - `Event::Connected` geldiğinde 6 aboneliği aç: `cmd/<thing>/prayers`, `cmd/<thing>/location`, `vaktus` shadow `get/accepted`, `get/rejected`, `update/delta`, `update/rejected`.
   - Çevrimdışı yerel değişiklik varsa (`local_dirty`), önce `desired` temizleyen `reported` gönder; yoksa shadow `get` + `reported` yayınla.
   - `RateLimited` publish hatalarını artan bekleme ile kuyrukta yeniden dene (dakikada 10 publish bütçesine uyumlu).
   - UI ↔ Cloud thread kanalları:
     - UI → Cloud: `RequestPrayers { district_id, have_until }`, `SearchLocation { req, level, parent, query }`, `LocalConfigChanged { ... }`.
     - Cloud → UI: `PrayerPackReceived(PrayerPack)`, `LocationResults(LocationSearchResponse)`, `RemoteConfigDelta(DesiredConfigDelta)`.
2. **`src/location.rs` & `src/location_setup.rs`:**
   - `http_get` ve tüm doğrudan `emushaf` HTTPS çağrılarını kaldır.
   - `run_level` akışını çevir: önce ekran klavyesi → kullanıcı sorguyu girer → artan `req: u32` ile `SearchLocation` gönderilir → kısa yükleme ekranında eşleşen `req` yanıtı beklenir (zaman aşımı 10 sn) → en fazla 7 sonuç `run_picker` ile gösterilir.
3. **`src/prayer.rs`, `src/cache.rs`, `src/main.rs`:**
   - `src/prayer.rs` HTTPS istemcisini kaldır.
   - İlk açılıştaki bloklayıcı `fetch_with_retry` yerine ana döngüde bloklamayan `"Bulut bekleniyor..."` durumuna geç (ilk enrolment backoff'u dakikalar sürebilir).
   - `src/cache.rs` NVS blob'unu kompakt `PrayerPack` formatında okuyup yaz (`namaz/days`, ~2.4 KB).
   - **Atomik konum geçişi:** Yeni konum (dokunmatik veya shadow `desired`) `pending_location` olarak bekletilir; eşleşen `id` ile geçerli `PrayerPack` geldiğinde konum + vakitler birlikte NVS'e yazılır ve ekran güncellenir.
   - `LocalTime::from_epoch_with_offset` ile bugünün `tz_offset_min` değerini kullanarak saat ve geri sayımı hesapla.
   - Önbellek boşsa veya `valid_until < bugün + 7 gün` ise hız sınırlı (5 dk) `RequestPrayers` gönder.
4. **`sdkconfig.defaults`:**
   - Harici HTTPS kalktıktan sonra `uxTaskGetStackHighWaterMark` ölçümleriyle ana görev tepe kullanımını doğrula; güvenli payla `CONFIG_ESP_MAIN_TASK_STACK_SIZE` değerini 32768'den düşür (hedef ~12–16 KB) ve `free_heap` / `largest_8bit_block` artışını seri loglarda teyit et.

**Doğrulama (bağlı yerel cihazda):**
- USB flash (`cargo run --release`):
  - İlk açılışta `cmd/<thing>/prayers` üzerinden Haarlem vakitlerinin alınması, NVS'e yazılması ve yeniden başlatmada anında açılış.
  - Dokunmatik ekrandan `TÜRKİYE → İSTANBUL` seçimi: lazy-cache arama, atomik geçiş, İstanbul vakitlerinin **UTC+3** ile doğru geri sayım göstermesi.
  - Mevcut Platform UI (`Devices.tsx` → `Set desired state`) veya `aws iot-data update-thing-shadow` ile `desired.config.language` / `date_mode` / `location` (kısmi delta dahil) değiştirilip cihazda birkaç saniye içinde uygulanması.
  - Çevrimdışıyken cihazdan dil/tarih değiştirip tekrar bağlanınca yerel seçimin eski `desired` tarafından ezilmemesi.
  - Seri loglarda harici HTTPS çağrısı yapılmadığının, eski top-level shadow anahtarlarının `null` ile temizlendiğinin ve `uxTaskGetStackHighWaterMark` / `free_heap` değerlerinin doğrulanması.

---

## 6. Gelecek Genişletme Notları (Kapsam Dışı)

- **Yıllık veri kaynağı:** İleride `awqatsalah.diyanet.gov.tr` başvurusu onaylanırsa yalnızca `cloud/lambda/vaktus_cloud/emushaf.go` yanına yıllık `DateRange` adaptörü eklenerek S3'te yıllık veri tutulabilir; cihaza aynı `PrayerPack` şemasıyla kayan 32–60 günlük pencere gönderilir (firmware değişikliği gerekmez).
