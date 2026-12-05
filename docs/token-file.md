# Подключение токена через файл

Для файлового режима добавьте [compose.dynamic.yaml](../compose.dynamic.yaml) к основному Compose-файлу. Он подключает отдельный каталог `./secrets` только для чтения и передаёт экспортеру путь к токену. Используйте Docker Compose v2 с поддержкой [`!reset`](https://docs.docker.com/reference/compose-file/merge/#reset-value). Этот параметр убирает `CHEBURCHECK_API_TOKEN` из окружения контейнера, даже если значение есть в `.env`.

На Linux с обычным Docker импортируйте токен из защищённого файла. Для rootless Docker или user namespace подберите владельца файла и группу каталога по отображению UID/GID контейнера.

```sh
sudo install -d -m 0710 -o root -g 10001 ./secrets
sudo install -m 0400 -o 10001 -g 10001 /path/to/private-token-file ./secrets/cheburcheck_api_token
docker compose -f compose.yaml -f compose.dynamic.yaml up -d cheburcheck-exporter
```

Для другого каталога задайте `CHEBURCHECK_API_TOKEN_HOST_DIR`. Храните в нём только токен экспортера в обычном файле `cheburcheck_api_token`. Если каталог отсутствует, Docker создаст пустой. При отсутствии или ошибке чтения файла статические проверки продолжаются.

Внутри контейнера путь передаётся через `CHEBURCHECK_API_TOKEN_FILE`. После замены файла перезапустите контейнер. При миграции с ранней тестовой сборки замените `CHEBURCHECK_API_TOKEN_HOST_FILE` на переменную каталога и используйте указанное имя файла.
