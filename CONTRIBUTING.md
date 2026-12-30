# Contributing to Tasba

Thank you for helping. English and Vietnamese are both fine for issues, comments and pull requests.

## Ways to help

- **Try it on your PC** and [report what breaks](https://github.com/quannguyen-byte/tasba/issues/new/choose). Unusual monitors, scaling, laptops and Windows builds are the least tested.
- **Pick a [good first issue](https://github.com/quannguyen-byte/tasba/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22).** Leave a comment so nobody does the same work twice.
- **[Write a plugin](docs/plugins.md).** One TOML file, no Rust needed.
- **[Translate](https://github.com/quannguyen-byte/tasba/issues?q=is%3Aissue+is%3Aopen+label%3Atranslation).** Bring Tasba and its README to your language.

For a large change, open an issue before writing the code. That saves you from building something that will not be merged.

## Set up

You need Windows 11, stable Rust (MSVC), Visual Studio Build Tools with *Desktop development with C++*, and the Windows SDK. The first build needs about 5 GB of free RAM. Use `-j 2` if it runs out.

```powershell
cargo test -p pilune-core                                     # quick, needs no desktop
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                                        # opens test windows
cargo deny --locked check licenses                            # after adding a dependency
```

Some tests use real windows, audio devices, temporary Registry entries or Credential Manager, so run the full suite when you are not using the PC. The [Windows job](.github/workflows/ci.yml) lists the tests that need real hardware.

Running `tasba.exe` hides the Windows taskbar. `tasba.exe --restore` brings it back.

## Add a language

From the repository root, generate a UTF-8 template in PowerShell.

```powershell
$env:PILUNE_TEMPLATE = "$PWD\template.tsv"
cargo test -p pilune-core --test translations
Remove-Item Env:PILUNE_TEMPLATE
```

Move the template to `crates/core/languages/<code>.tsv` using a lowercase language code such as `fr` or `pt-br`. Replace the first line with the language's native name. Each remaining line is an English key, one tab and your translation. Leave the second column empty for English fallback. Keep spaces, escapes (`\n`, `\t`, `\\`) and placeholders intact. To reorder `{} {:.1}` use `{1:.1} {0}`. A suffix such as `[verb]` in the key gives context and stays out of the translation.

Run `cargo test -p pilune-core --test translations` again, then submit just the TSV. The next build embeds it and adds its name to Settings.

## Find your way

[docs/architecture.md](docs/architecture.md) explains the crates, the path of one click and the naming rules.

## README images

A test draws every panel, and a script arranges the frames into `docs/media`. The script needs Node.js 22 and Chrome or Edge. The test needs a network connection for the public data. Add names such as `start` or `widgets-pc` to either script to redo only those.

```powershell
$env:PILUNE_SCENES = "$env:TEMP\pilune-images"
cargo test -p pilune --test scenes -- --ignored readme
node tools/readme-stills.mjs $env:PILUNE_SCENES --cover    # split the animated cover into frames
cargo test -p pilune --test scenes -- --ignored readme::pictures::motion
node tools/readme-stills.mjs $env:PILUNE_SCENES            # stills and lyrics
node tools/readme-film.mjs $env:PILUNE_SCENES           # animations, scripted in tools/readme-film-scenes.mjs
```

## Website

The [website](https://junndung.github.io/pilune/) takes its feature text from the README files. After changing them, build it into `dist/site`:

```powershell
npm install --prefix site
node site/build.mjs https://junndung.github.io/pilune/
```

## Conventions

- Keep one topic per pull request. Leave unrelated code alone.
- Add a test that fails without your change when behavior changes.
- `App::on` changes state and returns effects. Slow work belongs in a worker.
- Put a `// SAFETY:` comment directly above every `unsafe` block.
- Use English for file names, names in code and commit messages.
- Write both languages where text is shown to the user:

  ```rust
  use pilune_core::{t, tf};
  let title = t!("Đang tải", "Loading");
  let left = tf!("Còn {n} phút", "{n} min left");
  ```

  If you do not speak Vietnamese, write the English text twice and say so in the pull request.
- Use invented data in tests and screenshots. Never include real logs, names, tokens or notification text. The README images may show public service data such as weather or package downloads.
- When a feature is added, renamed or removed, update [README.md](README.md) and [README.vi.md](README.vi.md).
- For a release, raise `version` in `Cargo.toml`, tag it `vX.Y.Z` and attach `Tasba-Setup.exe` from `tools/package.ps1` under that exact name. Installed copies look for it.
- Add licence information for new assets. Logos are used only when their owner clearly allows it.

Contributions are licensed under [GPL-3.0-or-later](LICENSE). By taking part you agree to the [code of conduct](CODE_OF_CONDUCT.md).

## Tóm tắt tiếng Việt

Báo lỗi, viết plugin, dịch tài liệu hay sửa mã đều quý. Việc lớn thì mở issue trao đổi trước. Mỗi pull request một chủ đề, kèm bài thử khi đổi hành vi, chữ giao diện viết cả hai ngôn ngữ bằng `t!` và `tf!`, chỉ dùng dữ liệu giả, đổi tính năng thì sửa cả danh sách tính năng. Lệnh kiểm tra ở phần *Set up*, cấu trúc dự án ở [docs/architecture.md](docs/architecture.md).
