# Разработка и выпуск

## Локальные проверки

Используйте Rust из `rust-toolchain.toml`. CI проверяет, что ему соответствует версия Docker builder. HTTP/SSE-тесты используют локальный сервер и тестовые данные.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
```

Чтобы проверить workflow и контейнер, можно запустить `actionlint`, `shellcheck .github/scripts/*.sh`, `hadolint Dockerfile` и `docker compose config -q`.

## CI и публикация

CI запускается для PR в `master`, на `master` и еженедельно. RustSec проверяет зависимости, Gitleaks — историю, Semgrep и Trivy — исходники. Actionlint, ShellCheck, Hadolint и zizmor проверяют workflow, скрипты и Dockerfile. CI собирает Linux amd64, проверяет `/health` и `/metrics` и сканирует образ Trivy. Из ветки `test/cheburcheck-api` проверенный образ публикуется под `testing-api` и полным SHA коммита.

Dependabot раз в неделю группирует минорные и патч-обновления Cargo, GitHub Actions и Docker. Мажорные обновления приходят отдельно. Обычные обновления ждут семь дней, обновления безопасности идут отдельным потоком. Для обновления Rust приводите в соответствие `rust-toolchain.toml` и Docker builder в одном PR.

Для стабильного выпуска обновите версию в `Cargo.toml` и `Cargo.lock`, добавьте раздел `## vX.Y.Z` в [changelog](../CHANGELOG.md) и влейте PR в `master`. После успешного CI на `master` отправьте подписанный тег на этом коммите.

```sh
git tag -s v1.0.0 -m v1.0.0
git push origin v1.0.0
```

По тегу Actions повторяет проверки, публикует проверенный образ в GHCR под `v1.0.0` и полным SHA коммита, обновляет `latest` для старшей опубликованной версии и создаёт GitHub Release из changelog. Отправляйте по одному тегу за раз.

Репозиторий и пакет GHCR открываются отдельно. При открытии пакета становятся доступны и его предыдущие версии. После открытия проверьте скачивание версии без входа в GHCR. [Видимость пакетов GitHub](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility)

## Лицензия

Лицензия экспортера — BSD-3-Clause. Образ содержит уведомления экспортера, оригинального Cheburcheck, GCC, стандартной библиотеки Rust и зависимостей сборки. [LICENSE](../LICENSE) · [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)
