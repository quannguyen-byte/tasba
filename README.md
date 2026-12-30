# Tasba

> [!IMPORTANT]
> **This is an unofficial, modified version of [Pilune](https://github.com/JunnDung/pilune) by JunnDung.** It is based on Pilune 0.1.6 and was modified in December 2026. It is not made, reviewed or supported by the Pilune author: please do not report problems with this version there. To get the original app, go to [JunnDung/pilune](https://github.com/JunnDung/pilune). Licensed under [GPL-3.0-or-later](LICENSE), like the original.

Changes from Pilune 0.1.6:

- **Clipboard (Win+V):** keeps up to 384 MB of images instead of 32 MB; pinned items can be reordered by dragging or with Alt+Up/Down.
- **Notifications:** Windows' own banners are also turned off when the taskbar takeover only succeeds on a retry.
- **Messages on the pill:** clicking or hovering the pill always opens the panel, even while a message shows. Click the message's icon to open the message itself. Calls, reminders and alarms still wait for an answer.
- **Scrolling capture:** join a scrolling region into one long image. The stitching code is from [Snow Shot](https://github.com/mg-chao/snow-shot), see [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
- **Alarms:** tasks with a time in the Today card ring and flash when they are due.
- **Low battery:** optional flash above the bar for headphones, mice and keyboards at 10%, and battery readings for ATK N9 headsets.
- **Calendar:** clicking the time or date on the bar opens the month calendar.
- **Name:** the app, its program files and its data folder are called Tasba. On its first run it copies the settings and data of an installed Pilune and takes over starting with Windows; Pilune's own files stay as they are. It never updates itself from Pilune's releases.
- **VPN tile:** turns an already installed WireGuard tunnel service named `pilune-usa` on and off. No configuration or key is included. `tools/vpn/Cai-VPN-USA.cmd` sets that tunnel up from your own WireGuard `.conf` file (one admin prompt); `Go-VPN-USA.cmd` removes it.
- **Build:** can be compiled with the GNU/LLVM Windows toolchain (`x86_64-pc-windows-gnullvm`), see [BUILDING.md](BUILDING.md).

The README below is adapted from the original: only the name and links were changed. The film, pictures and measurements were made with Pilune by its author. The installer is on the [releases page](https://github.com/quannguyen-byte/tasba/releases/latest). It is not code-signed.

---

<div align="center">

<img src="docs/mockup/assets/pilune.svg" width="96" alt="">

# Tasba

**A fast, good-looking taskbar replacement for Windows 11.<br>Made for everyone, with extra tools if you code.**

[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-e09a78)](LICENSE)
![Windows 11](https://img.shields.io/badge/Windows-11-2b7de9)
![Rust](https://img.shields.io/badge/Rust-stable-b7410e)

[Pilune website](https://junndung.github.io/pilune/) · [Install](#install) · [Features](#features) · [Contribute](CONTRIBUTING.md) · [Plugins](docs/plugins.md) · [Tiếng Việt](README.vi.md)

</div>

<a href="docs/media/pilune.mp4"><img src="docs/media/pilune.avif" width="100%" alt="A two-minute film of everything Tasba does: the pill, lyrics, replies, Start, Alt+Tab, Control Center, clipboard, screenshots, files, focus, task manager, cleanup, coding tools, 48 widgets, 29 plugins, themes and settings"></a>

<div align="center"><a href="docs/media/pilune.mp4">Watch the film with sound</a> (2:12)</div>

> [!NOTE]
> Tasba is young. It runs on the maintainer's PC but has seen few other machines. Expect rough edges, and please [report them](https://github.com/quannguyen-byte/tasba/issues/new/choose). One command brings the Windows taskbar back at any time.

## Why

The Windows taskbar shows which apps are open. Tasba also shows what you are doing: the song and its lyrics, the timer, the next meeting, the message you can answer without leaving your work. If you code, it also follows your agents, AI limits, Git and dev servers. Turn off whatever you do not need. It is native Rust drawing through Direct2D and Windows.UI.Composition. There is no Electron and no web view.

During everyday use on the development PC, the bar held **35 MB** of private memory shortly after starting and **45 to 47 MB** after an hour. One sampled minute took about **0.1 %** of a 16-thread CPU, and the average since startup was 0.27 %.

## Features

Every animation below is Tasba drawing its own interface. Almost everything can be turned off, moved or hidden in Settings, and features that need an account or a tool you do not have stay out of the way.

|  |  |
|---|---|
| **Every day** | [Bar](#bar) · [Pill](#pill) · [Music and lyrics](#music-and-lyrics) · [Notifications](#notifications) · [Start](#start) · [Alt+Tab and window layouts](#alttab-and-window-layouts) · [Control Center](#control-center) · [Clipboard](#clipboard) · [Screenshots and images](#screenshots-and-images) · [Files and downloads](#files-and-downloads) |
| **Time and plans** | [Focus and time](#focus-and-time) · [Calendar, mail and subscriptions](#calendar-mail-and-subscriptions) |
| **Looking after the PC** | [Task manager](#task-manager) · [Clean up](#clean-up) |
| **Make it yours** | [Themes and wallpaper](#themes-and-wallpaper) · [Settings](#settings) |
| **Extra tools if you code** | [Coding](#coding) · [Terminal](#terminal) · [Ask AI](#ask-ai) |
| **Widgets and plugins** | [All 48 widgets](#all-48-widgets) · [All 29 plugins](#all-29-plugins) |
| **Shortcuts, privacy and recovery** | [Shortcuts](#shortcuts) · [Privacy and recovery](#privacy-and-recovery) |

### Every day

#### Bar

<img src="docs/media/bar.webp" width="100%" alt="Window previews, the app menu, the system tray and the quick menu">

- Replaces the Windows taskbar on any edge, with a separate position for each display. On shared edges, pause on the last two pixels before crossing to reveal a hidden bar. Each display can show only its own apps.
- Floats away from the edge, or attaches to it with a notch like a MacBook. The pill can sit on the bar, stand apart, or move to the opposite edge.
- Pinned and open apps with their real icons. Magnify on hover, labels, one icon per window, a “not responding” mark, custom icons.
- Window previews on hover. Drag to reorder, or drop apps into named groups that open together.
- App menu: new window, run as administrator, open file location, pin, hide, uninstall, close all windows, force quit.
- Its own system tray, with icons you can hide, keep visible or walk through with the arrow keys.
- Shows which app is using the microphone or camera.
- Status icons for Wi-Fi, sound, battery and keyboard. Vietnamese typing apps such as UniKey, EVKey and OpenKey stay on the bar with their own icon.
- Auto-hide never, always, when a window is maximized or when one overlaps the bar. It can stay visible while music plays.
- In fullscreen apps the bar hides completely, or appears after touching the edge for 0.3 s without taking input from a game.
- Scroll over a playing app to change its volume, with Ctrl for brightness and Shift for 1 % steps.
- Double-click or middle-click empty space to show the desktop, open Task manager, mute, take a screenshot, open Start or hide the bar.
- Clock with 12 or 24 hours, seconds, weekday, lunar date, several date formats, on one line or two.
- Your own command buttons, with the open project folder as a variable.

#### Pill

<img src="docs/media/pill.webp" width="100%" alt="A message, volume, headphones, a download, an agent and a focus session on the pill">

<img src="docs/media/pages.webp" width="100%" alt="Opening the timer, file shelf, layouts, to-do and coding time from the panel">

- The center of the bar. It shows the clock, music, timers, downloads, agents waiting for you, volume changes and new notifications.
- Hover or click to open the panel. Scroll, drag, use the arrow keys or the dots to change pages.
- Build your own pages: add, rename and delete pages, drag tiles between them, choose from every widget and plugin.
- Drop a file on the pill to keep it on the shelf.
- Type “dentist at 15:00” to add an event, or anything else to add a task.

#### Music and lyrics

<img src="docs/media/lyrics.webp" width="100%" alt="Lyrics lighting up word by word over an animated cover">

<img src="docs/media/music.webp" width="100%" alt="Music in the main panel, with colors from the cover">

- Cover, title, progress and controls for any app that reports to Windows media controls, including browsers.
- Colors taken from the cover, and an animated waveform.
- Synced lyrics from LRCLIB that light up word by word, on the pill or as a full page. When a song has only line timing, word timing is estimated.
- Drag to scroll the lyrics, follow again, copy a line or the whole song.
- Optional animated covers from Apple Music, with three quality levels and a local cache.
- Playing music keeps the pill when a video starts elsewhere.

#### Notifications

<img src="docs/media/notifications.webp" width="100%" alt="Answering a message from the pill">

- Windows notifications arrive on the pill. The corner banner is hidden while Tasba runs, and restored when it stops.
- Open a notification to reply, choose an option or press the app's own buttons. Calls, alarms and reminders stay until you act.
- List of recent notifications, with dismiss, clear all, muted apps and a display time from 3 to 15 seconds. Press and hold one to pick several, then mark them read or delete them.
- Quiet mode, and a Messages widget for Zalo, Messenger, WhatsApp, Telegram and other chat apps, with the number of unread messages.

#### Start

<img src="docs/media/start.webp" width="100%" alt="Searching, calculating and adding an event from Start">

- Opens with the Windows key, ready to type. Searches apps, projects, files, Steam games, Windows settings, Tasba settings and widgets. Accents are optional.
- Home shows pinned apps, projects with their Git state and recent files. All apps can jump by letter.
- Details beside each result, with actions: run as administrator, open file location, pin, hide, uninstall, open in VS Code, T3 Code or the terminal.
- Typing also does things:
  - calculations
  - a timer or a focus session, by typing minutes
  - a local port, to open it in the browser
  - a calendar event or a task
  - `!g`, `!b`, `!ddg`, `!cc`, `!q`, `!k` or your own prefix to search the web
  - a question for the AI
- Sleep, restart and shut down, with a second press to confirm.

#### Alt+Tab and window layouts

<img src="docs/media/switcher.webp" width="100%" alt="Switching windows and filtering them by typing">

- Live previews in a panel at the top. Type to filter, press 1–9 to jump, Delete to close.
- A quick tap switches directly and never draws the panel. The delay is adjustable.
- Show windows from all displays or only the one under the pointer.
- Arrange windows in two columns, three columns, one large and two small, or a grid. Save positions under a name and restore them.

#### Control Center

<img src="docs/media/control.webp" width="100%" alt="Volume, Wi-Fi, Bluetooth, sound and displays">

- **Wi-Fi:** scan, join, disconnect, show or copy the password, signal, channel, speeds, IP and MAC addresses.
- **Bluetooth:** scan, pair with a code or PIN, connect, disconnect, forget.
- **Switches:** airplane mode, quiet, night light, dark mode.
- **Stay awake:** for an hour, until you turn it off, or until the coding agent finishes.
- **Displays:** duplicate, extend or one screen only. Brightness per display, including external monitors that support it. A new refresh rate reverts by itself if you do not keep it.
- **Sound:** output device, volume per app, microphone mute and sensitivity.
- **Power:** saver, balanced, performance, and every Windows power plan.
- **Batteries** of the PC and of connected mice, keyboards, headphones and controllers.
- Screenshot, clipboard, settings, lock, sleep and shut down.

#### Clipboard

<img src="docs/media/clipboard.webp" width="100%" alt="Searching, filtering, previewing and formatting copied items">

- Win+V opens the last 30 items: text, code, commands, links, colors, images and files.
- Search, filter by type, preview with Space, paste with 1–9. Up to 50 pinned text items are stored encrypted.
- Fix text before pasting: format or minify JSON, Base64, URL encoding, trim, change case, sort lines, remove duplicates.

#### Screenshots and images

<img src="docs/media/screenshots.webp" width="100%" alt="Selecting an area and drawing on it">

- Print Screen, a shortcut of your own, or a button. Drag an area, click a window or take the full screen.
- Arrow, rectangle, pen, text, numbers, mosaic and highlighter, with undo and redo.
- Scrolling capture: pick a region, scroll, and Tasba joins it into one long image. Switch between normal and scrolling with Tab or the switch at the top of the screen. The shortcut setting takes two, such as `Win+S, Win+Alt+S`.
- Get text from the image with Windows OCR. Name the file from its content, if you turn that on.
- History of the last 20. Resize or convert to JPEG or PNG, without GPS metadata.

#### Files and downloads

<img src="docs/media/files.webp" width="100%" alt="Sorting the Downloads folder and following downloads">

- **File shelf:** drop files on the pill and drag them out later, one or several at once. Press Space to preview pictures, text, PDF and video. Only paths are kept, and a file you rename or move is still found.
- **Sort files:** rules by type, name, age, size and the site a file came from. Presets by type or month. Preview before moving, watch a folder, undo, and recover if a run was interrupted.
- **Downloads:** several connections per file, pause and resume. Magnet and torrent links go to hyperdownload when it is running. Browser downloads show on the pill.

### Time and plans

#### Focus and time

<img src="docs/media/focus.webp" width="100%" alt="Starting a focus session">

- Focus for 15, 25, 50 or any number of minutes, linked to a task. Optional breaks of 5 minutes, or 15 after four sessions.
- Minimizes the apps and websites you list while a session runs. Five-minute exceptions from the pill. Seven-day chart.
- Timer, stopwatch with laps, countdown to a date, world clock, eye break reminders, screen time, and how much of the day, month and year is gone.
- **Teleprompter:** a script under the webcam, with speed control, optional pause when you stop speaking, and hiding from screen sharing.

#### Calendar, mail and subscriptions

<img src="docs/media/planning.webp" width="100%" alt="Calendar, mail, subscriptions, to-do and notes">

- **Calendar** from Google, Outlook or any ICS link, with lunar dates. Two reminders and a Join button for online meetings.
- **Mail:** unread count, senders and subjects from several accounts. App passwords and automatic IMAP discovery. Google and Microsoft browser sign-in needs an [app registration](docs/mail-sign-in.md).
- **Subscriptions:** renewals and trials with reminders, and totals per month and year for each currency.

### Looking after the PC

#### Task manager

<img src="docs/media/taskmgr.webp" width="100%" alt="Processes, performance, history, connections and startup">

- Opens with Ctrl+Shift+Esc in place of the Windows one, if you want.
- **Processes:** grouped, as a tree or flat. Search by name, PID, path or `:port`. Signature, command line, parent, threads, open ports, priority and efficiency mode. Ends one process, several or a whole tree, and refuses to end the ones Windows needs.
- Warns when a process keeps opening handles.
- **Performance:** CPU with performance and efficiency cores, memory, disks, network and GPU.
- **History:** up to 30 days, with sleep and shutdown marked. Click a point to see the top five apps.
- **Connections:** TCP and UDP, with the process behind each one.
- **Startup:** enable, disable and remove entries, and clear the ones whose file is gone.

#### Clean up

<img src="docs/media/cleanup.webp" width="100%" alt="Scanning, choosing and cleaning">

- Scans temporary files, thumbnails, shader caches, crash reports, browser and app caches, the recycle bin and old Windows updates.
- Finds npm, pnpm, Yarn, Bun, pip, uv, Cargo, Go and Gradle caches, and build folders of projects you have not touched for a while.
- Says for each group whether it is safe, has to be downloaded again or is gone for good. Nothing is deleted before you press twice.
- **Free up RAM:** choose the areas, or do it automatically above 90 %. Automatic runs skip the areas that can cause lag.

### Make it yours

#### Themes and wallpaper

<img src="docs/media/themes.webp" width="100%" alt="Colors following the wallpaper, then five themes">

- Colors from your wallpaper, 16 built-in themes, or 1,276 more in the gallery, including Catppuccin, Nord, Dracula and Tokyo Night.
- When Wallpaper Engine is your desktop, Tasba takes colors and the wallpaper preview from its active wallpaper on each screen.
- Choose dark, light or follow Windows. Pair it with wallpaper, vivid wallpaper, frosted glass, liquid glass or a solid background. Your own accent and background colors, with contrast fixed for you.
- Adjust corners, outline, shadow, edge gap, bar height, icon size, text size and weight, and animation style and speed.
- Search Settings for **Icon spacing** to adjust the gap between apps from 6 to 18 px (default 9 px). The bar updates as you drag. With 16 px icons, the minimum gap is 12 px to keep each button at least 28 px wide.
- Save themes, or share one as a short `pilune-1:` code.
- Wallpaper per display, from public-domain paintings of the Cleveland Museum of Art, Wallhaven, or your own folder.

#### Settings

<img src="docs/media/settings.webp" width="100%" alt="Moving through Settings and searching for “hide bar”">

- An overview with a small picture of your screen: click a part to change it. The search understands phrases such as “hide bar”.
- Changed settings are marked. Reset one page and undo it, or reset everything with a backup.
- Export and import a `.pilune` file, without addresses, private paths or secrets.
- New versions download in the background and install the next time Tasba opens. Turn this off in Settings → System → Updates and about.
- English and Vietnamese.

### Extra tools if you code

#### Coding

<img src="docs/media/coding.webp" width="100%" alt="Git, GitHub, AI usage, the PC and dev ports from the bar">

<img src="docs/media/agents.webp" width="100%" alt="An agent asking for approval, then finishing">

- **Agents:** the coding agents running in T3 Code, and which one waits for approval or an answer. Tasba tells you when one finishes and opens its thread.
- **AI usage:** 5-hour and weekly limits of Claude, Codex, Antigravity and, if you turn them on, Cursor and Command Code, several accounts each, with the reset time and whether the rest will last at your current pace.
- **Projects:** branch, uncommitted files and unpushed commits. Open in VS Code, T3 Code or the terminal.
- **GitHub:** pull requests, review requests, checks and your contribution graph, through the `gh` you already signed in to.
- **Dev ports and Docker:** what listens on which port. Open it, stop it, start and stop containers.
- **Servers:** checks your URLs every minute, with response times.
- **Coding time** per editor and day.
- **Tools:** JSON, Base64, URL encoding, hashes, UUID, Unix time, number bases, text and JWT.
- **Color picker:** HEX, RGB, HSL, OKLCH and contrast, from anywhere on screen.

#### Terminal

<img src="docs/media/terminal.webp" width="100%" alt="Running commands in the drop-down terminal">

- Win+` drops a terminal down from the bar. The session keeps running while hidden.
- Tabs for PowerShell, Command Prompt, Git Bash and WSL. Ctrl+Shift+A opens an administrator tab.
- Tabs show whether a command is running, waiting or done.
- Asks before pasting several lines. Shell, height and font size are adjustable.

#### Ask AI

<img src="docs/media/chat.webp" width="100%" alt="Asking a question and reading the answer">

- Alt+C opens a chat that uses Claude Code, Codex or an API key of your own. Each tool remembers its own model.
- Claude Code can read files, use the web, edit files, run commands or call your MCP servers. All of this stays off until you turn it on.
- Shows Markdown, code and math. Chats stay in memory and disappear when Tasba exits.

### Widgets and plugins

#### All 48 widgets

<img src="docs/media/widgets-time.webp" width="100%" alt="Time and weather widgets">

<img src="docs/media/widgets-work.webp" width="100%" alt="Work and online widgets">

<img src="docs/media/widgets-pc.webp" width="100%" alt="PC widgets">

<img src="docs/media/widgets-code.webp" width="100%" alt="Code widgets">

Widgets go on the bar, in the pill, or both. The four marked * live only in the pill.

| Group | Widgets |
|---|---|
| Code | Projects, AI usage, GitHub, Dev ports, Servers, Coding time, Tools, Color picker, Agents* |
| PC | PC, Network, Latency, Clean up PC, Drives, Recycle bin, Battery, Device batteries, Uptime, Screen time, Shortcuts |
| Time | Subscriptions, Calendar, World clock, Timer, Focus timer, Stopwatch, Countdown, Eye breaks, Time progress |
| Weather | Weather, Air quality, Sun, Moon |
| Work | Wallpaper, Apps, To-do, Teleprompter, Notes, Clipboard, File shelf, Sort files, Screenshots, Downloads, Unit converter, Daily quote, Now playing*, Notifications*, Layouts* |
| Online | Exchange rates, News, Mail, Messages |

#### All 29 plugins

<img src="docs/media/plugins.webp" width="100%" alt="Every bundled plugin">

| Kind | Plugins |
|---|---|
| Payments and sales | Stripe, Paddle, Lemon Squeezy, Gumroad, Polar, Dodo Payments, Shopify |
| Websites and traffic | Google Analytics, Search Console, Plausible, DataFast, Dub |
| Building and running software | Vercel, Supabase, Sentry, Linear, Resend, Service status |
| Packages | npm, crates.io, PyPI |
| AI balance | OpenRouter, DeepSeek |
| Audience | YouTube, X, Instagram |
| Markets and practice | Stocks, Crypto, LeetCode |

Services that support it offer browser sign-in or reuse the official command-line tool you are already signed in to. Others take a key, which is checked before it is saved. [Setup for each plugin, and how to write your own](docs/plugins.md) with one TOML file.

### Shortcuts, privacy and recovery

#### Shortcuts

| Keys | Action |
|---|---|
| Win | Start |
| Win+S, Win+Q | Search |
| Win+A | Control Center |
| Win+N | Notifications |
| Win+V | Clipboard |
| Win+B | System tray |
| Win+X | Quick menu |
| Win+1…9 | Open or switch to an app. Add Shift for a new window |
| Win+` | Terminal |
| Alt+Tab | Switch windows |
| Alt+C | Ask AI |
| Ctrl+Shift+Esc | Task manager |
| Print Screen | Screenshot |
| Volume keys | Volume on the pill |

Each one can be given back to Windows in Settings → Start, windows and keys → Keyboard shortcuts. The Windows key alone can be blocked in fullscreen games.

#### Privacy and recovery

- No telemetry and no Tasba account. Settings → System → Privacy and data lists every address your current setup contacts. Details in [PRIVACY.md](PRIVACY.md).
- Keys and passwords live in Windows Credential Manager.
- Administrator rights are optional. One helper, approved once, handles shortcuts in elevated apps and deeper RAM cleanup. Details in [SECURITY.md](SECURITY.md).
- A second process watches the bar. If the bar stops unexpectedly, the Windows taskbar comes back and Tasba restarts.
- `tasba.exe --restore` brings the Windows taskbar back at any time.

### About these images

Tasba's own renderer drew every panel here, and a [test](crates/app/tests/readme/mod.rs) runs the real app code to reach them. A script then joined those frames into animations and added the desktop, the pointer, the key hints and the transitions, so these are not screen recordings. The film at the top is made the same way, and its music was written in code for this project. The pictures inside window previews are illustrations. Weather, air quality, sun times, exchange rates, news, npm, crates.io, PyPI, crypto and service status show real public data from late December 2026, with London as the location. Everything that would be personal is sample data: notifications, mail, projects, processes, networks and business figures.

The songs are real: *Blinding Lights* by The Weeknd and *Kill Bill* by SZA, with covers from the iTunes catalog. The covers belong to their owners and are shown only as an example of the player. Lyrics come from LRCLIB. They are under copyright, so every line except the current one is blurred here. The app shows them all. The moving cover is the one Apple Music provides for the album.

## Install

Tasba officially supports Windows 11 (x64). Download `Tasba-Setup.exe` from the [releases page](https://github.com/quannguyen-byte/tasba/releases/latest), or [build it](#build-from-source) and run `tools\package.ps1`. It is not code-signed, so Windows may show a warning. It installs for the current user without administrator rights, starts with Windows as soon as you sign in, and keeps itself up to date from GitHub Releases. The installer is not code-signed yet, so SmartScreen may warn about an unknown publisher. Compare the SHA-256 on the release page first.

**Windows 10 22H2 (x64, build 19045) compatibility is experimental.** Tasba uses a solid background for frosted glass and opens Windows Settings for Focus assist and Night light. Search omits several Windows 11 settings pages. The installer, system tray and taskbar restoration still need testing on Windows 10.

**To get the Windows taskbar back**, run this in PowerShell, or uninstall Tasba in Windows Settings → Apps:

```powershell
& "$env:LOCALAPPDATA\Programs\Tasba\tasba.exe" --restore
```

Tasba sends no telemetry. [PRIVACY.md](PRIVACY.md) lists every connection a feature can make, and [SECURITY.md](SECURITY.md) explains the optional administrator helper.

## Build from source

Install stable Rust (MSVC), Visual Studio Build Tools with *Desktop development with C++*, and the Windows SDK. Then:

```powershell
git clone https://github.com/quannguyen-byte/tasba
cd tasba
cargo build --locked --release -p pilune -p pilune-clean
.\target\release\tasba.exe            # start
.\target\release\tasba.exe --restore  # stop and bring the taskbar back
```

`.\tools\package.ps1` builds the installer.

## Contributing

Bug reports from other PCs help most right now, especially with unusual monitors, scaling, laptops or Windows builds. If you want to write code, pick a [good first issue](https://github.com/quannguyen-byte/tasba/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22), read [CONTRIBUTING.md](CONTRIBUTING.md) and see [how Tasba fits together](docs/architecture.md). Issues and pull requests are welcome in English or Vietnamese.

### Roadmap

- Testing on more PCs, displays and Windows builds
- A code-signed installer
- Live wallpapers
- Lower memory and CPU use, release after release

Open work is in the [issues](https://github.com/quannguyen-byte/tasba/issues). What has changed is in the [changelog](CHANGELOG.md).

## License and credits

Tasba is [GPL-3.0-or-later](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.md) and [artwork credits](docs/mockup/assets/LICENSES.md). The painting is Thomas Cole's *View of Schroon Mountain* (1838), Cleveland Museum of Art, CC0. Product names and logos belong to their owners. They identify integrations and imply no affiliation or endorsement.
