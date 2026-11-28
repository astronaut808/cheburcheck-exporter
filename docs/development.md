# Разработка и выпуск

## Локальные проверки

Docker builder, CI и `rust-toolchain.toml` используют Rust 1.100.0. HTTP/SSE-тесты используют локальный сервер и тестовые данные.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
```

## CI и публикация

CI проверяет Rust, зависимости и исходники, собирает Linux amd64, проверяет `/health` и `/metrics` и сканирует образ. Из ветки `test/cheburcheck-api` проверенный образ публикуется под `testing-api` и полным SHA коммита. [Стабильная публикация](../CHANGELOG.md#стабильная-публикация)

## Лицензия

Лицензия BSD-3-Clause. Уведомления для оригинального Cheburcheck и экспортера включены в образ. [LICENSE](../LICENSE) · [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)
