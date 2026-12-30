//! The buttons of the Messages card have longer labels in English and must still fit.
//! On its own because the language is shared by the whole test program.
//! With `PILUNE_OUT` set to a folder, the pictures are written there.

use pilune::view::{self, Cx};
use pilune_core::{app::Open, data::Notice, lang, msg::{Card, Place}, sample, widget::intern};
use pilune_ui::{Ink, Laid, layout, node::{Kind, Node}, paint, sample_pic, save_png};

fn fits<A>(n: &Node<A>, l: &Laid, right: f32) {
    assert!(l.rect.x + l.rect.w <= right + 0.5, "{:?} runs past the card: {:?}", n.label, l.rect);
    if let Kind::Row(kids) | Kind::Col(kids) | Kind::Stack(kids) = &n.kind {
        kids.iter().zip(&l.kids).for_each(|(n, l)| fits(n, l, right));
    }
}

#[test]
fn english_buttons_fit_the_messages_card() {
    lang::set_english(true);
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    app.notices = (1..=3)
        .map(|id| Notice {
            toast: Default::default(),
            id,
            app_id: "VNG.Zalo".into(),
            app: "Zalo".into(),
            icon: None,
            title: format!("Contact {id}"),
            body: "See you at three".into(),
            at: sample::NOW - i64::from(id) * 60,
        })
        .collect();
    app.saved.notices_read_ids = vec![3];
    let card = Card::Widget(intern("messages"));
    app.open = Some(Open { monitor: 0, place: Place::Card(card.clone()), held: true });
    for (name, picked) in [("messages-en", None), ("messages-en-select", Some([1, 2].into()))] {
        app.notices_picked = picked;
        let node = view::card(&Cx::new(&app, 0, &ink), &card);
        let laid = layout(&ink, &node, 1200.0, 3000.0);
        assert_eq!(laid.rect.w, 380.0);
        fits(&node, &laid, laid.rect.w);
        if let Ok(dir) = std::env::var("PILUNE_OUT") {
            std::fs::create_dir_all(&dir).unwrap();
            save_png(&paint(&ink, &node, &laid, 1.0), &std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
        }
    }
}
