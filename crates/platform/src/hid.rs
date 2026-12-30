//! Thiết bị HID cắm qua USB: liệt kê, hỏi đáp từng khung, và tên thật của thiết bị sau đầu thu không dây.

use pilune_core::t;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use pilune_core::data::DeviceKind;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_GETIDLIST_FILTER_ENUMERATOR, CM_Get_DevNode_PropertyW,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Device_Interface_ListW, CM_LOCATE_DEVNODE_PHANTOM, CM_Locate_DevNodeW, CR_SUCCESS,
};
use windows::Win32::Devices::HumanInterfaceDevice::{
    GUID_DEVINTERFACE_HID, HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetPreparsedData,
    HidD_SetOutputReport, HidP_GetCaps, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Devices::Properties::{
    DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_CompatibleIds, DEVPROPTYPE,
};
use windows::Win32::Foundation::{
    CloseHandle, DEVPROPKEY, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{GUID, HSTRING, PCWSTR, Result};

/// Hai lần ghi liền nhau không bao giờ mất quá chừng này, kể cả khi thiết bị đang ngủ.
const WRITE_WAIT: Duration = Duration::from_millis(300);

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: Handle do lời gọi tạo ra nó trao lại, chỉ đóng một lần.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Một nhóm khung của thiết bị: trang công dụng và độ dài khung, tính cả byte mã khung.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub page: u16,
    pub usage: u16,
    pub input: u16,
    pub output: u16,
}

/// Đường dẫn các nhóm khung đang có của những thiết bị mà `wanted(vid, pid)` nhận. Không mở thiết bị nào khác.
pub fn list(wanted: impl Fn(u16, u16) -> bool) -> Vec<(String, u16, u16)> {
    list_class(&GUID_DEVINTERFACE_HID, wanted)
}

/// Như [`list`], cho một loại giao diện khác như cổng COM.
pub(crate) fn list_class(class: &GUID, wanted: impl Fn(u16, u16) -> bool) -> Vec<(String, u16, u16)> {
    let mut len = 0u32;
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    // SAFETY: Chỉ ghi số ký tự cần vào `len`.
    if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, class, PCWSTR::null(), flags) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` dài đúng số ký tự vừa hỏi.
    if unsafe { CM_Get_Device_Interface_ListW(class, PCWSTR::null(), &mut buf, flags) } != CR_SUCCESS {
        return Vec::new();
    }
    strings(&buf)
        .into_iter()
        .map(|path| {
            // Collections without IDs can still advertise standard battery fields.
            let (vid, pid) = ids(&path).unwrap_or_default();
            (path, vid, pid)
        })
        .filter(|(_, vid, pid)| wanted(*vid, *pid))
        .collect()
}

/// Nhiều chuỗi nối nhau, mỗi chuỗi kết thúc bằng NUL.
fn strings(buf: &[u16]) -> Vec<String> {
    buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

/// `vid_373b&pid_11fe` nằm trong đường dẫn hay mã thiết bị.
fn ids(path: &str) -> Option<(u16, u16)> {
    let path = path.to_ascii_lowercase();
    let hex = |tag: &str| {
        let at = path.find(tag)? + tag.len();
        u16::from_str_radix(path.get(at..at + 4)?, 16).ok()
    };
    // Bluetooth HID paths encode the vendor ID source before the four VID digits.
    let vid = hex("vid&0002").or_else(|| hex("vid_"))?;
    Some((vid, hex("pid_").or_else(|| hex("pid&"))?))
}

fn open(path: &str, access: u32) -> Result<Owned> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    // SAFETY: Đường dẫn là chuỗi UTF-16 kết thúc NUL còn sống suốt lời gọi.
    unsafe { CreateFileW(&HSTRING::from(path), access, share, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None) }.map(Owned)
}

struct Descriptor {
    file: Owned,
    data: PHIDP_PREPARSED_DATA,
    caps: HIDP_CAPS,
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: The descriptor owns this allocation until the file closes.
        unsafe { let _ = HidD_FreePreparsedData(self.data); }
    }
}

impl Descriptor {
    fn open(path: &str) -> Option<Self> {
        let file = open(path, 0).ok()?;
        let mut data = PHIDP_PREPARSED_DATA::default();
        // SAFETY: The handle stays alive through Drop, including on a failed caps query.
        if unsafe { HidD_GetPreparsedData(file.0, &mut data) } == 0 { return None; }
        let mut desc = Self { file, data, caps: HIDP_CAPS::default() };
        // SAFETY: Windows initialized data and caps has the expected size.
        (unsafe { HidP_GetCaps(data, &mut desc.caps) } == HIDP_STATUS_SUCCESS).then_some(desc)
    }

    fn attributes(&self) -> Option<(u16, u16)> {
        use windows::Win32::Devices::HumanInterfaceDevice::{HIDD_ATTRIBUTES, HidD_GetAttributes};
        let mut attrs = HIDD_ATTRIBUTES { Size: size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
        // SAFETY: The open collection and sized output buffer remain valid for this call.
        (unsafe { HidD_GetAttributes(self.file.0, &mut attrs) } != 0).then_some((attrs.VendorID, attrs.ProductID))
    }

    fn product(&self) -> String {
        use windows::Win32::Devices::HumanInterfaceDevice::HidD_GetProductString;
        let mut buf = [0u16; 128];
        // SAFETY: The buffer size is in bytes. Never query the serial number.
        if unsafe { HidD_GetProductString(self.file.0, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32) } == 0 {
            return String::new();
        }
        clean_product(&String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())]))
    }
}

fn clean_product(name: &str) -> String {
    if name.contains(['/', '\\', ':']) || name.chars().any(char::is_control) {
        return String::new();
    }
    name.trim().to_owned()
}

pub fn diagnostics() -> String {
    list(|_, _| true).into_iter().filter_map(|(path, vid, pid)| {
        let d = Descriptor::open(&path)?;
        let (vid, pid) = d.attributes().unwrap_or((vid, pid));
        let c = &d.caps;
        Some(format!("VID={vid:04X} PID={pid:04X} product={:?} page={:04X} usage={:04X} input={} output={} feature={}",
            d.product(), c.UsagePage, c.Usage, c.InputReportByteLength, c.OutputReportByteLength, c.FeatureReportByteLength))
    }).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("\r\n")
}

mod battery;
pub use battery::read_battery;

pub fn inspect(path: &str) -> Option<(Shape, Option<(DeviceKind, String)>)> {
    let descriptor = Descriptor::open(path)?;
    let caps = descriptor.caps;
    let shape = Shape {
        page: caps.UsagePage,
        usage: caps.Usage,
        input: caps.InputReportByteLength,
        output: caps.OutputReportByteLength,
    };
    Some((shape, descriptor.battery_identity()))
}

/// Một nhóm khung đang mở để hỏi đáp.
pub struct Port {
    file: Owned,
    event: Owned,
    input: usize,
}

impl Port {
    pub fn open(path: &str, input: u16) -> Option<Self> {
        let file = open(path, GENERIC_READ.0 | GENERIC_WRITE.0).ok()?;
        // SAFETY: Tạo một event không tên, `Owned` đóng nó.
        let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?;
        Some(Self { file, event: Owned(event), input: input.into() })
    }

    /// Gửi `request` rồi đọc tới khi `read` nhận ra câu trả lời hoặc hết `wait`. Thiết bị đang ngủ thì im lặng.
    pub fn ask<T>(&self, request: &[u8], wait: Duration, mut read: impl FnMut(&[u8]) -> Option<T>) -> Option<T> {
        let mut sent = request.to_vec();
        // SAFETY: `sent` sống tới khi `transfer` báo Windows đã dùng xong.
        let wrote = self.transfer(WRITE_WAIT, |op| unsafe { WriteFile(self.file.0, Some(&sent), None, Some(op)) });
        if wrote.is_none() {
            // Vài đầu thu 8K không nhận `WriteFile` mà chỉ nhận lệnh đặt khung.
            // SAFETY: `sent` dài đúng số byte báo kèm.
            let set = unsafe { HidD_SetOutputReport(self.file.0, sent.as_mut_ptr().cast(), sent.len() as u32) };
            if set == 0 {
                return None;
            }
        }
        let end = Instant::now() + wait;
        loop {
            let left = end.checked_duration_since(Instant::now())?;
            let mut frame = vec![0u8; self.input];
            // SAFETY: `frame` sống tới khi `transfer` báo Windows đã dùng xong.
            let n = self.transfer(left, |op| unsafe { ReadFile(self.file.0, Some(&mut frame), None, Some(op)) })?;
            if let Some(answer) = read(frame.get(..n)?) {
                return Some(answer);
            }
        }
    }

    /// Chạy một lệnh đọc hoặc ghi, chờ nhiều nhất `wait`. Chỉ trở về khi Windows không còn giữ bộ đệm của lệnh.
    fn transfer(&self, wait: Duration, start: impl FnOnce(*mut OVERLAPPED) -> Result<()>) -> Option<usize> {
        let mut op = OVERLAPPED { hEvent: self.event.0, ..Default::default() };
        if let Err(e) = start(&mut op)
            && e.code() != ERROR_IO_PENDING.to_hresult()
        {
            return None;
        }
        let mut n = 0;
        // SAFETY: `op` và bộ đệm còn sống tới khi `GetOverlappedResult` với `true` xác nhận lệnh đã xong hoặc đã huỷ.
        unsafe {
            if WaitForSingleObject(self.event.0, wait.as_millis() as u32) != WAIT_OBJECT_0 {
                let _ = CancelIoEx(self.file.0, Some(&op));
            }
            GetOverlappedResult(self.file.0, &op, &mut n, true).ok()?;
        }
        Some(n as usize)
    }
}

// ---- Tên thiết bị ----

/// Loại và tên của thiết bị `vid:pid`. Đầu thu thường chỉ xưng tên chung chung ("2.4G Dongle"); khi đó lấy tên mà
/// chính chuột hay bàn phím đó đã báo lúc cắm dây sạc vào máy, Windows còn nhớ cả thiết bị đã rút.
pub fn identity(vid: u16, pid: u16, fallback: DeviceKind) -> (DeviceKind, String) {
    let nodes: Vec<(u16, u16, String)> =
        usb_nodes().into_iter().filter_map(|id| ids(&id).map(|(v, p)| (v, p, id))).filter(|n| n.0 == vid).collect();
    let own = |pid: u16| nodes.iter().filter(move |n| n.1 == pid).map(|n| n.2.as_str());
    let kind_of = |pid: u16| {
        // Giao diện đầu tiên của thiết bị nhiều giao diện, hoặc chính nút của thiết bị một giao diện.
        own(pid).filter(|id| !id.contains("&MI_") || id.contains("&MI_00")).find_map(|id| boot_kind(&compatible_ids(id)))
    };
    let product = |pid: u16| own(pid).filter(|id| !id.contains("&MI_")).find_map(bus_name);

    let kind = kind_of(pid).unwrap_or(fallback);
    let others: BTreeSet<u16> = nodes.iter().map(|n| n.1).filter(|p| *p != pid).collect();
    let wired: BTreeSet<String> = others
        .into_iter()
        .filter(|p| kind_of(*p) == Some(kind))
        .filter_map(|p| model(&product(p)?))
        .collect();
    (kind, name(product(pid).as_deref(), &wired, vid, kind))
}

fn name(product: Option<&str>, wired: &BTreeSet<String>, vid: u16, kind: DeviceKind) -> String {
    if let Some(own) = product.and_then(model) {
        return own;
    }
    // Từng cắm hai thiết bị khác tên của cùng hãng thì không biết đang dùng cái nào.
    if let (1, Some(only)) = (wired.len(), wired.first()) {
        return only.clone();
    }
    let what = if kind == DeviceKind::Keyboard { t!("Bàn phím", "Keyboard") } else { t!("Chuột", "Mouse") };
    // Mã hãng USB của các chip dùng chung (Compx, Sonix) không cho biết thương hiệu.
    let brand = if vid == 0x373B { "ATK" } else { "2.4G" };
    format!("{what} {brand}")
}

/// Phần tên riêng trong tên sản phẩm, bỏ các chữ chỉ loại. `None` khi chỉ toàn chữ chung chung.
pub fn model(product: &str) -> Option<String> {
    const COMMON: &[&str] = &["wireless", "mouse", "keyboard", "gaming", "usb", "device", "dual", "tri", "mode", "2.4g", "2.4ghz"];
    const OF_RECEIVER: &[&str] = &["nano", "1k", "2k", "4k", "8k"];
    let is_receiver = |w: &str| w.starts_with("dongle") || w.starts_with("receiver");
    let words: Vec<(&str, String)> = product.split_whitespace().map(|w| (w, w.to_ascii_lowercase())).collect();
    let receiver = words.iter().any(|(_, w)| is_receiver(w));
    let left: Vec<&str> = words
        .iter()
        .filter(|(_, w)| !COMMON.contains(&w.as_str()) && !is_receiver(w) && !(receiver && OF_RECEIVER.contains(&w.as_str())))
        .map(|(raw, _)| *raw)
        .collect();
    (!left.is_empty()).then(|| left.join(" "))
}

/// Giao thức khởi động của HID: 1 là bàn phím, 2 là chuột.
fn boot_kind(compatible: &[String]) -> Option<DeviceKind> {
    compatible.iter().find_map(|id| match id.to_ascii_uppercase().strip_prefix("USB\\CLASS_03&SUBCLASS_01&PROT_")? {
        "01" => Some(DeviceKind::Keyboard),
        "02" => Some(DeviceKind::Mouse),
        _ => None,
    })
}

/// Mã của mọi thiết bị USB Windows còn nhớ, kể cả cái đã rút.
fn usb_nodes() -> Vec<String> {
    let usb = HSTRING::from("USB");
    let mut len = 0u32;
    // SAFETY: Chỉ ghi số ký tự cần vào `len`.
    if unsafe { CM_Get_Device_ID_List_SizeW(&mut len, &usb, CM_GETIDLIST_FILTER_ENUMERATOR) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` dài đúng số ký tự vừa hỏi.
    if unsafe { CM_Get_Device_ID_ListW(&usb, &mut buf, CM_GETIDLIST_FILTER_ENUMERATOR) } != CR_SUCCESS {
        return Vec::new();
    }
    strings(&buf).into_iter().map(|id| id.to_ascii_uppercase()).collect()
}

fn bus_name(id: &str) -> Option<String> {
    property(id, &DEVPKEY_Device_BusReportedDeviceDesc).into_iter().next()
}

fn compatible_ids(id: &str) -> Vec<String> {
    property(id, &DEVPKEY_Device_CompatibleIds)
}

/// Một thuộc tính dạng chuỗi hoặc danh sách chuỗi của thiết bị `id`.
fn property(id: &str, key: &DEVPROPKEY) -> Vec<String> {
    let mut node = 0u32;
    // SAFETY: Mã thiết bị là chuỗi kết thúc NUL còn sống suốt lời gọi.
    if unsafe { CM_Locate_DevNodeW(&mut node, &HSTRING::from(id), CM_LOCATE_DEVNODE_PHANTOM) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut buf = [0u16; 1024];
    let mut size = size_of_val(&buf) as u32;
    let mut kind = DEVPROPTYPE::default();
    // SAFETY: `size` là số byte thật của `buf`; Windows ghi lại số byte đã dùng.
    let status = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut kind, Some(buf.as_mut_ptr().cast()), &mut size, 0) };
    if status != CR_SUCCESS {
        return Vec::new();
    }
    strings(&buf[..(size as usize / 2).min(buf.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn diagnostics_reject_paths_and_extra_lines() {
        assert_eq!(clean_product(" MX Keys "), "MX Keys");
        for bad in [r"USB\VID_046D\secret", "mouse\nserial", "/private"] {
            assert!(clean_product(bad).is_empty());
        }
    }

    #[test]
    #[ignore = "local descriptor scan benchmark"]
    fn descriptor_scan_cost() {
        use windows::Win32::System::{Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime};
        let cycles = || {
            let mut n = 0;
            // SAFETY: The pseudo-handle is valid for this thread.
            unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut n).unwrap() };
            n
        };
        for all in [false, true] {
            let mut samples = vec![];
            for _ in 0..21 {
                let start = cycles();
                for (path, _, _) in list(|vid, pid| all || matches!((vid, pid), (0x373B | 0x3554 | 0x3710, _) | (0x0C45, 0xFEFE | 0xFDFD) | (0x05AC, 0x024F) | (0x046D, 0xC500..=0xC5FF))) {
                    if let Some(d) = Descriptor::open(&path) && all { std::hint::black_box(d.has_level()); }
                }
                samples.push(cycles() - start);
            }
            samples.sort_unstable();
            println!("scan all={all} cycles median={} p90={}", samples[10], samples[18]);
        }
    }

    #[test]
    fn ids_come_from_the_path() {
        assert_eq!(ids(r"\\?\hid#vid_373b&pid_11fe&mi_01&col05#8&8e7bc29&0&0004#{4d1e55b2}"), Some((0x373B, 0x11FE)));
        assert_eq!(ids("hid#vid&0002046d&pid&b023"), Some((0x046D, 0xB023)));
        assert_eq!(ids(r"USB\VID_0C45&PID_8006\5&1"), Some((0x0C45, 0x8006)));
        assert_eq!(ids(r"\\?\hid#{00001812-0000-1000-8000-00805f9b34fb}&dev_1"), None);
        assert_eq!(ids(r"\\?\hid#vid_37"), None);
    }

    #[test]
    fn model_drops_generic_words() {
        assert_eq!(model("Wireless mouse 8k NANO dongle-L"), None);
        assert_eq!(model("2.4G Dongle"), None);
        assert_eq!(model("USB Receiver"), None);
        assert_eq!(model("ATK A9 ULTRA MAX 2.0").as_deref(), Some("ATK A9 ULTRA MAX 2.0"));
        assert_eq!(model("M87 keyboard").as_deref(), Some("M87"));
        assert_eq!(model("LAMZU Pro 1K Receiver").as_deref(), Some("LAMZU Pro"));
        assert_eq!(model("Viper 8K").as_deref(), Some("Viper 8K"));
    }

    #[test]
    fn name_prefers_the_receiver_then_the_only_wired_twin_then_the_brand() {
        let (mouse, keyboard) = (DeviceKind::Mouse, DeviceKind::Keyboard);
        assert_eq!(name(Some("AJAZZ AK980 PRO 2.4G"), &set(&["M87"]), 0x0C45, keyboard), "AJAZZ AK980 PRO");
        assert_eq!(name(Some("2.4G Dongle"), &set(&["M87"]), 0x0C45, keyboard), "M87");
        assert_eq!(name(Some("2.4G Dongle"), &set(&["M87", "X87"]), 0x0C45, keyboard), "Bàn phím 2.4G");
        assert_eq!(name(None, &set(&[]), 0x373B, mouse), "Chuột ATK");
    }

    #[test]
    fn boot_protocol_tells_mouse_from_keyboard() {
        let ids = |s: &str| vec!["USB\\COMPAT_VID_373b&Class_03&SubClass_01&Prot_02".to_string(), s.to_string()];
        assert_eq!(boot_kind(&ids("USB\\Class_03&SubClass_01&Prot_02")), Some(DeviceKind::Mouse));
        assert_eq!(boot_kind(&ids("USB\\Class_03&SubClass_01&Prot_01")), Some(DeviceKind::Keyboard));
        assert_eq!(boot_kind(&ids("USB\\Class_03")), None);
    }

    /// Hỏi Windows thật: gọi sai cách thì danh sách rỗng mà không có lỗi nào, nên phải thử.
    #[test]
    fn windows_lists_usb_nodes_and_their_names() {
        let nodes = usb_nodes();
        println!("{} nút USB, {} nút có tên", nodes.len(), nodes.iter().filter(|id| bus_name(id).is_some()).count());
        if !nodes.is_empty() {
            assert!(nodes.iter().any(|id| !compatible_ids(id).is_empty()));
        }
    }
}
