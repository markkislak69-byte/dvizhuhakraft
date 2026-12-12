# Движуха Kraft — лаунчер (Rust + Tauri v2)

Лаунчер Minecraft: весь код — Rust, интерфейс — статический HTML/CSS в `src-tauri/assets`.
JavaScript-приложения нет: страница загружается вебвью, а все экраны, обработчики кликов и
обновления DOM делает Rust через `eval` вебвью.

## Что умеет
- Вход через Discord (Supabase OAuth, PKCE) — полностью в Rust. После входа браузер
  возвращается на локальный адрес `http://127.0.0.1:53682/auth/callback`.
- Список релизных версий Minecraft, выбор версии и загрузчика в настройках.
- Скачивание client.jar, библиотек, asset-индекса и ресурсов (с проверкой SHA-1).
- Установка Java из манифестов Mojang (Java 8/16/17/21/25, Windows/macOS/Linux, ARM;
  на macOS ARM для н��вных версий используется x64-рантайм под Rosetta 2).
- Запуск игры с офлайн-UUID, лог игры и прогресс прямо в окне.
- Моды: перетаскивание `.jar` в окно, папка модов, удаление.
- Discord Rich Presence: в лобби — «В лобби лаунчера», после запуска — выбранный режим.
- Своя шапка окна, языки игры (ru_ru / en_us / как в игре).

## Структура
```
src-tauri/assets/         index.html, style.css — весь интерфейс
src-tauri/src/
  ui.rs                   мост Rust → страница (BOOTSTRAP, привязки, eval)
  ui_logic.rs             команды boot / ui_event — вся логика экранов
  auth.rs                 вход через Supabase (loopback-сервер, PKCE)
  presence.rs             Discord Rich Presence
  launcher.rs             пайплайн установки/запуска
  manifest.rs, version.rs, assets.rs, runtime.rs, launch/
```

Данные игры: `~/Library/Application Support/DvizhuhaCraft` (macOS), `%APPDATA%\DvizhuhaCraft` (Windows).

## Supabase
В Dashboard → Authentication → URL Configuration должно быть:
- Site URL: `http://127.0.0.1:53682/auth/callback`
- Redirect URLs: `http://127.0.0.1:53682/auth/callback`

## Сборка
```
npm install                                    # нужен только @tauri-apps/cli
npm run dev                                    # dev
npm run build:mac                              # .app + .dmg
npm run build -- --bundles nsis                # .exe (только Windows)
```
Без npm можно так: `cargo tauri dev` / `cargo tauri build --bundles dmg`.
