## send-to-claude AppImage

### Установка и запуск

```sh
chmod +x send-to-claude-*-x86_64.AppImage
./send-to-claude-*-x86_64.AppImage --version
./send-to-claude-*-x86_64.AppImage
```

### Примечания

- Если система не умеет монтировать AppImage (нет FUSE / `libfuse2`), установите
  `libfuse2` (в новых Ubuntu — `libfuse2t64`) или запустите с
  `APPIMAGE_EXTRACT_AND_RUN=1 ./send-to-claude-*.AppImage`.
- Для AI-метаданных (DeepInfra) нужен системный `curl`. Остальные runtime-зависимости —
  стандартные `libc`/`libgcc`, системные шрифты и X11/XWayland.
- Рядом с AppImage публикуется `SHA256SUMS` (стандартный формат `sha256sum`).
  Проверить скачанный файл: `sha256sum -c SHA256SUMS` в папке с AppImage.
- Встроенное обновление работает только для AppImage-запуска (`$APPIMAGE`):
  проверяет `releases/latest/download/SHA256SUMS`, сверяет SHA-256 и magic
  AppImage type 2 и атомарно подменяет файл (новый образ — со следующего
  запуска). Политика обновлений в конфиге: `update_policy = off|notify|auto`
  (по умолчанию `auto`).
- Конфигурация хранится в `~/.config/send-to-claude/config.toml`.
- Сборка: Ubuntu 22.04 x86_64, свежий стабильный Rust; версия `1.0.<N>`
  считается по числу коммитов в `main`, релиз публикуется автоматически при
  пуше в `main` через GitHub Actions.
