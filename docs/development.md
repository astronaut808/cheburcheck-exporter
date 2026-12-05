# Разработка и выпуск

## Локальные проверки

Docker builder, CI и `rust-toolchain.toml` используют Rust 1.100.0. HTTP/SSE-тесты используют локальный сервер и тестовые данные.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
```

## CI и публикация

CI проверяет Rust, зависимости и исходники, собирает Linux amd64, проверяет `/health` и `/metrics` и сканирует образ. Из ветки `test/cheburcheck-api` проверенный образ публикуется под `testing-api` и полным SHA коммита.

Для стабильного выпуска обновите версию в `Cargo.toml` и `Cargo.lock`, добавьте раздел `## vX.Y.Z` в [changelog](../CHANGELOG.md) и влейте PR в `master`. После успешного CI на `master` отправьте подписанный тег на этом коммите.

```sh
git tag -s v1.0.0 -m v1.0.0
git push origin v1.0.0
```

По тегу Actions повторяет проверки, публикует проверенный образ в GHCR под `v1.0.0` и полным SHA коммита, обновляет `latest` для старшей опубликованной версии и создаёт GitHub Release из changelog. Отправляйте по одному тегу за раз.

Репозиторий и пакет GHCR открываются отдельно. При открытии пакета становятся доступны и его предыдущие версии. После открытия проверьте скачивание версии без входа в GHCR. [Видимость пакетов GitHub](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility)

## Лицензия

Лицензия экспортера — BSD-3-Clause. Образ содержит уведомления экспортера, оригинального Cheburcheck, GCC, стандартной библиотеки Rust и зависимостей сборки. [LICENSE](../LICENSE) · [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)
