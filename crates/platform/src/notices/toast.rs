use pilune_core::data::{Activation, Toast, ToastButton, ToastInput};
use roxmltree::Node;
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoAllowSetForegroundWindow, CoCreateInstance};
use windows::Win32::UI::Notifications::{INotificationActivationCallback, NOTIFICATION_USER_INPUT_DATA};
use windows::core::{GUID, HSTRING, PCWSTR};

fn uri(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once(':') else {
        return false;
    };
    scheme.len() >= 2
        && !rest.is_empty()
        && scheme.as_bytes()[0].is_ascii_alphabetic()
        && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
        && !s.contains(['\\', '"'])
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
        && !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "file" | "javascript" | "vbscript" | "data" | "shell"
        )
}

fn attr<'a>(n: Node<'a, '_>, key: &str, max: usize) -> Option<&'a str> {
    n.attribute(key).filter(|s| s.len() <= max && !s.contains('\0'))
}

pub(super) fn parse(root: Node<'_, '_>, resolve: impl FnOnce() -> Option<u128>) -> Toast {
    if !root.has_tag_name("toast") {
        return Toast::default();
    }
    let cls = std::cell::LazyCell::new(resolve);
    let target = |node: Node<'_, '_>, key: &str| {
        let args = attr(node, key, 8192)?;
        match node.attribute("activationType").unwrap_or("foreground") {
            "protocol" if uri(args) => Some(Activation::Protocol(args.into())),
            kind @ ("foreground" | "background") => Some(Activation::Callback {
                clsid: (*cls)?,
                args: args.into(),
                background: kind == "background",
            }),
            "system" if args == "dismiss" => Some(Activation::Dismiss),
            _ => None,
        }
    };
    let mut toast = Toast {
        scenario: attr(root, "scenario", 32).unwrap_or_default().into(),
        launch: target(root, "launch"),
        ..Toast::default()
    };
    let Some(group) = root.children().find(|n| n.has_tag_name("actions")) else {
        return toast;
    };
    for n in group.children().filter(|n| n.has_tag_name("input")).take(5) {
        let Some(id) = attr(n, "id", 128).filter(|id| !id.is_empty()) else {
            continue;
        };
        if toast.inputs.iter().any(|i| i.id == id) {
            continue;
        }
        let mut field = ToastInput {
            id: id.into(),
            hint: attr(n, "placeHolderContent", 256)
                .or_else(|| attr(n, "title", 256))
                .unwrap_or_default()
                .into(),
            initial: attr(n, "defaultInput", 2048).unwrap_or_default().into(),
            ..Default::default()
        };
        match n.attribute("type") {
            Some("text") => {}
            Some("selection") => {
                field.choices = n
                    .children()
                    .filter(|c| c.has_tag_name("selection"))
                    .take(32)
                    .filter_map(|c| Some((attr(c, "id", 128)?.into(), attr(c, "content", 256)?.into())))
                    .collect();
                if field.choices.is_empty() {
                    continue;
                }
                if !field.choices.iter().any(|(v, _)| v == &field.initial) {
                    field.initial.clone_from(&field.choices[0].0);
                }
            }
            _ => continue,
        }
        toast.inputs.push(field);
    }
    for n in group
        .children()
        .filter(|n| n.has_tag_name("action") && n.attribute("placement") != Some("contextMenu"))
    {
        let Some(target) = target(n, "arguments") else { continue };
        let label = attr(n, "content", 256).unwrap_or_default().trim();
        let input = n.attribute("hint-inputId");
        if input.is_some_and(|id| {
            !toast.inputs.iter().any(|i| i.id == id) || !matches!(target, Activation::Callback { .. })
        }) {
            continue;
        }
        let label = match (&target, label) {
            (Activation::Dismiss, "") => pilune_core::t!("Tắt", "Dismiss"),
            (_, "") if input.is_some() => pilune_core::t!("Gửi", "Send"),
            (_, "") => continue,
            _ => label,
        };
        toast.buttons.push(ToastButton {
            label: label.into(),
            input: input.map(String::from),
            style: attr(n, "hint-buttonStyle", 32).unwrap_or_default().into(),
            target,
        });
        if toast.buttons.len() == 5 {
            break;
        }
    }
    if !toast
        .buttons
        .iter()
        .any(|b| matches!(b.target, Activation::Callback { .. }))
    {
        toast.inputs.clear();
    }
    toast
}

pub(super) fn activator(app: &str) -> Option<u128> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ToastActivatorCLSID;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use windows::Win32::UI::Shell::{IShellItem2, SHCreateItemFromParsingName};
    if app.is_empty() || app.len() > 512 || app.contains(['\\', '/', ':', '\0']) {
        return None;
    }
    let guid = |s: &str| {
        let s = s.trim_matches(['{', '}']);
        if s.len() != 36 || !s.is_ascii() {
            return None;
        }
        GUID::try_from(s)
            .ok()
            .filter(|g| *g != GUID::zeroed())
            .map(|g| g.to_u128())
    };
    let key = format!(r"Software\Classes\AppUserModelId\{app}");
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if let Some(id) = crate::status::read_reg_string(root, &key, "CustomActivator").and_then(|s| guid(&s)) {
            return Some(id);
        }
    }
    let path = HSTRING::from(format!(r"shell:AppsFolder\{app}"));
    // SAFETY: Chỉ đọc thuộc tính Shell, trên luồng COM, chuỗi còn sống.
    unsafe {
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem2>(&path, None)
            && let Ok(id) = item.GetCLSID(&PKEY_AppUserModel_ToastActivatorCLSID)
            && id != GUID::zeroed()
        {
            return Some(id.to_u128());
        }
    }
    let (_, local) = app.split_once('!')?;
    let folder = windows::ApplicationModel::AppInfo::GetFromAppUserModelId(&HSTRING::from(app))
        .ok()?
        .Package()
        .ok()?
        .InstalledPath()
        .ok()?;
    let file = std::path::PathBuf::from(folder.to_string_lossy()).join("AppxManifest.xml");
    if file.metadata().ok()?.len() > 2_097_152 {
        return None;
    }
    let xml = std::fs::read_to_string(file).ok()?;
    let doc = roxmltree::Document::parse(&xml).ok()?;
    doc.descendants()
        .find(|n| n.tag_name().name() == "Application" && n.attribute("Id") == Some(local))?
        .descendants()
        .find(|n| n.tag_name().name() == "ToastNotificationActivation")?
        .attribute("ToastActivatorCLSID")
        .and_then(guid)
}

pub(super) fn supported(url: &str) -> bool {
    use windows::System::{LaunchQuerySupportStatus, LaunchQuerySupportType, Launcher};
    windows::Foundation::Uri::CreateUri(&HSTRING::from(url))
        .and_then(|u| Launcher::QueryUriSupportAsync(&u, LaunchQuerySupportType::Uri))
        .and_then(|op| op.join())
        .is_ok_and(|s| s == LaunchQuerySupportStatus::Available)
}

pub(super) fn invoke(app: &str, target: &Activation, data: &[(String, String)]) -> bool {
    match target {
        Activation::Dismiss => true,
        Activation::Protocol(s) => {
            uri(s)
                && windows::Foundation::Uri::CreateUri(&HSTRING::from(s))
                    .and_then(|u| windows::System::Launcher::LaunchUriAsync(&u))
                    .and_then(|op| op.join())
                    .unwrap_or(false)
        }
        Activation::Callback { clsid, args, .. } => {
            let pairs: Vec<_> = data.iter().map(|(k, v)| (HSTRING::from(k), HSTRING::from(v))).collect();
            let fields: Vec<_> = pairs
                .iter()
                .map(|(k, v)| NOTIFICATION_USER_INPUT_DATA {
                    Key: PCWSTR(k.as_ptr()),
                    Value: PCWSTR(v.as_ptr()),
                })
                .collect();
            // SAFETY: CLSID lấy từ đăng ký của app, không từ XML toast. Chuỗi UTF-16 sống qua Activate.
            unsafe {
                let Ok(cb): windows::core::Result<INotificationActivationCallback> =
                    CoCreateInstance(&GUID::from_u128(*clsid), None, CLSCTX_LOCAL_SERVER)
                else {
                    return false;
                };
                let _ = CoAllowSetForegroundWindow(&cb, None);
                cb.Activate(&HSTRING::from(app), &HSTRING::from(args), &fields).is_ok()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Notifications::INotificationActivationCallback_Impl;
    use windows::core::{BOOL, IUnknown, Interface, Ref, Result, implement};

    #[test]
    fn malformed_and_escaped_actions_keep_only_valid_targets() {
        let xml = format!(r#"<toast><actions>
            <input type="text"/><input type="text" id="msg"/>
            <action content="Missing"/>
            <action arguments="ok" hint-inputId="unknown"/>
            <action content="Long" arguments="{}"/>
            <action content="A &amp; B" arguments="say &quot;hi&quot;" hint-inputId="msg"/>
        </actions></toast>"#, "x".repeat(8193));
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let t = parse(doc.root_element(), || Some(1));
        assert_eq!((t.inputs.len(), t.buttons.len()), (1, 1));
        assert_eq!(t.buttons[0].label, "A & B");
        assert!(matches!(&t.buttons[0].target, Activation::Callback { args, .. } if args == r#"say "hi""#));
        let unsupported = parse(doc.root_element(), || None);
        assert!(unsupported.inputs.is_empty() && unsupported.buttons.is_empty());
    }

    #[test]
    fn filter_targets_and_bound_fields() {
        for bad in [
            "file:///bad",
            "JaVaScript:bad",
            "C:/bad",
            " x:bad",
            ":bad",
            "\\\\host",
            "https:\nabc",
            "shell:bad",
        ] {
            assert!(!uri(bad));
        }
        let xml = r#"<toast scenario="incomingCall" launch="chat"><actions>
        <input type="text" id="msg" placeHolderContent="Reply"/>
        <input type="selection" id="color"><selection id="b" content="Blue"/></input>
        <action content="Ignore" placement="contextMenu" arguments="bad"/>
        <action content="Reply" hint-inputId="msg" activationType="background" arguments="send"/>
        <action content="Open" activationType="protocol" arguments="chatapp:1"/>
        <action content="Bad" activationType="protocol" arguments="FILE:bad"/>
        <action content="Later" activationType="system" arguments="snooze"/>
        <action content="Close" activationType="system" arguments="dismiss"/>
        </actions></toast>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        let t = parse(doc.root_element(), || Some(3));
        assert_eq!((t.inputs.len(), t.buttons.len()), (2, 3));
        assert_eq!(t.inputs[1].initial, "b");
        assert!(matches!(t.launch, Some(Activation::Callback { background: false, .. })));
        assert!(matches!(
            t.buttons[0].target,
            Activation::Callback { background: true, .. }
        ));
        let t = parse(doc.root_element(), || None);
        assert!(t.inputs.is_empty() && t.launch.is_none() && t.buttons.len() == 2);
        let many = (0..10)
            .map(|i| format!(r#"<input type="text" id="{i}"/><action arguments="ok" content="x"/>"#))
            .collect::<String>();
        let xml = format!("<toast><actions>{many}</actions></toast>");
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let t = parse(doc.root_element(), || Some(3));
        assert_eq!((t.inputs.len(), t.buttons.len()), (5, 5));
        assert!(super::super::toast_lines(&vec![b'a'; 262145], "").0.is_empty());
    }

    static CALLED: AtomicBool = AtomicBool::new(false);
    #[implement(INotificationActivationCallback)]
    struct Callback;
    impl INotificationActivationCallback_Impl for Callback_Impl {
        fn Activate(
            &self,
            app: &PCWSTR,
            args: &PCWSTR,
            data: *const NOTIFICATION_USER_INPUT_DATA,
            count: u32,
        ) -> Result<()> {
            // SAFETY: Dữ liệu giả do invoke cấp, kiểm tra số phần tử trước khi đọc.
            let valid = unsafe {
                count == 1
                    && !data.is_null()
                    && app.to_string().is_ok_and(|v| v == "test.pilune")
                    && args.to_string().is_ok_and(|v| v == "test")
                    && (*data).Key.to_string().is_ok_and(|v| v == "k")
                    && (*data).Value.to_string().is_ok_and(|v| v == "Thử")
            };
            CALLED.store(valid, Ordering::Release);
            Ok(())
        }
    }
    #[implement(IClassFactory)]
    struct Factory;
    impl IClassFactory_Impl for Factory_Impl {
        fn CreateInstance(&self, _: Ref<IUnknown>, iid: *const GUID, out: *mut *mut std::ffi::c_void) -> Result<()> {
            let obj: INotificationActivationCallback = Callback.into();
            // SAFETY: COM cấp con trỏ IID và vùng ghi interface cho QueryInterface.
            unsafe { obj.query(iid, out).ok() }
        }
        fn LockServer(&self, _: BOOL) -> Result<()> {
            Ok(())
        }
    }
    #[test]
    fn private_com_callback() {
        let _ro = super::super::RoGuard::init().unwrap();
        let factory: IClassFactory = Factory.into();
        // SAFETY: GUID ngẫu nhiên chỉ dùng trong bài thử, thu hồi trước khi thả MTA.
        unsafe {
            let id = CoCreateGuid().unwrap();
            let cookie = CoRegisterClassObject(&id, &factory, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE).unwrap();
            let ok = invoke(
                "test.pilune",
                &Activation::Callback {
                    clsid: id.to_u128(),
                    args: "test".into(),
                    background: false,
                },
                &[("k".into(), "Thử".into())],
            );
            CoRevokeClassObject(cookie).unwrap();
            assert!(ok && CALLED.load(Ordering::Acquire));
        }
    }
}
