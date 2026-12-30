use pilune::view::{self, Cluster, Cx};
use pilune_core::{
    config::Language,
    data::{AppEntry, Notice},
    lang, sample,
};
use pilune_ui::{
    Ink,
    node::{Kind, Node},
    sample_pic,
};

fn includes<A>(node: &Node<A>, expected: &str) -> bool {
    node.label.as_deref() == Some(expected)
        || match &node.kind {
            Kind::Row(k) | Kind::Col(k) | Kind::Stack(k) => k.iter().any(|n| includes(n, expected)),
            _ => false,
        }
}

#[test]
fn dock_announces_new_messages_in_each_language() {
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    app.apps = vec![AppEntry {
        name: "Zalo".into(),
        id: "VNG.Zalo".into(),
        windows: vec![],
        icon: None,
    }];
    app.notices = vec![Notice {
        toast: Default::default(),
        id: 911,
        app_id: "VNG.Zalo".into(),
        app: "Zalo".into(),
        icon: None,
        title: "Hello".into(),
        body: String::new(),
        at: sample::NOW,
    }];
    let tr: Language = serde_json::from_str(r#""tr""#).unwrap();
    for (language, expected) in [
        (Language::Vi, "Zalo, có tin mới"),
        (Language::En, "Zalo, new messages"),
        (tr, "Zalo, yeni mesajlar"),
    ] {
        lang::select(language, || false);
        let dock = view::cluster(&Cx::new(&app, 0, &ink), Cluster::Apps);
        assert!(includes(&dock, expected), "{expected}");
    }
}
