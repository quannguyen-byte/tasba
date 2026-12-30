#![windows_subsystem = "windows"]

use std::process::ExitCode;

use pilune::shell::{self, Options};
use pilune_platform::{apps, artwork, hooks, install, machine, taskbar};

fn needs_guard(keep_taskbar: bool, guarded: bool) -> bool {
    !keep_taskbar && !guarded
}

fn main() -> ExitCode {
    #[cfg(feature = "measure")]
    pilune_ui::measure::startup("main");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == pilune_platform::focus::ARG) {
        return if pilune_platform::focus::helper(&args).is_some() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if args.first().is_some_and(|arg| arg == apps::SHORTCUT_ARG) {
        return if args.len() == 2 && apps::open_shortcut(args[1].as_ref()).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let has = |flag: &str| args.iter().any(|a| a == flag);
    // Tiến trình đo của thẻ Máy tính: phải rẽ trước khi dựng bất cứ thứ gì.
    if has("--probe") {
        return machine::probe();
    }
    // Tiến trình phụ giải mã bìa album động bằng IMFMediaEngine: phải rẽ sớm để không nạp giao diện.
    if has(artwork::WORKER_ARG) {
        return artwork::run_worker();
    }
    if has(taskbar::KEEP_ARG) {
        taskbar::keep_places();
        return ExitCode::SUCCESS;
    }
    // Claude Code, Codex hoặc Antigravity gọi để báo trạng thái.
    if let Some(at) = args.iter().position(|a| a == "--hook") {
        return hooks::relay(args.get(at + 1).map_or("", String::as_str));
    }
    if has("--uninstall") {
        return install::uninstall_cli(has("--silent"));
    }
    if has("--restore") {
        pilune_platform::procs::restore_quiet_windows();
        let done = taskbar::restore();
        // Sau khi thanh đã dừng, để nó không tắt lại banner.
        pilune_platform::banners::restore();
        return done;
    }
    if has("--bar") {
        if needs_guard(has("--keep-taskbar"), taskbar::has_guard()) {
            return taskbar::guard(&["--bar"]);
        }
        return shell::run(Options { take_over: !has("--keep-taskbar"), check: has("--check") });
    }
    taskbar::guard(&["--bar"])
}

#[cfg(test)]
mod regression {
    use super::*;
    #[test]
    fn direct_bar_requires_guard() {
        assert!(needs_guard(false, false));
        assert!(!needs_guard(true, false));
        assert!(!needs_guard(false, true));
    }
}
