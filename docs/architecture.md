# How Tasba fits together

```mermaid
flowchart LR
  W[Windows: windows, tray, media, audio, network] --> P[platform]
  P -- Event --> S[shell queue]
  U[Clicks, keys, drags] -- Action --> S
  S -- Msg --> C["core: App::on"]
  C -- Effect --> S
  S -- Effect --> P
  C -- state --> V[app::view]
  V -- nodes --> UI[ui: layout, paint, composition]
```

| Crate | What it does | Start reading at |
|---|---|---|
| `core` | State, settings, search and widget logic. Never calls Windows. | `src/app.rs`, `src/msg.rs` |
| `platform` | Reads Windows, runs workers, talks to services, stores data. | `src/apps.rs`, `src/tray.rs` |
| `ui` | Node tree, layout, Direct2D painting, windows and animation. | `src/node.rs`, `src/win.rs` |
| `app` | Turns state into nodes and runs the event loop. | `src/view/`, `src/frames.rs`, `src/shell.rs` |
| `clean` | Small separate executable for work that needs administrator rights. | `src/main.rs` |
| `setup` | The installer. | `src/main.rs` |

## One click, end to end

1. `ui` finds the node under the pointer and returns the `Action` attached to it.
2. `shell` wraps it as `Msg::Do(monitor, action)` and calls `App::on(now, msg)`.
3. `App::on` changes state and returns a list of `Effect`s. It does no I/O.
4. `shell` draws the new state, then performs the effects. Slow work goes to a worker, which answers with an `Event`.

`core` is testable without a desktop because of step 3. Most behavior is covered by ordinary unit tests.

## Rules that keep it light

- Nothing polls while hidden. Sources run only while something on screen shows them.
- Unchanged data must not wake the UI. Compare before emitting an event.
- Give nodes stable keys, otherwise a refresh animates or flickers.
- Drop surfaces and caches when a panel closes.

## Names and comments

Files, code, configuration keys and commit messages use English. Many comments are still in Vietnamese; write new ones in English.
