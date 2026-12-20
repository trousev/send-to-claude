# send-to-claude

Скриншот → выделение области → промпт → запуск агента в терминале.
Маленькое быстрое приложение на чистом Rust (X11 overlay поверх Wayland/XWayland,
скриншот через XDG Desktop Portal).

**Статус:** фаза 1 — готова библиотека (`src/lib.rs`) и CLI-заглушка; GUI (X11
overlay + форма) будет добавлена следующим этапом. План — в [PLAN.md](PLAN.md).

## Сборка и тесты

```sh
cargo test
cargo build --release
```

Бинарник: `target/release/send-to-claude`.

## CLI (фаза 1)

```sh
send-to-claude --help
send-to-claude --version
send-to-claude --config /path/to/config.toml --print-config
send-to-claude --capture /tmp/shot.png        # снять экран через portal и сохранить PNG
send-to-claude --screenshot /tmp/shot.png     # загрузить и проверить PNG
send-to-claude --dry-run --project myproject --prompt "почини баг" --screenshot /tmp/shot.png
```

Без аргументов выводит сообщение, что GUI ещё не реализован.

## Конфигурация

`$XDG_CONFIG_HOME/send-to-claude/config.toml` (по умолчанию
`~/.config/send-to-claude/config.toml`). Файл создаётся/перезаписывается
приложением при сохранении; отсутствие файла = настройки по умолчанию.

```toml
# комментарии в начале строки
agent = claude --dangerously-skip-permissions
template = gnome-terminal --title $title --working-directory $worktree -- $agent -p $prompt
worktree = true
worktree_pattern = {repo}.worktrees/{branch}

[projects]
myproject = /home/trousev/src/myproject
```

Формат простой INI-подобный (не настоящий TOML), без зависимостей:
`key = value`, секция `[projects]` — `имя = путь`. Значения можно брать в
двойные кавычки. Неизвестные ключи при загрузке игнорируются, при сохранении
файл переписывается с известными настройками.

### Плейсхолдеры шаблона

`$name` или `${name}`. Все значения подставляются в одинарных кавычках
(shell-safe), кроме `$agent` — он вставляется как есть, чтобы можно было
передавать флаги. Неизвестные переменные (например `$HOME`) остаются как есть.

| Плейсхолдер | Значение |
|---|---|
| `$project` | имя проекта |
| `$folder` | папка репозитория |
| `$prompt` | итоговый промпт (с путём к скриншоту) |
| `$agent` | команда агента (без кавычек, должна быть не пустой) |
| `$worktree` | рабочая директория (worktree или папка проекта) |
| `$branch` | имя ветки |
| `$title` | заголовок окна |
| `$image` | путь к сохранённому скриншоту |

Если worktree включён, при запуске создаётся ветка (по умолчанию
`send-YYYYMMDD-HHMMSS`) и worktree по шаблону `worktree_pattern`
(`{repo}`, `{branch}`, `{project}`; относительный путь — от родителя
репозитория, `~` раскрывается в домашний каталог).

## Горячая клавиша

В GNOME: Настройки → Клавиатура → Пользовательские сочетания клавиш → добавить
команду с путём к `send-to-claude` и назначить свободное сочетание.
