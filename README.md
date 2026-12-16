# Vaktu's-Salât — ESP32 Rust Prayer Times Dashboard

> **Ergousha IoT Platform member device (`vaktus`)**: This repository is a
> member product of the [`ergousha/iot-platform`](https://github.com/ergousha/iot-platform)
> AWS IoT platform, built on [`ergousha/iot-device-sdk`](https://github.com/ergousha/iot-device-sdk)
> and following the product contract and structure codified in
> [`ergousha/iot-device-template`](https://github.com/ergousha/iot-device-template).
> See [Platform ecosystem & repository relationships](#platform-ecosystem--repository-relationships)
> for how these repositories fit together.

A `no_std`-free (std, ESP-IDF-based) Rust firmware for a 4.0" ESP32 TFT board
that connects to WiFi, syncs the clock over NTP, receives a compact 32-day
prayer-time pack over AWS IoT Core (sourced from
[ezanvakti.emushaf.net](https://ezanvakti.emushaf.net/) by the [`cloud/`](#cloud-backend-cloud)
backend) for an on-device, searchable country/city/district selection (Haarlem,
Netherlands by default), and alternates every **10 seconds** — or immediately
on screen tap — between two full-screen views:

1. **Prayer Times dashboard**: the 5 daily vakits, the currently active and
   upcoming ones highlighted with fıkh zone colors (Fazilet / Cevaz / Kerahet,
   mirrored on the onboard RGB LED), and a live seven-segment countdown.

![Dashboard preview](docs/dashboard-preview.png)

2. **Planetary Hours (*Yıldız Saatleri*) view**: computes the 12 unequal
   daytime hours (sunrise → sunset) and 12 unequal nighttime hours (sunset →
   next sunrise) in the traditional Chaldean order (`Saturn → Jupiter → Mars →
   Sun → Venus → Mercury → Moon`) using each day's sunrise (`Gunes`) and sunset
   (`Aksam`) times. Instead of a ticking countdown, the screen focuses on a
   large `96×96` pixel-art planet emblem tinted by planetary nature
   (`Benefic / Sa'd`, `Mixed / Memzuç`, `Malefic / Nahs`), alongside the active
   period and hour number, day ruler, time range, approximate remaining minutes,
   calm progress bar, sunrise/sunset bounds, and a 5-card sliding timeline of
   surrounding hours.

![Planetary Hours preview](docs/planetary-hours-preview.png)

Tapping anywhere outside the top-right gear icon toggles immediately between
the Prayer Times and Planetary Hours screens and resets the 10-second rotation
timer. Tapping the gear icon from either view opens the settings screen —
language (Türkçe / English / Nederlands), header date mode (Miladi / Hijri),
and the WiFi / touch-calibration / About / Location system actions:

![Settings screen preview](docs/settings-preview.png)

The System actions each open their own touch-driven page, returning to
Settings via the top-right back arrow. Location, for instance, walks through a
typed search at each level of the API hierarchy — country, then city, then
(where the city itself isn't specific enough) district — using the same
on-screen keyboard as WiFi setup:

![Location search preview](docs/location-search-preview.png)

## Platform ecosystem & repository relationships

Vaktu's-Salât is not a standalone firmware project: it is registered as the
**`vaktus`** member product on the **Ergousha IoT platform** (alongside sibling
product `gateway`,
[`ergousha/esp32-opcua-gateway-rust`](https://github.com/ergousha/esp32-opcua-gateway-rust)).
Device identity, zero-touch provisioning, signed OTA rollouts, cost guardrails,
CI/CD release automation, and the operator web portal are shared across four
repositories:

```mermaid
flowchart TD
    PLATFORM["ergousha/iot-platform<br/>Shared AWS IoT Core, ZTP hook & registry,<br/>OTA controller, CloudFront, guardrails, Portal"]
    SDK["ergousha/iot-device-sdk<br/>device-sdk, platform-build, ergo CLI,<br/>firmware-release.yml, tflint OPA policies, PLATFORM.md"]
    TEMPLATE["ergousha/iot-device-template<br/>Starter blueprint for new platform products<br/>(layout, platform.toml, workflows)"]
    VAKTUS["ergousha/esp32-display-vaktus-salat-rust<br/>Member product: vaktus<br/>(ESP32 + ST7796S/XPT2046 + ATECC608B + cloud/)"]

    PLATFORM -->|"products/vaktus.json: groups, template,<br/>OIDC role, SSM facts, OTA & Portal"| VAKTUS
    SDK -->|"Cargo.toml rev pin: device-sdk & platform-build<br/>release.yml SHA pin & cloud/ OPA policies"| VAKTUS
    TEMPLATE -.->|"Codifies shared layout & contract<br/>(vaktus predates template; start new products here)"| VAKTUS
    VAKTUS -->|"Signed releases -> S3 + CloudFront<br/>cloud/ state & killable vaktus_* IoT rules"| PLATFORM
    SDK -->|"PLATFORM.md contract & ergo product init"| PLATFORM
    TEMPLATE -->|"Built on"| SDK
```

### Related repositories

| Repository | Role in the ecosystem | How `vaktus` connects to it |
| --- | --- | --- |
| **[`ergousha/iot-platform`](https://github.com/ergousha/iot-platform)** *(local checkout often named `iot-platform-infra`)* | Shared Terraform-managed AWS serverless platform for Zero-Touch Fleet Provisioning (ZTP), automated canary→fleet OTA updates, cost-protection kill switch, and the operator web portal. | Registers this device in [`products/vaktus.json`](https://github.com/ergousha/iot-platform/blob/main/products/vaktus.json). Creates the `vaktus` provisioning template, fleet/canary/excluded thing groups (24 h canary soak), device & named-shadow policies (`platform` + `vaktus`), GitHub OIDC release role, SSM platform facts (`/iot-platform/products/vaktus/platform`), and CloudFront firmware distribution. Its cost guard also automatically disables/re-enables `vaktus_*` IoT rules from [`cloud/`](cloud/) on traffic trips. |
| **[`ergousha/iot-device-sdk`](https://github.com/ergousha/iot-device-sdk)** | Device-side Rust crates, build-time validator, reusable GitHub Actions release pipeline, `cloud/` Terraform OPA policies, and the `ergo` bench CLI. | Pinned by commit SHA in [`Cargo.toml`](Cargo.toml) (`device-sdk` with features `atecc608` and `signed-only`, plus `platform-build` in [`build.rs`](build.rs)), in [`.github/workflows/release.yml`](.github/workflows/release.yml) (`firmware-release.yml`), and in [`.github/workflows/cloud.yml`](.github/workflows/cloud.yml) (`tflint/policies/`). The full platform contract lives in [`PLATFORM.md`](https://github.com/ergousha/iot-device-sdk/blob/2347097f8c52ad5acf68d2b3768890b412411df1/PLATFORM.md) (at the pinned SDK revision; latest on [`main`](https://github.com/ergousha/iot-device-sdk/blob/main/PLATFORM.md)). |
| **[`ergousha/iot-device-template`](https://github.com/ergousha/iot-device-template)** | Canonical GitHub template for bootstrapping **new** ESP32/ESP32-S3 products onto the platform in under an hour with `ergo product init`. | `vaktus` predates the template as one of the platform's founding products and conforms to the same repository layout and platform contract the template codifies (`platform.toml`, `src/` + host-testable `logic/`, `keys/` + `certs/`, optional `cloud/`, and the reusable `release.yml` / `zizmor.yml` / `security-audit.yml` workflows). **Starting a new device product?** Use `iot-device-template` rather than forking this repository. |

### How `vaktus` specializes the template contract

While [`iot-device-template`](https://github.com/ergousha/iot-device-template)
provides the baseline Wi-Fi + `nvs-soft-key` product skeleton, `vaktus` extends
that structure with product-specific hardware and cloud capabilities while
staying strictly inside [`PLATFORM.md`](https://github.com/ergousha/iot-device-sdk/blob/2347097f8c52ad5acf68d2b3768890b412411df1/PLATFORM.md):

- **Hardware key storage (`atecc608`)**: uses an external ATECC608B secure
  element (`key_storage = "atecc608"` in [`platform.toml`](platform.toml),
  `device-sdk` feature `atecc608` + `espressif/esp-cryptoauthlib`) instead of
  the template's default `nvs-soft-key`.
- **Product named shadow (`vaktus`)**: syncs language, date mode, backlight
  dimming settings, and location bidirectionally alongside the SDK-managed
  `platform` shadow; owners can view and update `vaktus` desired state directly
  from the `iot-platform` web portal.
- **Product cloud backend ([`cloud/`](#cloud-backend-cloud))**: adds
  `vaktus`-scoped Basic Ingest rules (`vaktus_prayers`, `vaktus_location`), an
  SQS queue, a Go Lambda, and an S3 cache/archive bucket deployed to Terraform
  state key `products/vaktus/cloud.tfstate` using SSM facts from
  `/iot-platform/products/vaktus/platform` and validated against the SDK's
  `tflint` OPA cost/security policies.

### `vaktus` platform bindings

| Binding | Value | Defined / managed in |
| --- | --- | --- |
| Product ID | `vaktus` | [`platform.toml`](platform.toml), `iot-platform/products/vaktus.json` |
| MCU / thing name | `esp32`, `wifi_sta` MAC (12 uppercase hex digits) | [`platform.toml`](platform.toml) |
| Key storage & OTA mode | `atecc608` (slot 0 P-256), `signed-only` (`keys/vaktus-{a,b}.pub.pem`) | [`Cargo.toml`](Cargo.toml), [`platform.toml`](platform.toml) |
| Provisioning template | `esp32-ztp-vaktus-fleet-template` | [`platform.toml`](platform.toml), `iot-platform` |
| Thing groups & soak | `esp32-ztp-vaktus-fleet`, `esp32-ztp-vaktus-canary` (**24 h** soak), `esp32-ztp-vaktus-excluded` | `iot-platform` (`products/vaktus.json`) |
| Named shadows | `platform` (SDK-owned), `vaktus` (product config) | `iot-platform` device/shadow policy, [`src/cloud.rs`](src/cloud.rs) |
| Release pipeline & S3 prefix | `firmware-release.yml` → `releases/vaktus/<X.Y.Z>/` (via OIDC role `esp32-ztp-vaktus-github-actions-role`) | [`.github/workflows/release.yml`](.github/workflows/release.yml), `iot-platform` |
| Product `cloud/` state & SSM facts | `products/vaktus/cloud.tfstate` · `/iot-platform/products/vaktus/platform` | [`cloud/versions.tf`](cloud/versions.tf), [`cloud/main.tf`](cloud/main.tf) |

## Hardware

Board: **4.0 inch ESP32-32E Display** (also silkscreened as E32R40T /
E32N40T). Product page / vendor wiki with schematics and datasheets:
<https://www.lcdwiki.com/4.0inch_ESP32-32E_Display>

- **MCU**: ESP32 (Xtensa LX6, dual core @ 240MHz), the classic/original
  ESP32, not S2/S3/C-series. Revision v3.1, 4MB flash, **no PSRAM**.
- **Display controller**: ST7796S, driven over SPI (SPI2/HSPI bus),
  320×480 px physically (portrait), RGB565 color, BGR subpixel order.
  This firmware rotates it 90° in software to a 480×320 landscape canvas.
- **Touch controller**: XPT2046 (resistive), shares the same SPI2 bus as the
  display with its own CS line. Reads both pressure (for tap detection) and raw
  X/Y coordinates (fed through a per-unit affine calibration for touch-driven
  UI) — see [`src/touch.rs`](src/touch.rs) and
  [`src/touch_calibration.rs`](src/touch_calibration.rs).

None of this pinout is silkscreened or in the vendor wiki's text; it was
reverse-engineered from the sibling C project's `sdkconfig`
(`CONFIG_LV_DISP_*` / `CONFIG_LV_TOUCH_*` keys). Keep this table in sync if
you ever target a different board revision.

| Function                | GPIO | Notes |
| ------------------------ | ---- | ----- |
| Display MOSI             | 13   | shared SPI2 bus |
| Display SCLK             | 14   | shared SPI2 bus |
| Display CS               | 15   | |
| Display DC (data/cmd)    | 2    | |
| Display Backlight        | 27   | driven via 12-bit LEDC PWM with hardware fade ([`src/backlight.rs`](src/backlight.rs)), not a plain GPIO switch |
| Display Reset            | —    | not wired; tied high, unused in software (`mipidsi`'s `NoResetPin`) |
| Touch (XPT2046) MISO     | 12   | shared SPI2 bus |
| Touch (XPT2046) MOSI/CLK | 13/14| same lines as the display |
| Touch (XPT2046) CS       | 33   | |
| Touch (XPT2046) IRQ      | 36   | not wired up in software — this firmware polls pressure over SPI instead |
| Touch X calibration      | —    | vendor-default raw ADC range ~110–1971, X inverted (fallback only — see below) |
| Touch Y calibration      | —    | vendor-default raw ADC range ~88–1929, Y inverted (fallback only — see below) |

The X/Y ranges above are reverse-engineered vendor defaults, used **only** as
an emergency fallback (`vendor_default` in
[`logic/src/touch_calibration.rs`](logic/src/touch_calibration.rs)) when the
calibration wizard can't complete. Real coordinates come from a per-unit
5-point affine calibration run on first boot and stored in NVS — resistive
panels vary too much unit-to-unit to rely on fixed constants. See
[Touch calibration](#touch-calibration) below.

Tap detection still reads the Z1/Z2 pressure channels (no calibration
needed). The C driver uses pressure-based detection too
(`CONFIG_LV_TOUCH_DETECT_PRESSURE=y`, not the IRQ pin) — this firmware
follows that same proven approach rather than relying on GPIO36 alone,
since GPIO34-39 on the ESP32 have no internal pull resistors.

### Display quirks worth knowing

- **SPI clock: 80MHz, write-only.** Matches the C driver's own config
  (`CONFIG_LV_TFT_SPI_CLK_DIVIDER_1` = undivided 80MHz APB clock). The panel
  handles this fine; don't be surprised it's much faster than the usual
  "safe" 20-40MHz seen in generic SPI TFT tutorials.
- **Mirrored column order.** This specific panel's MADCTL column-address bit
  is the opposite of what the [`mipidsi`](https://docs.rs/mipidsi) crate
  assumes by default, for *any* rotation. It was root-caused by comparing
  against the C driver's known-good MADCTL bytes (`0x48` portrait /
  `0x28` landscape) — both encode the same fixed-up parity. The fix is
  setting `mirrored: true` on `mipidsi::options::Orientation` regardless of
  which `Rotation` you pick. If you ever change the rotation, keep
  `mirrored: true`.
- **BGR, not RGB** subpixel order (`ColorOrder::Bgr`).
- **Touch pressure threshold is untested on real hardware.** `PRESSURE_THRESHOLD`
  in [`src/touch.rs`](src/touch.rs) was picked from the same heuristic the
  popular PJRC/Adafruit `XPT2046_Touchscreen` Arduino driver uses
  (`z1 + (4095 - z2)`), not calibrated against this specific panel. If taps
  are missed or trigger spuriously, that constant is the first thing to tune.

## Touch calibration

Resistive panels vary too much unit-to-unit (and by how the glass is mounted)
to trust fixed ADC constants, so the raw XPT2046 readings are mapped to logical
(post-rotation, 480×320) screen coordinates through a per-unit **affine
transform** derived by an on-screen wizard:

```text
x_screen = a·x_raw + b·y_raw + c
y_screen = d·x_raw + e·y_raw + f
```

- **First-boot wizard**: runs right after display+touch init, *before* WiFi. It
  draws 5 crosshair targets — 4 corners inset ~12% from the edges (panels are
  least linear right at the border) plus the center — and captures a stable
  averaged tap at each (touch-down → sample → release, so a single long press
  can't skip a point).
- **Solve + verify**: the 4 corners over-determine the 6 coefficients (8
  equations, 6 unknowns), solved by least squares — more noise-robust than an
  exact 3-point solve. The center tap is *verification only*: if the solved
  transform predicts it more than ~15px off, the wizard restarts.
- **Persistence**: on success the 6 coefficients are stored as a JSON blob in
  the `touch`/`calib` NVS namespace (same pattern as the prayer-time cache) and
  reused on every later boot, so the wizard only runs once.
- **Re-calibration**: either **hold the screen for 5 seconds during the boot
  splash**, or tap **Settings → Calibrate touch** at any time. Both clear the
  saved calibration and re-run the wizard.
- **Fallbacks** (never hang): if a target gets no tap within 30s, or
  verification fails 3 full passes in a row, the firmware falls back to the
  documented vendor-default ADC constants (see the pinout table) with a warning
  and keeps running. The fallback is *not* persisted, so the next boot retries
  the wizard.

The affine solve is pure math with no hardware dependency, so it's unit tested
on a normal host toolchain in the `logic` crate (`solve_affine` in
[`logic/src/touch_calibration.rs`](logic/src/touch_calibration.rs)); the
device-facing wizard/NVS/gesture code is in
[`src/touch_calibration.rs`](src/touch_calibration.rs).

## External services

### Prayer times: ezanvakti.emushaf.net (via `cloud/`)

Turkish Diyanet prayer times API, HTTPS, no API key needed. The ESP32 **never
calls `ezanvakti.emushaf.net` directly**; all upstream requests are proxied,
cached, and compacted by the AWS backend in [`cloud/`](#cloud-backend-cloud)
over the device's existing AWS IoT Core mTLS/MQTT session. Upstream endpoints
consumed by the Lambda:

| Endpoint | Purpose |
| --- | --- |
| `GET /ulkeler` | list of countries |
| `GET /sehirler/{ulkeId}` | cities/regions in a country |
| `GET /ilceler/{sehirId}` | districts in a city/region |
| `GET /vakitler/{ilceId}` | ~32 days of prayer times for a district |

The district id (`ilceId`) is resolved on-device through the Settings →
Location page (see [`src/location_setup.rs`](src/location_setup.rs)): a typed
search at each level sends a query to the cloud backend, which lazily caches
each level in S3 and returns at most 7 matching rows (`~400 B`) so large
location lists never exceed the device's MQTT/RAM limits. Some countries — the
Netherlands among them — expose the whole country as a single pseudo-city
(`UlkeID=4` → `SehirID=721`, named "HOLLANDA") with the real towns one level
deeper as districts, so **Haarlem** is picked at the *district* step
(`IlceID=13877`), not the city step. The confirmed selection (ids + display
names) is persisted to NVS via [`src/location.rs`](src/location.rs) (and synced
via the `vaktus` Device Shadow), defaulting to Haarlem on a fresh device.

The firmware caches the compact 32-day `PrayerPack` v2 blob (~2.6 KB) in NVS
flash (see "NVS caching of prayer data" under
[Software architecture](#software-architecture) below) and requests a refresh
from the cloud whenever fewer than 7 days remain (throttled to once every 5
minutes) or after a location change. Each compact day row carries:

- `MiladiTarihKisa` — Gregorian date (`"DD.MM.YYYY"`), used to match today's
  row and shown in the header in Miladi mode
- `HicriTarihKisa` — Hijri date (`"D.M.YYYY"`), shown in the header when Date
  mode is set to Hijri in Settings
- `Imsak`, `Ogle`, `Ikindi`, `Aksam`, `Yatsi` — the 5 daily vakits (`"HH:MM"`)
- `Gunes` — sunrise (`"HH:MM"`), excluded from the 5 prayer cards and paired
  with `Aksam` (sunset) to compute the 12 daytime and 12 nighttime Planetary
  Hours
- `tz_offset_min` — signed UTC offset in minutes parsed by the cloud Lambda
  from `MiladiTarihUzunIso8601` (e.g. `+60` CET, `+120` CEST, `+180` TRT), so
  any location worldwide resolves accurate local wall-clock time and handles
  DST transitions cleanly

### Time sync: NTP

`esp_idf_svc::sntp::EspSntp` with ESP-IDF's defaults: `0.pool.ntp.org` through
`3.pool.ntp.org`. The firmware waits up to 20s for a sync at boot before
continuing (it proceeds either way — see [Software architecture](#software-architecture) for
why a failed/slow sync isn't fatal).

**Local time is NOT computed via libc `tzset`/`localtime_r`** —
[`logic/src/prayer_times.rs`](logic/src/prayer_times.rs) resolves the per-day
UTC offset from each cached row's `tz_offset_min` (handling midnight crossings
and DST transition days across any timezone worldwide). Before the first cloud
prayer pack arrives, [`logic/src/time_utils.rs`](logic/src/time_utils.rs) falls
back to pure-Rust Europe/Amsterdam CET/CEST calendar math (last Sunday of
March/October at 01:00 UTC).

## Software architecture

```
src/
├── main.rs               WiFi/SNTP/display/touch/backlight bring-up, main loop,
│                         10s / tap screen rotation, Prayer Times dashboard drawing
├── planetary_screen.rs   Planetary Hours (Yıldız Saatleri) screen: 16×16 1-bit
│                         planet bitmaps (6× hero, 2× footer) and 5-card strip
├── framebuf.rs           Reusable 480×20 RGB565 strip framebuffer (`BufferedDisplay`)
├── text.rs               ISO 8859-9 (Latin-5) localized text rendering helpers
├── settings.rs           NVS load/save for language, date mode, backlight, and dirty flags
├── settings_screen.rs    Settings screen: language/date/brightness + 4 System actions
├── backlight.rs          12-bit LEDC PWM driver with non-blocking hardware fades
├── backlight_screen.rs   Display Brightness screen: Auto/Manual toggle + live steppers
├── keyboard.rs           Shared on-screen keyboard + text-entry screen (WiFi + Location)
├── about.rs              About page: hardware model, firmware version, MAC, cloud status
├── cloud.rs              AWS IoT link on iot-device-sdk (prayers, location search,
│                         and bidirectional `vaktus` named shadow sync)
├── location.rs           NVS load/save for the selected location
├── location_setup.rs     Touch-driven location picker via cloud lazy-cached search
├── prayer.rs             Re-exports `DayTimes` / `PrayerPack` v2 and offset resolver
├── cache.rs              NVS load/save for the compact 32-day `PrayerPack` blob
├── rgb_led.rs            Common-anode onboard RGB status LED mirroring the fıkh zone
├── touch.rs              XPT2046 touch driver (pressure + raw X/Y coordinates)
├── touch_calibration.rs  NVS persistence + 5-point calibration wizard + gesture
├── wifi_credentials.rs   NVS load/save for the on-device WiFi credentials
├── wifi_setup.rs         Touch-driven WiFi provisioning: scan picker + keyboard
├── time_utils.rs         Re-exports pure calendar/timezone helpers from `logic`
└── segdisplay.rs         Seven-segment-style big digit renderer for the countdown

logic/                    Host-testable pure Rust crate (no ESP-IDF dependency)
├── backlight.rs          Sunrise/sunset + 2h dimming schedule, config, and gamma curve
├── prayer_times.rs       `DayTimes`, `PrayerPack` v2, and timezone offset resolution
├── planetary_hours.rs    Chaldean Planetary Hours engine (DST-safe UTC epoch math)
├── language.rs           TR / EN / NL translations, planet names, and nature labels
├── cloud.rs              MQTT topic helpers and `vaktus` shadow delta/report models
├── location.rs           Location selection model and ID validation
├── time_utils.rs         Howard Hinnant civil calendar + ISO/HH:MM parsing
├── touch_calibration.rs  Least-squares 5-point affine calibration solver
├── wifi_credentials.rs   SSID/WPA2 credential validation
└── zone.rs               Fıkh progress-zone thresholds (Fazilet / Cevaz / Kerahet)
```

- **Rendering**: full-screen transitions and partial regions render through a
  single reusable `480×20` RGB565 strip framebuffer
  ([`src/framebuf.rs`](src/framebuf.rs), ~19 KB RAM) flushed over 80 MHz SPI
  DMA, eliminating clear-then-redraw flicker on the no-PSRAM ESP32.
  - On the **Prayer Times** view, the header and next-vakit label repaint at
    minute cadence, the 5 vakit cards repaint only on state/zone transitions,
    and the seven-segment countdown + progress bar update every second.
  - On the **Planetary Hours** view, there is no ticking second countdown — the
    screen renders on entry and refreshes calmly once per minute. All 7
    classical planet symbols are stored as `16×16` 1-bit bitmaps (`224 B` total
    in flash) drawn with horizontal run-length rectangles inside each strip.
- **Screen rotation & touch input**: the display and touch controller share one
  SPI2 bus (`SpiDriver` wrapped in an `Rc`, 80 MHz write-only for the display
  and 2 MHz full-duplex for XPT2046). Every **10 seconds**, the dashboard
  rotates automatically between **Prayer Times** and **Planetary Hours** (when
  sunrise data is present). Tapping the top-right gear icon (`~30×30` tap
  square) from either view opens **Settings**; tapping anywhere else on the
  dashboard switches immediately between the two views and resets the 10-second
  timer. The onboard RGB status LED continues reflecting the current prayer's
  fıkh zone regardless of which view is on screen. Raw touches are mapped
  through the calibrated affine transform (`Calibration::to_screen`) before
  hit-testing.
- **Fonts & localization**: the UI renders in one of three languages — Türkçe,
  English or Nederlands — chosen from Settings (or remotely via the `vaktus`
  Device Shadow) and persisted to NVS ([`src/settings.rs`](src/settings.rs)).
  All three use `embedded-graphics`' `mono_font::iso_8859_9` (Latin-5) fonts
  (covering Turkish İ/ı/Ş/ş/Ğ/ğ/Ö/ö/Ü/ü/Ç/ç; see [`src/text.rs`](src/text.rs)).
  An Arabic UI option existed up to v0.7.0 and was removed to free flash for
  dual OTA slots (stored byte `2` falls back to Türkçe).
- **Resilience**: if WiFi fails to connect at boot, the device retries saved
  credentials a bounded number of times (showing a "reconnecting" status when
  cached data exists) and then drops into the on-device WiFi setup flow. A
  failed/slow NTP sync isn't fatal — ESP-IDF SNTP finishes in the background.
  If the cloud is unreachable, the dashboard keeps running from the NVS prayer
  cache and retries refresh requests every 5 minutes.
- **Automatic backlight dimming**: [`logic/src/backlight.rs`](logic/src/backlight.rs)
  drives GPIO27 via 12-bit LEDC PWM ([`src/backlight.rs`](src/backlight.rs))
  with smooth, non-blocking ESP-IDF hardware fades (`1.5 s` on phase
  transitions) based on each day's `Gunes` (sunrise) and `Aksam` (sunset) times
  in UTC epoch seconds (handling midnight rollovers and DST cleanly). All
  levels are calibrated in **perceived brightness** (`10..=100%`) mapped through
  a $\gamma = 2.2$ power curve above a 2% linear PWM floor: defaults are
  **100%** during daylight (`[sunrise, sunset)`), **75%** (~50% linear PWM) for
  2 hours after sunset (`[sunset, sunset + 2h)`), and **50%** (~19% linear PWM)
  at night (`[sunset + 2h, next sunrise)`), returning to **100%** at sunrise.
  Opening **Settings** (or any sub-flow) during Evening/Night auto-dim smoothly
  brightens the panel to the daytime level (`300 ms`) and dims back (`800 ms`)
  on exit; **Settings → Brightness**
  ([`src/backlight_screen.rs`](src/backlight_screen.rs)) lets you switch
  between `Auto` and `Manual` or tune each level with live preview, and the
  same `config.backlight` object (`auto_dim`, `day`, `evening`, `night`,
  `manual`) can be overridden remotely via the `vaktus` Device Shadow.
- **Touch calibration**: see [Touch calibration](#touch-calibration) for the
  first-boot wizard, raw→screen affine mapping, and re-calibration.
- **NVS caching of prayer data**: the compact `PrayerPack` v2 JSON (~2.6 KB for
  32 days) is persisted verbatim into the `namaz`/`days` NVS blob
  ([`src/cache.rs`](src/cache.rs)). At boot, the cache is loaded before network
  activity so the dashboard appears immediately once WiFi+NTP are ready. Legacy
  `v: 1` blobs (without `Gunes`) are ignored at load time so the device
  requests a fresh `v: 2` pack automatically.

## Cloud backend (`cloud/`)

The [`cloud/`](cloud/) directory contains the self-contained AWS backend
(Terraform + Go Lambda) that decouples the ESP32 from direct external HTTPS
calls to `ezanvakti.emushaf.net` while staying within AWS Free Tier and the
platform's policy rules (`iot-device-sdk/tflint/policies/cloud.rego`). See
[`docs/cloud-prayer-times-plan.md`](docs/cloud-prayer-times-plan.md) for the
full design rationale.

```mermaid
flowchart TD
    ESP["ESP32 Device (vaktus)"]
    SHADOW["AWS IoT Named Shadow: vaktus"]
    RULE_P["IoT Rule: vaktus_prayers (Basic Ingest)"]
    RULE_L["IoT Rule: vaktus_location (Basic Ingest)"]
    SQS["SQS Standard: vaktus-requests"]
    LAMBDA["Go Lambda: vaktus-cloud (128 MB, max_concurrency=2)"]
    S3["S3 Bucket: vaktus-data-<account>"]
    API["ezanvakti.emushaf.net (timeout <= 5s)"]

    ESP <-->|"reported + desired delta"| SHADOW
    ESP -->|"Publish: $aws/rules/vaktus_prayers/<thing>"| RULE_P
    ESP -->|"Publish: $aws/rules/vaktus_location/<thing>"| RULE_L
    RULE_P --> SQS
    RULE_L --> SQS
    SQS -->|"ESM batch=1, max_concurrency=2"| LAMBDA
    LAMBDA <-->|"Read/Write cache & archive"| S3
    LAMBDA -->|"Cache miss / refresh (HTTPS)"| API
    LAMBDA -->|"Publish retain=true: cmd/<thing>/prayers"| ESP
    LAMBDA -->|"Publish: cmd/<thing>/location (<= 7 matches)"| ESP
```

### What `cloud/` contains

```
cloud/
├── main.tf, variables.tf, outputs.tf, versions.tf   S3, SQS, IAM, IoT rules, Lambda build & deploy
├── .tflint.hcl                                      OPA/platform policy linting config
└── lambda/vaktus_cloud/
    ├── main.go              SQS handler routing `prayers` and `location` requests + IoT publish
    ├── emushaf.go           HTTP client (<= 5s timeout), `PrayerPack` v2 builder (`Gunes` + `tz_offset_min`)
    ├── cache.go             S3 read-through cache, historical archiving, stale-while-revalidate
    ├── search.go            Server-side Turkish/diacritic-folded location filtering (max 7 results)
    └── vaktus_cloud_test.go Unit tests (shared search fixtures, S3 cache/upgrade, SQS→IoT end-to-end)
```

### Key responsibilities

- **Zero-cost Basic Ingest & concurrency protection**: devices publish requests
  to `$aws/rules/vaktus_prayers/<thing>` and
  `$aws/rules/vaktus_location/<thing>` (Basic Ingest, `$0` messaging fee). Both
  IoT rules carry `tags = { killable = "true" }` (for the platform guard) and
  enqueue into a single SQS Standard queue (`vaktus-requests`) consumed by
  `vaktus-cloud` with `scaling_config.maximum_concurrency = 2`, protecting the
  account's shared 10-concurrency Lambda pool without reserving slots.
- **Compact `PrayerPack` v2 & S3 read-through caching**: on a `prayers`
  request, `vaktus-cloud` checks `prayers/<district_id>/current.json` in S3.
  If the cached pack matches `v: 2` and still has `>= 14` days remaining, it is
  served directly from S3 (`< 100 ms`). Otherwise the Lambda fetches
  `/vakitler/<district_id>` from `ezanvakti.emushaf.net`, extracts each day's
  `MiladiTarihKisa`, `HicriTarihKisa`, `Imsak`, `Gunes`, `Ogle`, `Ikindi`,
  `Aksam`, `Yatsi`, and signed UTC offset (`tz_offset_min` from
  `MiladiTarihUzunIso8601`) into a compact 9-element JSON tuple (~2.6 KB for 32
  days), stores `current.json`, writes an immutable raw snapshot under
  `prayers/<district_id>/archive/<YYYY-MM-DD>.json` (365-day S3 lifecycle
  expiry), and publishes the pack to `cmd/<thing>/prayers` with `retain=true`.
  If upstream fails, stale S3 data is served (`stale-while-revalidate`); error
  responses are published with `retain=false` so they never overwrite a good
  retained pack.
- **Lazy-cached, server-filtered location search**: on a `location` request
  (`countries`, `cities`, or `districts`), `vaktus-cloud` lazily fetches only
  the requested level from `emushaf`, caches it in S3 for 90 days, folds
  Turkish/European diacritics (matching the shared fixture in
  [`testdata/location_search_cases.json`](testdata/location_search_cases.json)),
  and publishes at most 7 results (`~400 B`) to `cmd/<thing>/location` — avoiding
  the raw 18+ KB payloads that would exceed the ESP32's 16 KiB MQTT limit.
- **Bidirectional `vaktus` Device Shadow config**: language, date mode,
  backlight dimming (`config.backlight`: `auto_dim`, `day`, `evening`, `night`,
  `manual`), and selected location are synchronized through the `vaktus` named
  shadow (`reported` / `desired`), allowing remote configuration from the
  platform portal with atomic remote location switches (a new district is
  committed only after its `PrayerPack` arrives).

### Deploying and testing `cloud/`

Terraform builds the Linux/amd64 Go Lambda binary (`bootstrap`) automatically
via `terraform_data.build_cloud` whenever any Go source file changes and
uploads the resulting zip. Deploy using the MFA-protected `aws-vault` profile:

```sh
cd cloud
go test -v -race ./...
aws-vault exec ergousha-admin -- terraform init
aws-vault exec ergousha-admin -- terraform apply
```

[`.github/workflows/cloud.yml`](.github/workflows/cloud.yml) runs `gofmt`,
`go test -v -race ./...`, `terraform fmt`/`validate`, and `tflint` against the
pinned `iot-device-sdk` OPA policies on every pull request touching `cloud/`.

## Cloud link and OTA updates

The display is the `vaktus` product of the Ergousha AWS IoT platform in
[`ergousha/iot-platform`](https://github.com/ergousha/iot-platform) (see
[Platform ecosystem & repository relationships](#platform-ecosystem--repository-relationships)
for the full cross-repo overview and contract). The cloud link runs on its own
thread; the dashboard never blocks on it, and cached prayer times keep working
offline until the 32-day window runs out.

Everything the platform defines (enrolment, OTA, the `platform` shadow, the
bench console, the publish limiter) comes from
[`ergousha/iot-device-sdk`](https://github.com/ergousha/iot-device-sdk)
(governed by
[`PLATFORM.md`](https://github.com/ergousha/iot-device-sdk/blob/2347097f8c52ad5acf68d2b3768890b412411df1/PLATFORM.md));
this firmware adds its `vaktus` shadow sync and prayer/location MQTT handlers
(backed by [`cloud/`](#cloud-backend-cloud)). Images carry **no secrets**: the
endpoint and provisioning template are compiled in from
[`platform.toml`](platform.toml), and the claim credential and WiFi reach a
unit only at the bench, over the serial console.

```mermaid
sequenceDiagram
    participant O as Owner (ergo commission)
    participant D as Display (ESP32 + ATECC608B)
    participant IOT as AWS IoT Core
    participant HOOK as Pre-provisioning hook
    participant DB as Device registry
    D->>D: first boot: lock the chip, generate the slot-0 key (one-way)
    O->>D: PLATFORM INFO (serial console)
    D-->>O: PLATFORM REGISTER mac=… pubkey=…
    O->>DB: record: product vaktus, this key, enrol_by now + 1 h
    O->>D: PLATFORM SET claim_cert / claim_key / wifi_*, ENROL
    O->>IOT: claim certificate ACTIVE (for the window only)
    D->>IOT: connect as claim-<MAC12>
    D->>IOT: CreateCertificateFromCsr (CSR signed inside the chip)
    IOT-->>D: certificate for the chip's key
    D->>IOT: RegisterThing (SerialNumber, MacAddress)
    IOT->>HOOK: pre-provisioning check
    HOOK->>DB: record for this MAC: once, in its window, this key
    IOT-->>D: thingName
    D->>D: store the identity, erase the claim
    D->>IOT: connect as the thing, TLS signed by the chip
    D->>IOT: AWS IoT Jobs (OTA), shadows "platform" and "vaktus"
```

### Secure element: ATECC608B

An ATECC608B add-on sits on the board's 4-pin I2C header (**SDA GPIO32, SCL
GPIO25**, address 0xC0; the module brings its own pull-ups). The classic ESP32
has no key-protection hardware of its own, so the chip holds the device's
private key: generated inside it, never readable, and the only key the device
ever authenticates with.

![Back view of the display board with the ATECC608B secure element attached](docs/board-atecc608b.jpg)

- **First boot** (any blank chip): the firmware locks the configuration zone as
  it left the factory (slot 0 is already a P-256 private key for external
  signing, writable only by GenKey), locks the data zone, generates the key in
  slot 0 and locks the slot. **This is one-way**: the chip keeps that key for
  good. Each step checks the lock state first, so a power cut resumes.
- The firmware talks to the chip through Microchip CryptoAuthLib
  (`espressif/esp-cryptoauthlib`, TrustCustom), on a private device context;
  esp-tls uses it for the TLS handshake (`CONFIG_ESP_TLS_USE_SECURE_ELEMENT`).
- `examples/atecc608_probe.rs` is a read-only bench check of a chip (revision,
  serial, lock state, slot configuration, self-test):
  `cargo build --release --example atecc608_probe`.

### Commissioning a unit

Once, at the bench, with the unit on USB and the owner's AWS session (using
`ergo` from [`iot-device-sdk`](https://github.com/ergousha/iot-device-sdk)):

```sh
WIFI_PSK=<psk> aws-vault exec ergousha-admin -- \
    cargo run --manifest-path ../iot-device-sdk/Cargo.toml -p ergo -- \
    commission --product vaktus --port /dev/cu.usbserial-110 \
    --wifi-ssid <ssid> --wifi-psk-env WIFI_PSK
```

`ergo` reads the MAC and the chip's public key off the
console, registers them, writes the claim and WiFi into NVS `platform`, opens
a short enrolment window and waits until the unit is enrolled. The unit erases
the claim as soon as it has its own certificate. Without a claim a unit waits
(**Settings → About → Cloud**: `awaiting commissioning (MAC)`); a refusal backs
off from a minute to six hours. The stored identity remembers which key it was
issued for, so a unit whose ATECC608B module is replaced enrols again
(`ergo commission --reprovision`).

### OTA updates

Merging a `feat:` or `fix:` commit to `main` runs the SDK's reusable
[`firmware-release.yml`](https://github.com/ergousha/iot-device-sdk/blob/main/.github/workflows/firmware-release.yml)
workflow (pinned in [`.github/workflows/release.yml`](.github/workflows/release.yml)),
which uploads `app.bin`, `factory.bin`, `manifest.json`, and `manifest.sig` to
`s3://<firmware bucket>/releases/vaktus/<X.Y.Z>/` (served over CloudFront).
The `iot-platform` OTA controller verifies the signature and rolls the release
out via AWS IoT Jobs to `esp32-ztp-vaktus-canary` first, waits out the
**24-hour** soak gate, and then promotes it to `esp32-ztp-vaktus-fleet` (no
other product's fleet can ever receive it). The SDK runs the platform's Jobs
state machine (`iot-jobs`): it installs only a version greater than the running
one (unless the job says `downgrade`), checks the job's signed manifest against
the compiled-in keys in `keys/` (it is built `signed-only`: a job without one
fails with `sig`), downloads the image over HTTPS into the inactive slot while
hashing it, restarts into it, and the **new** image reports SUCCEEDED once it
has reached AWS IoT and marked itself valid. An image that does not get there
within 10 minutes restarts, and the bootloader rolls it back; the previous
image then reports FAILED, `rollback`. A job for another product, or for an
operation the firmware does not know, is REJECTED without a download.

### Flash layout

[`partitions.csv`](partitions.csv), 4 MB:

| Partition | Offset | Size | |
| --- | --- | --- | --- |
| `nvs` | `0x9000` | 24 KiB | WiFi, calibration, location, prayer cache, cloud identity, pending OTA job |
| `otadata` | `0xf000` | 8 KiB | which slot boots |
| `phy_init` | `0x11000` | 4 KiB | RF calibration |
| `ota_0` / `ota_1` | `0x20000` / `0x210000` | 1984 KiB each | application slots (image ≈ 1.6 MB) |

OTA never rewrites the partition table or the bootloader, so both are frozen
for units in the field.

### Moving a unit to the OTA layout

Units flashed before v0.8 have a single `factory` partition. Move them over
once, over USB; `nvs` keeps its place, so their settings survive:

```sh
cargo build --release
espflash flash --bootloader target/bootloader.bin --partition-table partitions.csv \
    --target-app-partition ota_0 --erase-parts otadata \
    target/xtensa-esp32-espidf/release/namaz-vakti
```

`--bootloader` matters: espflash's bundled bootloader has no OTA rollback.
`--erase-parts otadata` matters on every USB flash, not only this one: after
an OTA update otadata points at `ota_1`, and without the erase the bootloader
keeps booting that instead of what was just written to `ota_0`. The
`cargo run` runner passes all of these; [`espflash.toml`](espflash.toml) only
covers the bootloader and the partition table.

### Build configuration

`build.rs` calls `platform_build::configure()` (iot-device-sdk): it reads
[`platform.toml`](platform.toml), checks the frozen partition rows, pins the
version (`FW_VERSION`, else the crate version) and stages the bootloader. No
AWS access and no secret is involved; a plain `cargo build --release` produces
the image that ships. `scripts/scan-image.py firmware.bin` checks an image
holds no private key and no certificate but the Amazon root CA (CI runs it).

The SDK comes through git. If your git configuration rewrites GitHub HTTPS
URLs to SSH (`url.….insteadOf`), let Cargo use the git CLI:
`export CARGO_NET_GIT_FETCH_WITH_CLI=true`.

## Rust / ESP-IDF toolchain setup

This targets the **classic ESP32**, which is Xtensa (not RISC-V) and needs
Espressif's Rust fork instead of upstream `rustc`, plus a full ESP-IDF
checkout (this uses `esp-idf-hal`/`esp-idf-svc`, i.e. `std`, not the
bare-metal `esp-hal`/`no_std` stack).

One-time setup:

```sh
# Xtensa Rust toolchain + LLVM + GCC
cargo install espup --locked
espup install --targets esp32
. ~/export-esp.sh   # run in every new shell before building; sets PATH/LIBCLANG_PATH

# ESP-IDF's build system needs these (native/system packages, e.g. via
# apt or Homebrew — anything that puts them on PATH works)
#   cmake, ninja

# Linker shim required by esp-idf-hal/esp-idf-svc std builds
cargo install ldproxy --locked

# Flashing tool
cargo install espflash --locked
```

`ESP_IDF_TOOLS_INSTALL_DIR = "workspace"` in [`.cargo/config.toml`](.cargo/config.toml)
means the first `cargo build` clones and builds ESP-IDF itself (~1-2GB,
several minutes) into `.embuild/` inside this project directory — no global
install needed, but expect a slow first build.

### macOS-specific gotchas

- **`cmake`/`ninja` via Homebrew**: `brew install cmake ninja`.
- **If `cargo`/`rustc` aren't on `PATH` even after `. ~/export-esp.sh`**:
  Homebrew's `rustup` formula (`brew install rustup`) doesn't create the
  usual `~/.cargo/bin/cargo`/`rustc` proxy shims that `rustup-init` normally
  does, so plain `rustup`-managed toolchains can be invisible to your shell.
  Confirm with `rustup which cargo` (should resolve to the `esp` toolchain
  because of [`rust-toolchain.toml`](rust-toolchain.toml)); if that path
  works but bare `cargo` doesn't, add its directory to `PATH` for the
  session: `export PATH="$HOME/.rustup/toolchains/esp/bin:$PATH"`.
- **No CH340/CP210x driver install needed** on modern macOS (Ventura+) —
  Apple ships native DriverKit support for those chips
  (`AppleUSBCHCOM.dext`/`AppleUSBSLCOM.dext`). If the board doesn't show up
  as `/dev/cu.usbserial-*` after plugging in (see
  [Build & flash](#build--flash) below), suspect the USB cable (many bundled
  cables are charge-only) or port/hub before chasing a driver.

## Configuration (WiFi credentials)

WiFi credentials are set **on the device**: on first boot (or whenever the
saved credentials stop working), the panel drops into a touch-driven setup
flow — scan for a network, tap to pick it, and type the passphrase on an
on-screen keyboard. Credentials are stored in NVS flash (namespace `wifi`,
key `creds`) and reused on every later boot. You can re-run setup any time from
**Settings → WiFi** (e.g. after changing routers or passwords). No reflash is
needed to change networks.

### Seeding credentials at the bench

A headless unit (no one to tap through setup) takes the WiFi written at the
bench by `ergo commission --wifi-ssid … --wifi-psk-env …`: on first boot it is
copied into the setup's own NVS record. The on-device value always wins
afterwards. Nothing is compiled into the image.

## Build & flash

```sh
. ~/export-esp.sh
cargo build --release
cargo run --release      # flashes (bootloader, partition table, ota_0) and opens the monitor
# or by hand:
espflash flash --port /dev/ttyUSB0 --bootloader target/bootloader.bin \
    --partition-table partitions.csv --target-app-partition ota_0 --erase-parts otadata \
    target/xtensa-esp32-espidf/release/namaz-vakti
espflash monitor --port /dev/ttyUSB0   # optional: view logs over serial
```

A unit still on the old single-app layout needs the one-time move in
[Moving a unit to the OTA layout](#moving-a-unit-to-the-ota-layout).

`--port` can be omitted — `espflash flash` will prompt you to pick from the
detected ports if there's ambiguity. To find it yourself:

- **macOS**: `ls /dev/cu.*` before and after plugging in; the new entry is
  usually `/dev/cu.usbserial-<n>`. If nothing new shows up, it's almost
  always the USB cable (charge-only) or port, not a missing driver — see
  the macOS gotchas above.
- **Linux**: `/dev/ttyUSB0` (or `ttyACM0`) as in the example above; `dmesg
  | tail` after plugging in confirms it.

`espflash monitor` opens an interactive session (`Ctrl+R` reset, `Ctrl+C`
exit) and needs a real terminal with a TTY attached — it'll fail with
"Failed to initialize input reader" if run from a script or a
non-interactive shell.

### Flashing from WSL2

If you're building on Windows under WSL2, the board enumerates as a Windows
COM port and isn't visible to Linux until you attach it with
[usbipd-win](https://github.com/dorssel/usbipd-win):

```powershell
# Windows PowerShell, as Administrator, one-time:
winget install usbipd

usbipd list                              # find the board's BUSID (look for "CH340"/"CP210x"/"USB Serial")
usbipd bind --busid <BUSID>               # one-time per device
usbipd attach --wsl --busid <BUSID>       # run again any time the board is unplugged/replugged
```

It should then show up in WSL as `/dev/ttyUSB0`.
