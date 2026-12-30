# Changelog

## 0.1.6 (2026-12-30)

- Choose light or dark colors, or follow Windows. Liquid glass adds a softly lit rim and a lighter blur. Transparent bars adjust text and status marks to the wallpaper.
- Ask AI can connect Claude Code to an optional profile of HTTPS MCP servers. Header values stay in Windows Credential Manager.
- Icons on a see-through bar are drawn as they are, without the hard black edge. Text and glyphs get a soft shadow so they stay readable.
- The light under the pointer fades from one button to the next, and every button of Control Center lights up and gives way when pressed.
- Buttons on the bar, pill, tiles, Start, calendar, notifications, mail, shelf, menus, Alt+Tab and Settings now respond more consistently to hovering and pressing.
- The popup that Zalo draws for a new message no longer counts as a second window, so one click on the icon opens Zalo. The pill now says that a message arrived.
- A widget dragged from the right of the pill to the left can be dropped back right next to the pill, no longer only near the corner of the screen.
- Widgets on the bar can be locked in place, so a stray drag does not move or remove them. Right-click a widget to lock or unlock.
- The icon of an app that you open and close right away stops bouncing sooner.
- After the pill or Start closes, the area where it was reacts to the mouse again.
- Chromium browser windows and pins can show their profile picture and name. Turn this off in Settings → Apps on the bar.
- Place the bar on any screen edge, choose a different edge per display, and align apps at the start, center or end. Side bars remember their width and keep the pill horizontal.
- Claude Code can read files, use the web, edit files or run commands in Ask AI. Each tool group starts off. Closing the chat stops an answer that may edit files, run commands or use MCP servers.
- Ask AI remembers a separate model for Claude Code and Codex. Leave it blank to use the tool default.

## 0.1.5 (2026-12-29)

- Connecting a game controller while the device battery widget is on no longer makes Pilune fill the memory.
- Settings are arranged by where things are on the screen: Overview, then groups such as the bar, the pill, Start and the system. Every group has short sub-pages, a small picture shows which part of the screen a page changes, and related pages link to each other.
- Press Space or F3 on a file in Start or the shelf to preview it: pictures, text, the first page of a PDF, and video without sound.
- Select several files on the shelf with Ctrl or Shift and drag them out together.
- The shelf follows a file that is renamed or moved to another folder. Files on USB drives are not followed, so the drive can still be ejected.
- Win+Space and Ctrl+Space always reach Windows, so switching the input language works while a panel is open.
- Language is a drop-down list on Overview and in Settings > System > Language.
- Store apps that Windows has suspended stay on the bar and in Alt+Tab.
- The right-click menu of an app shows the tasks from its Windows Jump List, such as New window.
- The pill and the notch take the color of the cover while music plays. Ordinary videos keep the normal color.
- Music played in a browser can show a sharp square cover, and lyrics follow playback more closely.
- The Windows taskbar of a second display no longer stays visible now and then after Windows shows it again.
- The icon spacing slider shows the gap you really get with small icons.
- Experimental support for Windows 10 22H2, with solid backgrounds instead of glass. It has not been tested on a real Windows 10 PC yet.
- Pilune keeps following window changes after the mouse stops moving.
- The Messages widget shows one icon per chat app with a red mark and its own count, and the icon of an app on the bar gets the same mark. Switching windows leaves unread messages intact.
- Battery levels of connected devices show right after Pilune starts, no longer ten seconds later.

## 0.1.4 (2026-12-29)

- Pilune now hides the Windows taskbar on every display even when another app holds the screen edge, and retries after a slow login or update.
- Overview now offers to hide the Windows taskbar when it is visible.
- Alt+Tab has three styles, previews, icons or a list, with size, dimming, titles and key hints in Settings > Shortcuts.
- Alt+Tab previews adapt to the screen, unselected windows stay clear, and each window has one title line.
- Adjust the bar background opacity for every material, down to a fully transparent bar.
- Set app icon spacing from 6 to 18 px in Settings > Bar.
- Drag apps between More apps and the bar, and reorder icons with a quick drop.
- Shortcuts in elevated apps respond to quick second presses and no longer repeat or type into a panel when held. If you use the administrator helper, turn it off and on once to update it.
- Turning off or uninstalling the administrator helper keeps its shared file for other users.
- The digits of the PC cluster no longer overlap when a value crosses 10%.
- The PC cluster can show how busy the disk is, next to CPU, GPU and RAM.
- Colors and the wallpaper button follow Wallpaper Engine when it draws your desktop.
- Downloads and moving files to another drive work again in builds made with Rust 1.96.
- Press and hold a notification, or choose Select, to pick several and mark them read or delete them. It works on the Notifications page and in the Messages card, which also got Read all.
- The Messages widget counts unread messages only.
- Startup apps whose shortcut or Store package cannot be read are no longer called missing.
- Turning a volume knob handled by keyboard software no longer shows the Windows volume bar next to the one from Pilune.
- Pilune is available in Turkish.
- App icons are sharp at 125% scaling, on high-DPI displays and in Alt+Tab.
- The Wi-Fi tile opens its page when Windows is connected but the state of the Wi-Fi switch cannot be read.
- AI usage can include Cursor and Command Code. Both are off until you turn them on in Settings > AI and GitHub, because Pilune then reads the sign-in file of that app.

## 0.1.3 (2026-12-28)

- The scrollbar of a long card, such as Messages, no longer runs over the text.
- Clicks in empty space around the bar and pill now reach the app underneath, including after the bar hides.
- New notifications expand the pill to two lines and leave an unread dot until you view them.
- Browser music now retries late artwork and uses a music note instead of a browser logo or the previous song’s cover.
- Arrange tiles keeps the last rows visible when a scrolled list gets shorter.
- Dragging a tile during rearrangement now picks up the tile under the pointer at mouse-down.
- The Outside pill scrollbar no longer covers the right edge of draggable tiles.
- Overview and About now show the current version, automatic update status, last check and update action.
- Update checks remember GitHub responses and rate-limit waits across restarts.
- A failed download no longer discards an earlier verified installer.
- Pilune now hides the Windows taskbar on secondary displays too when Windows places it at the top.
- Bar widgets appear only once, even when the right-hand list repeats the default apps widget.
- Widgets that switch sides no longer slide through the center pill.

## 0.1.2 (2026-12-28)

- The bar starts simple: Start, your apps and the status icons. Projects, PC usage, AI usage, GitHub and the wallpaper button are still in Settings > Bar > Widgets. If you never changed the old layout, you get the simple one too.
- The main panel starts with everyday tiles only. The coding ones are in Settings > Pill and notch.
- Clicking the input language on the bar switches it in every app, including Japanese and other input methods, and the label no longer lags one language behind.
- Moving the bar to the bottom gives the space at the top back even when something else still sits at the bottom, and space left behind by a bar that is gone is cleaned up.
- Settings opens on an Overview page: click a part of the miniature screen, or pick what you want to change, to go straight to its settings.
- Everything about the bar is on one page, split into Style and Widgets. Theme and text keeps only colors, text size, language and motion.
- Every settings page says in one line what it covers.

## 0.1.1 (2026-12-28)

- Settings has a Pill and notch page with the shape, position and hiding options first. Open it from the side list, by right-clicking the pill, by clicking the pill in the bar layout, or by searching for "notch".
- Bar position and language are no longer hidden under Advanced.
- Start shows the login name for accounts without a display name, and right-clicking the Windows button opens Pilune settings.
- The bar survives a moment without any display, such as locking a remote session.
- Startup apps on blocked or unreachable paths are no longer called missing, and missing air quality is no longer shown as good.
- Wi-Fi now explains blocked location access and links to Windows settings.
- Settings > About can copy system details and recent error codes for a bug report without sending anything.
- Game controllers show their battery: Xbox (four levels, or a percentage over Bluetooth), DualSense, DualShock 4, Switch Pro and Joy-Con.
- Device batteries can read standard HID reports and more Logitech peripherals, distinguish full from charging, and copy HID details for troubleshooting.
- The space of a bar or pill moved to the other edge is released again.
- The Sleep button works on PCs with Modern Standby, and the power buttons stay in place while asking to confirm.
- A bolt marks mice, keyboards and headphones that are charging.
- Vietnamese typing apps keep their own tray icon, and a newly installed one appears on the bar by itself.

## 0.1.0 (2026-12-28)

First version.

- Bar with app icons, window previews, its own system tray and 48 widgets, on every monitor. Drag items to reorder them, and right-click empty space for the quick menu.
- Pill with clock, music, timers, downloads, agents and the main panel. Scroll or drag between pages, and build your own.
- Windows notifications on the pill, with replies and app actions.
- Lyrics that light up word by word, and optional animated covers.
- Start with search, calculator and commands, Alt+Tab, window layouts and Control Center with Wi-Fi, Bluetooth, sound, displays and batteries.
- Clipboard history, screenshots with text recognition, a file shelf, file sorting and downloads.
- Focus sessions, calendar with meeting links, mail, subscriptions and a teleprompter.
- Task manager and cleanup tools.
- Coding agents, AI usage limits, dev ports, Docker, Git, GitHub, a drop-down terminal and AI chat.
- 29 plugins, 1,276 gallery themes and wallpapers for each display.
- English and Vietnamese.
- An installer that needs no administrator rights, updates from GitHub Releases checked by SHA-256, and an optional administrator helper.
