# Заметки к выпуску v0.2.0

- Динамические проверки поддерживают действующий публичный API Cheburcheck. Compose читает `CHEBURCHECK_API_TOKEN` из локального `.env`. Настройка через отдельный файл секрета доступна через `compose.dynamic.yaml`.
- При сбое динамики сохраняется последний успешный снимок, а метрика успешности становится нулевой. После `429` или отказа в авторизации токена экспортер ждёт следующего цикла.
- Появились метрики `cheburcheck_dynamic_probe_cached` и `cheburcheck_api_credits*`. Существующие имена метрик сохранены.
- Docker builder, CI и локальный toolchain используют Rust 1.100.0.
- Транзитивная зависимость `url` обновлена до 2.5.9. [Бюллетень RustSec](https://rustsec.org/advisories/RUSTSEC-2026-0592.html)
- Рантайм основан на Debian 13 Distroless без OpenSSL и zstd. Из прежнего образа переносится только нужная для загрузки бинарника библиотека libgcc с пакетными метаданными и лицензией.

## Миграция с v0.1.0

Сохраните четыре существующие цели в `config.yaml` и кэш в `./data`. Оставьте `static.interval: 5m` и задайте `dynamic.interval: 6h`. Для автоматического включения динамики удалите явное `dynamic.enabled: false` из старого конфига и добавьте полученный токен в `.env`. Конфигурации с `3h` поддерживаются. Для установки и возврата к предыдущему digest используйте [инструкцию по обновлению и откату](docs/upgrading.md).

## Стабильная публикация

После согласования стабильного выпуска слейте проверенный PR обычным способом. Дождитесь зелёного CI на коммите `master`. CI публикует `latest` и полный SHA этого коммита. Проверьте, что эти ссылки указывают на один digest. По этому digest добавьте тег `v0.2.0` без повторной сборки:

```sh
image='ghcr.io/astronaut808/cheburcheck-exporter'
docker buildx imagetools create --prefer-index=false \
  --tag "$image:v0.2.0" "$image@sha256:<verified-master-digest>"
docker buildx imagetools inspect "$image:v0.2.0"
```

Опубликуйте GitHub Release `v0.2.0` на том же коммите `master`. Включите digest образа, миграцию и ссылку на команды отката. Для установки можно выбрать `CHEBURCHECK_EXPORTER_IMAGE=ghcr.io/astronaut808/cheburcheck-exporter:v0.2.0` или digest.
