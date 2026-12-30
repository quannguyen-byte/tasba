use pilune::view::{self, Cx};
use pilune_core::{data::Worktree, msg::Page, sample};
use pilune_ui::{Ink, layout, paint, sample_pic, save_png};

#[test]
fn sessions_and_trees() {
    let ink = Ink::new().unwrap();
    let mut app = sample::app(&|name| sample_pic(&ink, name));
    app.config.t3code.enabled = true;
    let agents = app.agents.as_ref().unwrap();
    assert!(agents.len() >= 2);
    for (i, agent) in agents.iter().enumerate() {
        app.contexts.insert(
            agent.id.clone(),
            (if i % 2 == 0 { 154000 } else { 176000 }, Some(200000)),
        );
    }
    app.trees.root = Some("demo".into());
    for (i, branch) in ["main", "layout", "palette", "search"].iter().enumerate() {
        app.trees.rows.push(Worktree {
            branch: branch.to_string(),
            path: format!("D:/demo/{branch}"),
            dirty: Some(if i == 2 { 3 } else { 0 }),
            delta: Some((if i == 2 { 1 } else { 0 }, i as u32)),
            merged: i != 2 && i != 0,
            changed: app.unix() - 1800,
            bytes: Some(73500000),
            block: match i {
                0 => Some("Thư mục chính".into()),
                2 => Some("Có file chưa commit".into()),
                _ => None,
            },
            ..Default::default()
        });
    }
    for (page, name) in [
        (Page::Agents, "session-agent"),
        (Page::Project, "session-worktree"),
        (Page::Project, "session-cleanup"),
    ] {
        if name == "session-cleanup" {
            app.trees.confirm = app
                .trees
                .rows
                .iter()
                .filter(|r| r.merged && r.block.is_none())
                .cloned()
                .collect()
        }
        let n = view::panel(&Cx::new(&app, 0, &ink), page);
        let laid = layout(&ink, &n, 1200.0, 3000.0);
        assert_eq!(laid.rect.w, 438.0);
        let hits = pilune_ui::hit::build(&n, &laid, (0.0, 0.0), &Default::default());
        if page == Page::Agents {
            assert!(
                hits.targets
                    .iter()
                    .any(|t| t.tip && t.label.as_deref() == Some("154.000 trên 200.000 token"))
            );
        } else {
            let card = view::card(&Cx::new(&app, 0, &ink), &pilune_core::msg::Card::Project);
            let card_layout = layout(&ink, &card, 1200.0, 3000.0);
            assert_eq!(card_layout.rect.w, 380.0);
            let tree = pilune_ui::hit::build(&card, &card_layout, (0.0, 0.0), &Default::default());
            for target in tree.targets.into_iter().filter(|t| !t.on.is_empty()) {
                assert!(target.rect.x + target.rect.w <= 380.5);
                assert!(target.rect.w >= 28.0 && target.rect.h >= 28.0);
            }
        }
        if let Ok(dir) = std::env::var("PILUNE_OUT") {
            save_png(
                &paint(&ink, &n, &laid, 1.0),
                &std::path::Path::new(&dir).join(format!("{name}.png")),
            )
            .unwrap();
        }
    }
}
