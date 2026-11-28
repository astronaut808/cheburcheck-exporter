# Обновление и откат

## Обновление

В существующем каталоге Compose сохраните `config.yaml` и каталог `data`. Получите и запишите digest запущенного образа для отката.

```sh
old_image_id="$(docker inspect -f '{{.Image}}' cheburcheck-exporter)"
docker image inspect -f '{{range .RepoDigests}}{{println .}}{{end}}' "$old_image_id"
```

В основном Compose уже есть переменная `CHEBURCHECK_EXPORTER_IMAGE`. Если в вашей копии образ указан жёстко, поменяйте только поле `image`. Подставьте digest из PR для тестового образа или из стабильного выпуска.

```sh
export CHEBURCHECK_EXPORTER_IMAGE='ghcr.io/astronaut808/cheburcheck-exporter@sha256:<digest>'
docker compose pull cheburcheck-exporter
docker compose up -d cheburcheck-exporter
curl -fsS http://localhost:10056/health
curl -fsS http://localhost:10056/metrics
```

До получения ключа установите `dynamic.enabled: false`. При подключении токена добавьте `-f compose.yaml -f compose.dynamic.yaml` к командам Compose. [Подключение токена](dynamic-checks.md#подключение-токена)

## Откат

Для отката верните прежний digest и восстановите настройки из сохранённой копии `config.yaml`. Повторите `pull` и `up` с файлами Compose, которые использовались до обновления. Если прежний образ был собран локально и у него нет digest из реестра, присвойте сохранённому ID локальный тег, выберите его через `CHEBURCHECK_EXPORTER_IMAGE` и запустите `docker compose up -d --pull never cheburcheck-exporter`.
