# Метрики Prometheus

Prometheus читает последний снимок из `/metrics` и хранит историю. Запрос метрик не запускает проверку.

## Подключение

Если Prometheus запущен на другом хосте, подставьте доступный с него адрес экспортера.

```yaml
scrape_configs:
  - job_name: cheburcheck
    static_configs:
      - targets: ["exporter.example.com:10056"]
```

## Статические проверки

- `cheburcheck_database_update_success` и `cheburcheck_database_last_update_timestamp_seconds` показывают результат последнего обновления локальных баз и время последнего успеха. `cheburcheck_database_ipv4_addresses` содержит суммарный размер IPv4-списков RKN и CDN в адресах.
- `cheburcheck_target_check_success` показывает, удалась ли локальная проверка. `cheburcheck_target_blocked` и метрики RKN/CDN отражают совпадения по спискам. Метрики `*_info` показывают тип цели, IP, префиксы и доступные географические и сетевые данные.

## Динамические проверки

- `cheburcheck_dynamic_check_success` равна `0` при сбое, пропуске из-за лимита или до первого завершённого запроса. При сбое старый успешный снимок сохраняется. Давность его получения можно проверить запросом `time() - cheburcheck_dynamic_last_fetch_timestamp_seconds`. Время получения снимка измеряет экспортер. Время измерения на сканере API не сообщает.
- `cheburcheck_dynamic_probe_cached` равна `1` для кэшированного результата, `0` для нового и отсутствует, если API не прислал поле `cached`.
- `cheburcheck_dynamic_probe_verdict` сохраняет все признаки сканера, а `cheburcheck_dynamic_verdict_count` суммирует их по цели. В одном ответе `ok` может соседствовать с блокирующим вердиктом. Проверяйте конкретный признак, например `cheburcheck_dynamic_verdict_count{verdict="tspu_block"} > 0`. Динамический `cdn_block` и статическое совпадение со списком CDN измеряют разные вещи.
- `cheburcheck_api_credits` содержит баланс ключа на момент опроса, без меток цели. При сбое `cheburcheck_api_credits_fetch_success` становится `0`, а баланс и `cheburcheck_api_credits_last_fetch_timestamp_seconds` сохраняются до следующего успешного опроса. До первого успешного опроса баланс отсутствует.

## Проверка работоспособности

`/health` сообщает о работоспособности HTTP-сервера экспортера. Для контроля данных используйте метрики успешности и давности. Экспортер проверяет списки блокировок и интерпретирует ответы внешних сканеров. Для измерения доступности HTTP, TCP или ICMP нужен отдельный мониторинг.
