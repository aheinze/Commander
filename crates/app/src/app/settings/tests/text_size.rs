//! The text size from the picker in Settings to every text in the window.

use super::*;
use crate::app::terminal_view::terminal_dimensions;
use crate::app::text_size::{TEXT_SIZES, scaled};
use crate::app::ux_tests::{launch, wait_until_saved, window_texture};

/// The font size of every visible text, in the order of the widgets.
fn font_sizes(widget: &gtk::Widget, sizes: &mut Vec<(String, f64)>) {
    if !widget.is_mapped() {
        return;
    }
    let text = widget
        .downcast_ref::<gtk::Label>()
        .map(|label| label.text().to_string())
        .or_else(|| Some(widget.downcast_ref::<gtk::Text>()?.text().to_string()));
    if let Some(text) = text.filter(|text| !text.is_empty()) {
        let font = widget.pango_context().font_description().unwrap();
        sizes.push((text, f64::from(font.size())));
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        font_sizes(&widget, sizes);
    }
}

/// How many cards the grid really puts in its first row.
fn shown_columns(grid: &gtk::GridView) -> usize {
    let mut rows = BTreeMap::<i32, usize>::new();
    let mut child = grid.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if widget.is_mapped()
            && let Some(bounds) = widget.compute_bounds(grid)
        {
            *rows.entry(bounds.y() as i32).or_default() += 1;
        }
    }
    *rows.values().next().unwrap()
}

#[test]
#[ignore = "requires an isolated GTK display; run in the native suite"]
fn gtk_text_size_applies_everywhere_and_is_remembered() {
    let fixture = tempfile::tempdir().unwrap();
    for index in 0..40 {
        std::fs::write(
            fixture
                .path()
                .join(format!("Summer trip photo {index:02}.jpg")),
            "",
        )
        .unwrap();
    }
    std::fs::create_dir_all(fixture.path().join("Archive/Older")).unwrap();
    let app = launch(fixture.path());
    let snapshots = std::path::PathBuf::from(std::env::var_os("COMMANDER_TEST_ARTIFACTS").unwrap())
        .join("snapshots");
    let save = |name: String| {
        settle();
        window_texture(app.widget())
            .save_to_png(snapshots.join(name))
            .unwrap();
    };
    let window: gtk::Widget = app.widget().clone().upcast();
    let sizes = || {
        settle();
        let mut sizes = Vec::new();
        font_sizes(&window, &mut sizes);
        sizes
    };
    let columns = || -> Vec<i32> {
        let widgets = app.widgets();
        let columns = widgets.panes[0].column_view.columns();
        (0..columns.n_items())
            .filter_map(|index| columns.item(index).and_downcast::<gtk::ColumnViewColumn>())
            .map(|column| column.fixed_width())
            .collect()
    };
    app.emit(AppMsg::NewTerminal);
    wait_until(|| {
        let model = app.model();
        model.terminal_tabs.len() == 1 && model.terminal_tabs.iter().all(|tab| !tab.starting)
    });
    let grid = || {
        let model = app.model();
        let screen = model.terminal_tabs[0].screen.borrow();
        screen.parser.screen().size()
    };
    let fits = || {
        let widgets = app.widgets();
        let surface = &widgets.terminal.surface;
        terminal_dimensions(surface.width(), surface.height())
    };
    settle();
    wait_until(|| grid() == fits());
    const HINT: &str = "Applies to the whole window, including the terminal.";
    let choose = |percent: u16| {
        let (dialog, ui) = build(
            SettingsDraft::from_model(&app.model()),
            app.sender().clone(),
        );
        dialog.present(Some(app.widget()));
        wait_until(|| dialog.is_mapped());
        ui.stack.set_visible_child_name("appearance");
        let picker = control::<gtk::DropDown>(&dialog, HINT);
        assert_eq!(
            TEXT_SIZES[picker.selected() as usize],
            app.model().text_size
        );
        let index = TEXT_SIZES.iter().position(|size| *size == percent).unwrap();
        picker.set_selected(index as u32);
        snapshot(&dialog, &format!("settings-before-{percent}"));
        assert_ne!(
            app.model().text_size,
            percent,
            "Nothing changes before Apply"
        );
        ui.apply.emit_clicked();
        wait_until(|| app.widget().visible_dialog().is_none() && app.model().text_size == percent);
    };
    // A width chosen by hand keeps its proportion to the text.
    app.emit(AppMsg::UpdateListColumnsLayout {
        order: Vec::new(),
        widths: BTreeMap::from([("size".to_owned(), 150)]),
    });
    wait_until(|| columns().contains(&150));
    let designed = sizes();
    let designed_columns = columns();
    let designed_grid = grid();
    assert!(designed.len() > 60, "{}", designed.len());
    save("text-100-list.png".into());

    // Texts can appear or fold away, so compare each one with its own size before.
    let assert_grown = |percent: u16| {
        let growth = f64::from(percent) / 100.0;
        let mut compared = 0;
        for (text, size) in sizes() {
            let before: Vec<_> = designed.iter().filter(|(old, _)| *old == text).collect();
            if before.is_empty() {
                continue;
            }
            compared += 1;
            assert!(
                before
                    .iter()
                    .any(|(_, old)| (size / old / growth - 1.0).abs() < 0.02),
                "{text:?} is {size} at {percent}%, before {before:?}"
            );
        }
        assert!(compared > 40, "{compared} texts at {percent}%");
    };

    for percent in [150, 200, 80] {
        choose(percent);
        assert_grown(percent);
        for (width, before) in columns().into_iter().zip(&designed_columns) {
            assert_eq!(width, scaled(*before), "List column at {percent}%");
        }
        wait_until(|| grid() == fits());
        assert_eq!(grid().1 < designed_grid.1, percent > 100);
        save(format!("text-{percent}-list.png"));

        for (mode, name) in [
            (PaneViewMode::Grid, "grid"),
            (PaneViewMode::Columns, "columns"),
        ] {
            app.emit(AppMsg::SetViewMode(mode));
            settle();
            if mode == PaneViewMode::Grid {
                let shown = shown_columns(&app.widgets().panes[0].grid_view);
                assert_eq!(
                    app.model().pane(PaneId::Left).grid_columns as usize,
                    shown,
                    "Down must reach the card below at {percent}%"
                );
            } else {
                assert_eq!(
                    app.model().pane(PaneId::Left).miller_columns[0].width,
                    scaled(280)
                );
            }
            save(format!("text-{percent}-{name}.png"));
        }
        app.emit(AppMsg::SetViewMode(PaneViewMode::List));
        settle();
    }

    wait_until_saved("text_size = 80");

    choose(100);
    assert_eq!(columns(), designed_columns);
    wait_until(|| grid() == designed_grid);
    assert_grown(100);
    app.emit(AppMsg::CloseAllTerminals);
    settle();
    app.widget().close();
}
