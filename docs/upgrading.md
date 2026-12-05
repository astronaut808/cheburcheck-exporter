# Обновление и откат

## Обновление

В существующем каталоге Compose сохраните `config.yaml` и каталог `data`. Получите и запишите digest запущенного образа для отката.

```sh
old_image_id="$(docker inspect -f '{{.Image}}' cheburcheck-exporter)"
docker image inspect -f '{{range .RepoDigests}}{{println .}}{{end}}' "$old_image_id"
```

Возьмите [актуальный compose.yaml](../compose.yaml) из выбранного выпуска. Если у вас собственные порты или каталоги, сохраните их и добавьте ключ `CHEBURCHECK_API_TOKEN:` в `environment` сервиса `cheburcheck-exporter`.

Чтобы закрепить тестовый или стабильный образ по digest, добавьте строку в локальный `.env`, сохранив его остальные параметры. Используйте digest из PR или выпуска.

```dotenv
CHEBURCHECK_EXPORTER_IMAGE=ghcr.io/astronaut808/cheburcheck-exporter@sha256:<digest>
```

Если ваша копия Compose содержит жёстко заданный образ, возьмите поле `image` из актуального Compose для поддержки этой переменной. Затем обновите контейнер.

```sh
docker compose pull cheburcheck-exporter
docker compose up -d cheburcheck-exporter
curl -fsS http://localhost:10056/health
curl -fsS http://localhost:10056/metrics
```

Статика работает без ключа. Чтобы после выдачи токена динамика включалась автоматически, уберите явное `dynamic.enabled: false` из старого конфига. [Подключение токена](dynamic-checks.md#подключение-токена)

### Переход с v0.1.0

Сохраните существующие цели в `config.yaml` и кэш в `./data`. Для четырёх целей оставьте `static.interval: 5m` и задайте `dynamic.interval: 6h`. Прежний интервал `3h` поддерживается. В `.env` можно выбрать версионный образ `CHEBURCHECK_EXPORTER_IMAGE=ghcr.io/astronaut808/cheburcheck-exporter:v1.0.0`.

## Откат

Для отката верните прежний digest в `.env` и восстановите настройки из сохранённой копии `config.yaml`. Повторите `pull` и `up` с файлами Compose, которые использовались до обновления. Если прежний образ был собран локально и у него нет digest из реестра, присвойте сохранённому ID локальный тег, выберите его через `CHEBURCHECK_EXPORTER_IMAGE` и запустите `docker compose up -d --pull never cheburcheck-exporter`.
