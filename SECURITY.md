# Security policy

Report suspected security issues privately through **Security → Advisories → Report a vulnerability** on the GitHub repository when private reporting is enabled. If that control is unavailable, ask a maintainer for a private channel without disclosing details. Maintainers can create a private draft GitHub Security Advisory. Please do not put details in public issues, pull requests or screenshots.

Include the affected commit, Windows build, how Tasba was installed, whether UAC or an optional task was involved, the observed impact and minimal reproduction steps using synthetic data. Redact account information, local paths, notification contents and credentials.

## Scope

The bar normally runs at user privilege. Review changes across the boundary between it and `tasba-clean.exe`, including the installer, file permissions, scheduled tasks, command arguments and named pipes.

- A single optional switch requests UAC consent to install a protected copy of `tasba-clean.exe` as `%ProgramFiles%\Pilune Helper\pilune-helper.exe`. Task Scheduler runs it through `Pilune Helper <SID>`. Other programs running as the same user can invoke the task and contact the named pipe. Treat their requests as untrusted.
- The scheduled helper only reports Tasba shortcuts, brings windows forward, requests closure of the user’s own windows and frees RAM. Force quit, privileged file deletion and startup changes require separate elevation.
- Treat data from plugins, command output, downloads, imported settings and other processes as untrusted. Review changes to key storage, OAuth sessions and the data sent to external services.

## Ask AI

Claude Code tools require the native executable. Tasba passes an explicit tool list, disables ordinary settings sources, requests strict MCP configuration and sends the conversation over stdin. It does not edit Claude settings or clean up project files. Tool permissions govern Claude’s built-in tools. They do not isolate a process. Commands can read, write and use the network regardless of other switches. Editing scripts can also change what runs later. Use only trusted folders and requests. A cancelled process cannot undo changes already made.

Settings file imports and portable exports clear the four tool grants, working folder and selected profile. MCP is opt-in and restricted to HTTPS. Server tools have their own capabilities independent of the built-in switches. Only trust servers you control or have reviewed. Claude receives header values in its environment and expands references in the profile. Tasba refuses to combine these credentials with command execution. Import never starts local servers or runs imported commands. Invalid profile stores block changes and selected-profile requests.

## Báo lỗi riêng

Dùng mục Security → Advisories của kho GitHub để báo riêng khi tính năng này được bật. Nếu chưa có nút báo lỗi, xin kênh riêng từ người duy trì. Không đăng chi tiết công khai. Ghi phiên bản, quyền đang dùng và cách tái hiện với dữ liệu giả. Phạm vi gồm trợ thủ quyền quản trị, tác vụ đã lên lịch, bộ cài, dữ liệu riêng và kết nối dịch vụ.
