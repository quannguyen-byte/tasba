//! Bảng hằng các trang Cài đặt (`ms-settings:`) và công cụ sẵn có của Windows 11.
//!
//! Địa chỉ mở luôn lấy từ bảng hằng [`PAGES`], không bao giờ lấy từ chữ người dùng gõ.

/// Khoá icon dùng chung cho mọi trang `ms-settings:` (icon thật của app Cài đặt trên máy).
pub const SETTINGS_ICON_KEY: &str = "win:settings";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Settings,
    Tool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowsPage {
    /// Mã duy nhất bắt đầu bằng `"win:"`, cũng là khoá icon cho công cụ.
    pub id: &'static str,
    pub kind: Kind,
    /// Tên tiếng Việt như Windows 11 tiếng Việt hiển thị.
    pub vi: &'static str,
    /// Tên tiếng Anh chính thức trên Windows 11.
    pub en: &'static str,
    /// Từ khoá bổ sung không dấu để tìm nhanh hơn.
    pub keywords: &'static str,
    /// Đích mở hằng số (`ms-settings:...`, `services.msc`, `control.exe`, ...).
    pub target: &'static str,
    /// Tham số hằng số nếu cần.
    pub args: Option<&'static str>,
    /// Tên file exe/msc/cpl lấy icon thật cho công cụ. `None` với trang `ms-settings:`.
    pub icon_source: Option<&'static str>,
}

impl WindowsPage {
    pub fn available_on(&self, build: Option<u32>) -> bool {
        let Some(build) = build else { return true };
        match self.id {
            "win:energy" => build >= 22624,
            "win:dynamic-lighting" => build >= 22621,
            "win:camera" | "win:network-advanced" | "win:visual-effects"
            | "win:sound-devices" | "win:disks-volumes" => build >= 22000,
            _ => true,
        }
    }

    pub fn name(&self) -> &'static str {
        crate::lang::label(self.vi, self.en)
    }

    pub fn alternate_name(&self) -> &'static str {
        crate::t!(self.en, self.vi)
    }

    pub const fn icon_key(&self) -> &'static str {
        match self.kind {
            Kind::Settings => SETTINGS_ICON_KEY,
            Kind::Tool => self.id,
        }
    }
}

const fn page(
    id: &'static str,
    vi: &'static str,
    en: &'static str,
    keywords: &'static str,
    target: &'static str,
) -> WindowsPage {
    WindowsPage {
        id,
        kind: Kind::Settings,
        vi,
        en,
        keywords,
        target,
        args: None,
        icon_source: None,
    }
}

const fn tool(
    id: &'static str,
    vi: &'static str,
    en: &'static str,
    keywords: &'static str,
    target: &'static str,
    args: Option<&'static str>,
    icon_source: &'static str,
) -> WindowsPage {
    WindowsPage {
        id,
        kind: Kind::Tool,
        vi,
        en,
        keywords,
        target,
        args,
        icon_source: Some(icon_source),
    }
}

/// 72 trang Cài đặt Windows 11 (`ms-settings:` theo tài liệu Microsoft) và 25 công cụ Windows.
pub static PAGES: &[WindowsPage] = &[
    // ---- Hệ thống (System) ----
    page("win:display", "Màn hình", "Display", "do sang phan giai hz ti le scale", "ms-settings:display"),
    page("win:nightlight", "Ánh sáng ban đêm", "Night light", "anh sang xanh blue light loc mau", "ms-settings:nightlight"),
    page("win:graphics", "Cài đặt đồ họa", "Graphics settings", "gpu card man hinh do hoa", "ms-settings:display-advancedgraphics"),
    page("win:sound", "Âm thanh", "Sound", "loa audio micro dau ra dau vao", "ms-settings:sound"),
    page("win:volume-mixer", "Bộ trộn âm lượng", "Volume mixer", "mixer ung dung loa", "ms-settings:apps-volume"),
    page("win:sound-devices", "Thiết bị âm thanh", "All sound devices", "loa micro tai nghe audio", "ms-settings:sound-devices"),
    page("win:notifications", "Thông báo", "Notifications", "khong lam phien banner", "ms-settings:notifications"),
    page("win:focus", "Hỗ trợ tập trung", "Focus", "khong lam phien focus assist", "ms-settings:quiethours"),
    page("win:power", "Nguồn và pin", "Power & battery", "ngu sleep tat man hinh", "ms-settings:powersleep"),
    page("win:battery-saver", "Tiết kiệm pin", "Battery saver", "pin tiet kiem", "ms-settings:batterysaver"),
    page("win:energy", "Đề xuất tiết kiệm năng lượng", "Energy recommendations", "nang luong pin dien", "ms-settings:energyrecommendations"),
    page("win:storage", "Bộ nhớ lưu trữ", "Storage", "o cung dung luong don rac", "ms-settings:storagesense"),
    page("win:storage-sense", "Cảm biến lưu trữ", "Storage Sense", "tu dong don rac", "ms-settings:storagepolicies"),
    page("win:disks-volumes", "Ổ đĩa và phân vùng", "Disks & volumes", "o cung partition", "ms-settings:disksandvolumes"),
    page("win:multitasking", "Đa nhiệm", "Multitasking", "snap chia cua so alt tab", "ms-settings:multitasking"),
    page("win:activation", "Kích hoạt Windows", "Activation", "ban quyen license key", "ms-settings:activation"),
    page("win:troubleshoot", "Khắc phục sự cố", "Troubleshoot", "sua loi chan doan", "ms-settings:troubleshoot"),
    page("win:recovery", "Khôi phục", "Recovery", "reset cai lai may", "ms-settings:recovery"),
    page("win:project", "Trình chiếu lên PC này", "Projecting to this PC", "chieu man hinh miracast", "ms-settings:project"),
    page("win:rdp", "Máy tính từ xa", "Remote Desktop", "rdp dieu khien tu xa", "ms-settings:remotedesktop"),
    page("win:clipboard", "Bảng tạm", "Clipboard", "lich su sao chep paste", "ms-settings:clipboard"),
    page("win:about", "Giới thiệu máy", "About", "cau hinh ram cpu ten may", "ms-settings:about"),
    page("win:nearby-share", "Chia sẻ lân cận", "Nearby sharing", "trai nghiem chia se", "ms-settings:crossdevice"),

    // ---- Bluetooth và thiết bị (Bluetooth & devices) ----
    page("win:bluetooth", "Bluetooth và thiết bị", "Bluetooth & devices", "tai nghe khong day ghep noi", "ms-settings:bluetooth"),
    page("win:printers", "Máy in và máy quét", "Printers & scanners", "in an scan", "ms-settings:printers"),
    page("win:mobile-devices", "Thiết bị di động", "Mobile devices", "dien thoai phone link", "ms-settings:mobile-devices"),
    page("win:camera", "Máy ảnh", "Cameras", "webcam camera", "ms-settings:camera"),
    page("win:mouse", "Chuột", "Mouse", "con tro toc do chuot", "ms-settings:mousetouchpad"),
    page("win:touchpad", "Bàn di chuột", "Touchpad", "trackpad cu chi", "ms-settings:devices-touchpad"),
    page("win:pen", "Bút và Windows Ink", "Pen & Windows Ink", "but cam ung stylus", "ms-settings:pen"),
    page("win:autoplay", "Tự động phát", "AutoPlay", "usb the nho", "ms-settings:autoplay"),
    page("win:usb", "USB", "USB", "cong usb ket noi", "ms-settings:usb"),

    // ---- Mạng và Internet (Network & internet) ----
    page("win:network", "Mạng và Internet", "Network & internet", "mang ket noi", "ms-settings:network-status"),
    page("win:wifi", "Wi-Fi", "Wi-Fi", "wifi mang khong day", "ms-settings:network-wifi"),
    page("win:wifi-known", "Quản lý mạng đã biết", "Manage known networks", "mat khau wifi", "ms-settings:network-wifisettings"),
    page("win:ethernet", "Ethernet", "Ethernet", "mang day lan", "ms-settings:network-ethernet"),
    page("win:vpn", "VPN", "VPN", "mang rieng ao", "ms-settings:network-vpn"),
    page("win:hotspot", "Điểm phát sóng di động", "Mobile hotspot", "phat wifi chia se mang", "ms-settings:network-mobilehotspot"),
    page("win:airplane", "Chế độ máy bay", "Airplane mode", "ngat song", "ms-settings:network-airplanemode"),
    page("win:proxy", "Proxy", "Proxy", "may chu uy nhiem", "ms-settings:network-proxy"),
    page("win:network-advanced", "Cài đặt mạng nâng cao", "Advanced network settings", "adapter mang chia se", "ms-settings:network-advancedsettings"),

    // ---- Cá nhân hóa (Personalization) ----
    page("win:personalization", "Cá nhân hóa", "Personalization", "giao dien theme", "ms-settings:personalization"),
    page("win:background", "Hình nền", "Background", "wallpaper nen man hinh", "ms-settings:personalization-background"),
    page("win:colors", "Màu sắc", "Colors", "che do toi dark mode light mode", "ms-settings:personalization-colors"),
    page("win:themes", "Chủ đề", "Themes", "bo giao dien", "ms-settings:themes"),
    page("win:lockscreen", "Màn hình khóa", "Lock screen", "anh khoa man hinh", "ms-settings:lockscreen"),
    page("win:start-settings", "Cài đặt Start", "Start", "menu bat dau", "ms-settings:personalization-start"),
    page("win:taskbar", "Thanh tác vụ", "Taskbar", "khay he thong", "ms-settings:taskbar"),
    page("win:fonts", "Phông chữ", "Fonts", "font chu", "ms-settings:fonts"),
    page("win:dynamic-lighting", "Ánh sáng động", "Dynamic Lighting", "rgb den led", "ms-settings:personalization-lighting"),

    // ---- Ứng dụng (Apps) ----
    page("win:installed-apps", "Ứng dụng đã cài đặt", "Installed apps", "go cai dat uninstall", "ms-settings:appsfeatures"),
    page("win:default-apps", "Ứng dụng mặc định", "Default apps", "trinh duyet mac dinh mo file", "ms-settings:defaultapps"),
    page("win:optional-features", "Tính năng tùy chọn", "Optional features", "them tinh nang windows", "ms-settings:optionalfeatures"),
    page("win:startup-apps", "Ứng dụng khởi động", "Startup apps", "khoi dong cung windows", "ms-settings:startupapps"),
    page("win:video-playback", "Phát lại video", "Video playback", "hdr phim", "ms-settings:videoplayback"),

    // ---- Tài khoản (Accounts) ----
    page("win:your-info", "Thông tin của bạn", "Your info", "tai khoan anh dai dien", "ms-settings:yourinfo"),
    page("win:accounts", "Email và tài khoản", "Email & accounts", "microsoft account", "ms-settings:emailandaccounts"),
    page("win:signin", "Tùy chọn đăng nhập", "Sign-in options", "mat khau pin van tay hello", "ms-settings:signinoptions"),
    page("win:other-users", "Người dùng khác", "Other users", "them tai khoan gia dinh", "ms-settings:otherusers"),
    page("win:workplace", "Truy cập cơ quan hoặc trường học", "Access work or school", "domain cong ty", "ms-settings:workplace"),
    page("win:backup", "Sao lưu Windows", "Windows backup", "dong bo tai khoan", "ms-settings:sync"),

    // ---- Giờ và ngôn ngữ (Time & language) ----
    page("win:date-time", "Ngày và giờ", "Date & time", "mui gio dong ho timezone", "ms-settings:dateandtime"),
    page("win:language", "Ngôn ngữ và khu vực", "Language & region", "tieng viet tieng anh ban phim", "ms-settings:regionlanguage"),
    page("win:typing", "Nhập liệu", "Typing", "ban phim goi y tu", "ms-settings:typing"),

    // ---- Trò chơi (Gaming) ----
    page("win:gamebar", "Game Bar", "Game Bar", "xbox quay man hinh", "ms-settings:gaming-gamebar"),
    page("win:gamemode", "Chế độ trò chơi", "Game Mode", "choi game toi uu", "ms-settings:gaming-gamemode"),

    // ---- Trợ năng (Accessibility) ----
    page("win:text-size", "Kích cỡ văn bản", "Text size", "co chu phong to", "ms-settings:easeofaccess-display"),
    page("win:visual-effects", "Hiệu ứng hình ảnh", "Visual effects", "hieu ung dong trong suot", "ms-settings:easeofaccess-visualeffects"),
    page("win:magnifier", "Kính lúp", "Magnifier", "phong to man hinh", "ms-settings:easeofaccess-magnifier"),
    page("win:color-filters", "Bộ lọc màu", "Color filters", "mu mau", "ms-settings:easeofaccess-colorfilter"),

    // ---- Quyền riêng tư, Bảo mật và Cập nhật ----
    page("win:security", "Bảo mật Windows", "Windows Security", "defender antivirus virus tuong lua", "ms-settings:windowsdefender"),
    page("win:developers", "Dành cho nhà phát triển", "For developers", "developer mode sudo", "ms-settings:developers"),
    page("win:privacy", "Quyền riêng tư", "Privacy", "bao mat rieng tu", "ms-settings:privacy-general"),
    page("win:privacy-cam", "Quyền máy ảnh", "Camera privacy", "quyen webcam", "ms-settings:privacy-webcam"),
    page("win:privacy-mic", "Quyền micrô", "Microphone privacy", "quyen micro", "ms-settings:privacy-microphone"),
    page("win:search", "Tìm kiếm trong Windows", "Searching Windows", "lap chi muc index", "ms-settings:search"),
    page("win:update", "Windows Update", "Windows Update", "cap nhat he thong", "ms-settings:windowsupdate"),
    page("win:update-history", "Lịch sử cập nhật", "Update history", "ban cap nhat da cai", "ms-settings:windowsupdate-history"),

    // ---- 25 công cụ Windows (.exe, .msc, .cpl) ----
    tool("win:control-panel", "Bảng điều khiển", "Control Panel", "control panel cai dat co dien", "control.exe", None, "control.exe"),
    tool("win:regedit", "Trình chỉnh sửa Sổ đăng ký", "Registry Editor", "regedit registry", "regedit.exe", None, "regedit.exe"),
    tool("win:services", "Dịch vụ", "Services", "services msc dich vu he thong", "services.msc", None, "services.msc"),
    tool("win:event-viewer", "Trình xem Sự kiện", "Event Viewer", "eventvwr nhat ky log su kien", "eventvwr.msc", None, "eventvwr.msc"),
    tool("win:task-scheduler", "Bộ lập lịch Tác vụ", "Task Scheduler", "taskschd lich chay tu dong", "taskschd.msc", None, "taskschd.msc"),
    tool("win:device-manager", "Trình quản lý Thiết bị", "Device Manager", "devmgmt driver phan cung", "devmgmt.msc", None, "devmgmt.msc"),
    tool("win:disk-management", "Quản lý Ổ đĩa", "Disk Management", "diskmgmt phan vung o cung", "diskmgmt.msc", None, "diskmgmt.msc"),
    tool("win:resource-monitor", "Trình theo dõi Tài nguyên", "Resource Monitor", "resmon cpu ram disk network", "resmon.exe", None, "resmon.exe"),
    tool("win:sysinfo", "Thông tin Hệ thống", "System Information", "msinfo32 cau hinh bios", "msinfo32.exe", None, "msinfo32.exe"),
    tool("win:compmgmt", "Quản lý Máy tính", "Computer Management", "compmgmt quan tri may", "compmgmt.msc", None, "compmgmt.msc"),
    tool("win:win-features", "Tính năng Windows", "Windows Features", "optionalfeatures wsl hyper-v sandbox", "optionalfeatures.exe", None, "optionalfeatures.exe"),
    tool("win:programs-features", "Chương trình và Tính năng", "Programs and Features", "appwiz go cai dat uninstall", "appwiz.cpl", None, "appwiz.cpl"),
    tool("win:net-connections", "Kết nối Mạng", "Network Connections", "ncpa adapter ethernet wifi ip dns", "ncpa.cpl", None, "ncpa.cpl"),
    tool("win:power-options", "Tùy chọn Nguồn điện", "Power Options", "powercfg ke hoach nguon power plan", "powercfg.cpl", None, "powercfg.cpl"),
    tool("win:sound-cpl", "Âm thanh (Bảng điều khiển)", "Sound (Control Panel)", "mmsys playback recording loa micro", "mmsys.cpl", None, "mmsys.cpl"),
    tool("win:charmap", "Bản đồ Ký tự", "Character Map", "charmap ky tu dac biet unicode", "charmap.exe", None, "charmap.exe"),
    tool("win:osk", "Bàn phím trên Màn hình", "On-Screen Keyboard", "osk ban phim ao", "osk.exe", None, "osk.exe"),
    tool("win:dxdiag", "Công cụ Chẩn đoán DirectX", "DirectX Diagnostic Tool", "dxdiag directx gpu card", "dxdiag.exe", None, "dxdiag.exe"),
    tool("win:msconfig", "Cấu hình Hệ thống", "System Configuration", "msconfig boot safe mode khoi dong", "msconfig.exe", None, "msconfig.exe"),
    tool("win:env-vars", "Biến Môi trường", "Environment Variables", "path env bien he thong", "rundll32.exe", Some("sysdm.cpl,EditEnvironmentVariables"), "sysdm.cpl"),
    tool("win:sysdm", "Thuộc tính Hệ thống", "System Properties", "sysdm ten may virtual memory", "sysdm.cpl", None, "sysdm.cpl"),
    tool("win:cleanmgr", "Dọn dẹp Ổ đĩa", "Disk Cleanup", "cleanmgr don rac o c", "cleanmgr.exe", None, "cleanmgr.exe"),
    tool("win:firewall", "Tường lửa Windows Defender", "Windows Defender Firewall", "wf firewall cong mang port", "wf.msc", None, "wf.msc"),
    tool("win:perfmon", "Trình theo dõi Hiệu suất", "Performance Monitor", "perfmon hieu nang", "perfmon.exe", None, "perfmon.exe"),
    tool("win:mstsc", "Kết nối Máy tính từ xa", "Remote Desktop Connection", "mstsc rdp ket noi tu xa", "mstsc.exe", None, "mstsc.exe"),
];

pub fn get(index: usize) -> Option<&'static WindowsPage> {
    PAGES.get(index)
}

pub fn by_id(id: &str) -> Option<&'static WindowsPage> {
    PAGES.iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn table_has_expected_counts_unique_ids_and_valid_targets() {
        let settings_count = PAGES.iter().filter(|p| p.kind == Kind::Settings).count();
        let tools_count = PAGES.iter().filter(|p| p.kind == Kind::Tool).count();
        assert!((65..=85).contains(&settings_count), "cần khoảng 70 trang ms-settings:, đang có {settings_count}");
        assert!((22..=30).contains(&tools_count), "cần khoảng 25 công cụ Windows, đang có {tools_count}");

        let mut ids = HashSet::new();
        for p in PAGES {
            assert!(p.id.starts_with("win:"), "id phải có tiền tố win:: {}", p.id);
            assert!(ids.insert(p.id), "trùng id: {}", p.id);
            assert!(!p.vi.is_empty() && !p.en.is_empty() && !p.target.is_empty(), "thiếu trường ở {}", p.id);
            match p.kind {
                Kind::Settings => {
                    assert!(p.target.starts_with("ms-settings:"), "trang cài đặt phải dùng ms-settings:: {}", p.target);
                    assert_eq!(p.icon_key(), SETTINGS_ICON_KEY);
                }
                Kind::Tool => {
                    assert!(p.icon_source.is_some(), "công cụ phải khai báo file nguồn icon: {}", p.id);
                    assert_eq!(p.icon_key(), p.id);
                }
            }
        }
    }
}
