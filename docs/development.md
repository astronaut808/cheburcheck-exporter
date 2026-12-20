# Разработка и выпуск

## Локальные проверки

Используйте Rust из `rust-toolchain.toml`. CI проверяет, что ему соответствует версия Docker builder. HTTP/SSE-тесты используют локальный сервер и тестовые данные.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
```

Чтобы проверить workflow и контейнер, можно запустить `actionlint`, `shellcheck .github/scripts/*.sh`, `hadolint Dockerfile` и `docker compose config -q`.

## Сборка контейнера

На нативных Linux amd64 и arm64 с Docker BuildKit и `readelf` из binutils выполните

```sh
docker build -t cheburcheck-exporter:ci .
.github/scripts/docker-smoke.sh cheburcheck-exporter:ci "$(uname -m)"
```

Финальный образ на `scratch` запускает статический PIE от UID/GID 10001. TLS использует встроенные корни webpki. Для разрешения имён сервисов важны DNS и файлы `/etc/hosts` и `/etc/resolv.conf`, которые предоставляет Docker. Проверки доменов через Quad9 выполняет Hickory.

Rust 1.100.1 для ARM64 выбирает стартовые файлы без PIE. Скрипт `arm64-musl-linker.py` переключает драйвер и стартовые файлы на статический PIE только для этой цели. При изменении аргументов rustc сборка остановится. Если обновлённый Rust уже выпускает статический PIE сам, удалите адаптер после проверки обоих образов.

При обновлении Rust проверяйте версию и исправления встроенной musl в исходниках Rust для [ARM64](https://github.com/rust-lang/rust/blob/1.100.1/src/ci/docker/scripts/musl.sh) и [amd64](https://github.com/rust-lang/rust/blob/1.100.1/src/ci/docker/scripts/musl-toolchain.sh). Сейчас это musl 1.2.5 с патчами Rust. Обновляйте [MUSL-COPYRIGHT](../MUSL-COPYRIGHT) вместе с ней. В `scratch` нет базы системных пакетов, поэтому Trivy не проверяет встроенную libc. Для исправления уязвимости этой библиотеки потребуется пересборка с исправленным toolchain.

## CI и публикация

CI запускается для PR в `master`, на `master` и еженедельно. RustSec проверяет зависимости, Gitleaks — историю, Semgrep и Trivy — исходники. Actionlint, ShellCheck, Hadolint и zizmor проверяют workflow, скрипты и Dockerfile. На обеих архитектурах CI запускает тесты musl в release-профиле, проверяет ELF (PIE, RELRO, NOW, NX, отсутствие загрузчика и динамических зависимостей), смену адреса кода между запусками (ASLR), `--healthcheck`, `/health`, `/metrics` и сканирует образ Trivy. Публикация зависит от обеих проверок.

Dependabot раз в неделю группирует минорные и патч-обновления Cargo, GitHub Actions и Docker. Мажорные обновления приходят отдельно. Обычные обновления ждут семь дней, обновления безопасности идут отдельным потоком. Для обновления Rust приводите в соответствие `rust-toolchain.toml` и Docker builder в одном PR.

Для стабильного выпуска обновите версию в `Cargo.toml` и `Cargo.lock`, добавьте раздел `## vX.Y.Z` в [changelog](../CHANGELOG.md) и влейте PR в `master`. После успешного CI создайте подписанный тег на проверенном коммите. Подставьте номер выпуска вместо `X.Y.Z`.

```sh
git tag -s vX.Y.Z -m vX.Y.Z
git push origin vX.Y.Z
```

По тегу Actions передаёт два проверенных образа в задачу публикации через артефакты этого запуска. Задача загружает их в GHCR под тегами `<SHA>-amd64` и `<SHA>-arm64`, сверяет слои, архитектуры и ревизии и объединяет манифесты по digest. Версия и полный SHA указывают на один индекс. Только старшая опубликованная версия получает `latest`. GitHub Release содержит digest индекса для обеих платформ. Повторный запуск проверяет уже опубликованную версию и восстанавливает тег полного SHA и, для старшей версии, `latest`. Отправляйте по одному тегу за раз.

## Лицензия

Лицензия экспортера — BSD-3-Clause. Образ содержит уведомления экспортера, оригинального Cheburcheck, musl, стандартной библиотеки Rust и зависимостей сборки. [LICENSE](../LICENSE) · [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)
