# cheburcheck-exporter

Независимый Prometheus-экспортер для мониторинга блокировок доменов и IP-адресов. Оригинальный Cheburcheck разработан Иваном Евстратовым (LowderPlay). [Сайт Cheburcheck](https://cheburcheck.ru) · [Исходный проект](https://github.com/LowderPlay/cheburcheck)

Экспортер проверяет цели по локальным спискам и, если включена динамика, получает результаты распределённых сканеров Cheburcheck. Prometheus читает последний снимок из `/metrics` и хранит историю. Запрос метрик не запускает проверку.

## Быстрый запуск без API-токена

Нужны Docker и Docker Compose v2. Скопируйте `compose.yaml` и `config.example.yaml` из выбранного выпуска. При ограниченном доступе к пакету сначала выполните `docker login ghcr.io` с учётными данными, которым разрешено чтение пакета.

```sh
cp config.example.yaml config.yaml
mkdir -p data
sudo chown 10001:10001 data
docker compose up -d
curl -fsS http://localhost:10056/health
curl -fsS http://localhost:10056/metrics
```

Замените демонстрационные цели в `config.yaml` на свои. Имена должны быть уникальными. Допустимо от 1 до 20 целей. Статический режим принимает домены, IPv4, IPv6, IPv4-подсети от `/8`, IPv6-подсети от `/32` и ASN в формате `AS<номер>`. Указывайте адрес или домен без порта и схемы URL.

Контейнер работает от UID/GID `10001:10001`. Каталог `./data` должен быть доступен ему для записи. По умолчанию Compose открывает порт `10056` на всех интерфейсах. Если Prometheus запущен на том же хосте, можно поменять проброс порта на `127.0.0.1:10056:10056`. Метрики содержат имена и адреса целей.

Для локальной сборки используйте `docker compose -f compose.build.yaml up -d --build`. Compose подключает `./config.yaml` только для чтения. При запуске бинарника вне контейнера путь к конфигурации можно задать через `CHEBURCHECK_EXPORTER_CONFIG`.

## Статические проверки

Каждые пять минут модуль `querying::Checker` проверяет цели по локальным данным RKN, CDN и GeoIP. Кэш в `./data` сохраняется между перезапусками. Экспортер обновляет базы каждые шесть часов, при сбое сохраняет последние валидные данные и повторяет загрузку через пять минут. До первой успешной загрузки или чтения кэша проверки ждут данные.

Эта часть работает без токена и не вызывает `/check` или `/probe` публичного API. Используется `querying` из зафиксированного [коммита Cheburcheck](https://github.com/LowderPlay/cheburcheck/tree/6bf1fb4db2470bd67b17461784105868e88b71c9).

## Динамические проверки

Динамика по умолчанию выключена. Для работы с публичными сканерами подайте заявку администратору Cheburcheck. Условия выдачи и доступные лимиты уточняйте у оператора сервиса. [Официальная форма заявки](https://forms.gle/LSPcAV5n3CrdQLMP6) · [Документация авторизации](https://cheburcheck.ru/kb/api#authorization)

В `config.yaml` оставьте существующий раздел `targets` и задайте интервалы. При четырёх целях и интервале `6h` это около 16 запросов `/probe` в сутки при непрерывной работе, плюс запросы `/check` и один `/credits` на цикл. Допустимый минимум и значение по умолчанию при пропущенном `dynamic.interval` — `3h`.

```yaml
static:
  interval: "5m"
dynamic:
  enabled: true
  interval: "6h"
  base_url: "https://cheburcheck.ru"
```

### Подключение токена

Скопируйте [compose.dynamic.yaml](compose.dynamic.yaml) рядом с основным Compose-файлом. На Linux с обычным Docker импортируйте уже полученный токен из защищённого файла. В команде меняется только путь к этому файлу. Для rootless Docker или user namespace подберите владельца файла по отображению UID контейнера.

```sh
sudo install -d -m 0700 -o root -g root ./secrets
sudo install -m 0400 -o 10001 -g 10001 /path/to/private-token-file ./secrets/cheburcheck_api_token
docker compose -f compose.yaml -f compose.dynamic.yaml up -d cheburcheck-exporter
```

Для другого пути задайте `CHEBURCHECK_API_TOKEN_HOST_FILE` при запуске Compose. Экспортер смотрит на `CHEBURCHECK_API_TOKEN_FILE` внутри контейнера. При запуске с менеджером секретов можно вместо файла передать `CHEBURCHECK_API_TOKEN` через окружение процесса. Указывайте ровно один источник. Экспортер убирает внешние пробелы и завершающий перевод строки. При пустом, неверном или недоступном источнике он оставляет статический мониторинг активным и пишет причину в журнал. После замены файла перезапустите контейнер. При изменении окружения пересоздайте его. Храните секрет вне YAML, командной строки и Git.

`dynamic.base_url` задаёт доверенный HTTPS origin. Экспортер отправляет Bearer только этому origin в `/probe/<id>` и `/credits`. Он получает подписанный контекст через открытый `/check`, использует его целиком и читает SSE до `done`. HTTP-редиректы отклоняются. Сканеры поддерживают домены и отдельные публичные IP, если проверка такого адреса доступна у оператора.

### Ошибки и кредиты

| Симптом | Действие |
| --- | --- |
| `dynamic checks unavailable` | Проверьте наличие одного источника токена, права на файл и HTTPS в `dynamic.base_url`. |
| `401` от `/credits` или `/probe` | Проверьте действительность токена и замените просроченный или отозванный. Для `/probe` код также может означать, что API отклонил подписанный контекст. Если баланс только что прочитан успешно, экспортер продолжит цикл для остальных целей. |
| `403` от `/probe` | Проверьте доступ токена к сканерам и допустимость цели. |
| `429` | Проверьте баланс и лимиты, включая использование того же ключа другими клиентами. При необходимости увеличьте интервал. Экспортер пропускает остаток цикла и ждёт следующий плановый запуск. |
| `done` с меньшим числом ответов | Часть сканеров не успела ответить. Сравните `responded_probes` и `online_probes`. |

При положительном балансе допущенный запрос `/probe` расходует один кредит, в том числе при ответе из кэша. При нуле действует отдельный лимит оператора. `/credits` работает при нулевом балансе и не расходует его. Экспортер опрашивает баланс перед циклом, а цели проверяет последовательно с паузой между проверками. Доступные квоты зависят от сервиса и ключа. [Документация API](https://cheburcheck.ru/kb/api) · [Обработка лимитов в Cheburcheck](https://github.com/LowderPlay/cheburcheck/blob/4de934639c71b46ef432d3d5e181d277e009e830/website/src/api/rate_limit.rs)

## Prometheus

Если Prometheus запущен на другом хосте, подставьте доступный с него адрес экспортера.

```yaml
scrape_configs:
  - job_name: cheburcheck
    static_configs:
      - targets: ["exporter.example.com:10056"]
```

- `cheburcheck_database_update_success` и `cheburcheck_database_last_update_timestamp_seconds` показывают результат последнего обновления локальных баз и время последнего успеха. `cheburcheck_database_ipv4_addresses` содержит суммарный размер IPv4-списков RKN и CDN в адресах.
- `cheburcheck_target_check_success` показывает, удалась ли локальная проверка. `cheburcheck_target_blocked` и метрики RKN/CDN отражают совпадения по спискам. Метрики `*_info` показывают тип цели, IP, префиксы и доступные географические и сетевые данные.
- `cheburcheck_dynamic_check_success` равна `0` при сбое, пропуске из-за лимита или до первого завершённого запроса. При сбое старый успешный снимок сохраняется. Давность его получения можно проверить запросом `time() - cheburcheck_dynamic_last_fetch_timestamp_seconds`. Время получения снимка измеряет экспортер. Время измерения на сканере API не сообщает.
- `cheburcheck_dynamic_probe_cached` равна `1` для кэшированного результата, `0` для нового и отсутствует, если API не прислал поле `cached`.
- `cheburcheck_dynamic_probe_verdict` сохраняет все признаки сканера, а `cheburcheck_dynamic_verdict_count` суммирует их по цели. В одном ответе `ok` может соседствовать с блокирующим вердиктом. Проверяйте конкретный признак, например `cheburcheck_dynamic_verdict_count{verdict="tspu_block"} > 0`. Динамический `cdn_block` и статическое совпадение со списком CDN измеряют разные вещи.
- `cheburcheck_api_credits` содержит баланс ключа на момент опроса, без меток цели. При сбое `cheburcheck_api_credits_fetch_success` становится `0`, а баланс и `cheburcheck_api_credits_last_fetch_timestamp_seconds` сохраняются до следующего успешного опроса. До первого успешного опроса баланс отсутствует.

`/health` сообщает о работоспособности HTTP-сервера экспортера. Для контроля данных используйте метрики успешности и давности. Экспортер проверяет списки блокировок и интерпретирует ответы внешних сканеров. Для измерения доступности HTTP, TCP или ICMP нужен отдельный мониторинг.

## Обновление и откат

В существующем каталоге Compose сохраните `config.yaml`, каталог `data` и ссылку на прежний образ. Чтобы узнать digest запущенного образа, выполните:

```sh
old_image_id="$(docker inspect -f '{{.Image}}' cheburcheck-exporter)"
docker image inspect -f '{{range .RepoDigests}}{{println .}}{{end}}' "$old_image_id"
```

В основном Compose уже есть переменная `CHEBURCHECK_EXPORTER_IMAGE`. Если в вашей копии образ указан жёстко, поменяйте только поле `image`. Подставьте digest из PR для тестового образа или из стабильного выпуска:

```sh
export CHEBURCHECK_EXPORTER_IMAGE='ghcr.io/astronaut808/cheburcheck-exporter@sha256:<digest>'
docker compose pull cheburcheck-exporter
docker compose up -d cheburcheck-exporter
curl -fsS http://localhost:10056/health
curl -fsS http://localhost:10056/metrics
```

До получения ключа установите `dynamic.enabled: false`. При подключении токена добавьте `-f compose.yaml -f compose.dynamic.yaml` к командам Compose. Для отката верните прежний digest и восстановите настройки из сохранённой копии `config.yaml`. Повторите `pull` и `up` с файлами Compose, которые использовались до обновления. Если прежний образ был собран локально и у него нет digest из реестра, присвойте сохранённому ID локальный тег, выберите его через `CHEBURCHECK_EXPORTER_IMAGE` и запустите `docker compose up -d --pull never cheburcheck-exporter`.

## Разработка и лицензия

Docker builder, CI и `rust-toolchain.toml` используют Rust 1.100.0. Локальные HTTP/SSE-тесты не используют токен сервиса. CI проверяет Rust, зависимости и исходники, собирает Linux amd64, проверяет `/health` и `/metrics` и сканирует образ. Из ветки `test/cheburcheck-api` проверенный образ публикуется под `testing-api` и полным SHA коммита. Дальнейшие шаги для стабильной публикации описаны в [заметках к выпуску](CHANGELOG.md).

Лицензия BSD-3-Clause. Уведомления для оригинального Cheburcheck и экспортера включены в образ. [LICENSE](LICENSE) · [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
