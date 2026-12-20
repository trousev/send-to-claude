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
- Конфигурация хранится в `~/.config/send-to-claude/config.toml`.
- Сборка: Ubuntu 22.04 x86_64, свежий стабильный Rust; версия `1.0.<N>`
  считается по числу коммитов в `main`, релиз публикуется автоматически при
  пуше в `main` через GitHub Actions.
