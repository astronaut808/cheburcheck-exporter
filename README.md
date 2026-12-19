# cheburcheck-exporter

Независимый Prometheus-экспортер для мониторинга блокировок доменов и IP-адресов.

Автор оригинального Cheburcheck — [LowderPlay](https://github.com/LowderPlay). [Репозиторий проекта](https://github.com/LowderPlay/cheburcheck)

## Быстрый запуск

Для запуска нужны Linux и Docker Compose v2. Для выпусков новее v1.0.1 Docker автоматически выбирает образ для amd64 или arm64. До v1.0.1 включительно готовый образ доступен только для amd64. Статические проверки работают без токена.

```sh
cp config.example.yaml config.yaml
# Укажите свои цели в config.yaml перед запуском.
mkdir -p data
sudo chown 10001:10001 data
docker compose up -d
```

Метрики доступны на `http://localhost:10056/metrics`.

Для динамики заполните `CHEBURCHECK_API_TOKEN` в `.env` по образцу `.env.example` и запустите тот же Compose. [Где получить токен](docs/dynamic-checks.md)

## Документация

- [Установка и статические проверки](docs/installation.md)
- [Динамические проверки, получение и подключение API-токена](docs/dynamic-checks.md)
- [Метрики Prometheus](docs/prometheus.md)
- [Обновление и откат](docs/upgrading.md)
- [Разработка и выпуск](docs/development.md)

[Заметки к выпуску](CHANGELOG.md) · [Как помочь проекту](CONTRIBUTING.md) · [Сообщить об уязвимости](SECURITY.md) · [Лицензия BSD-3-Clause](LICENSE) · [Уведомления о стороннем ПО](THIRD_PARTY_NOTICES.md)
