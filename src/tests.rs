//! Headless GPUI tests for the view state behind the device dialog.
//! The terminal/PTY and pure rendering logic have their own module tests.

use std::fs;

use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Entity, EntityInputHandler as _, Point, TestAppContext,
    WindowBounds, WindowOptions, px, size,
};

use crate::app::{AppView, EditorMode, PaneMetrics, scrollbar_geometry};
use crate::devices::{next_device_id, Device, DeviceStore, LOCAL_ID};
use crate::session::{Shell, TerminalSession};
use crate::theme::{palette, ThemePreference};

fn temp_store(tag: &str) -> DeviceStore {
    let dir = std::env::temp_dir().join(format!(
        "ffterm-ui-test-{tag}-{}-{}",
        std::process::id(),
        next_device_id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    DeviceStore::empty_at(dir.join("devices.json"))
}

fn test_shell() -> Shell {
    Shell {
        program: if cfg!(windows) {
            "cmd.exe".into()
        } else {
            "/bin/sh".into()
        },
        args: Vec::new(),
        label: "Test shell".into(),
    }
}

fn open_test_view(
    cx: &mut TestAppContext,
    store: DeviceStore,
) -> (AnyWindowHandle, Entity<AppView>) {
    cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Point::default(),
                    size(px(1100.), px(760.)),
                ))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                cx.new(|cx| AppView::for_test(store, test_shell(), window, cx))
            },
        )
        .expect("open headless window")
    })
}

fn sample(id: &str) -> Device {
    Device {
        id: id.into(),
        name: "开发机".into(),
        host: "dev.example.com".into(),
        port: 2222,
        username: "alice".into(),
    }
}

#[gpui_kit::test]
fn window_renders_the_device_list_and_the_add_dialog(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = temp_store("render");
    store.add(sample("ssh-render")).expect("seed store");
    let (handle, view) = open_test_view(cx, store);

    cx.update_window(handle, |_, window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| view.open_add_editor(window, cx));
        window.draw(cx).clear(cx);
    })
    .expect("draw main view and dialog");

    let (device_count, dialog_open) = cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.editor.is_some(), "add dialog stays open");
        (view.store.devices.len(), view.editor.is_some())
    });
    assert_eq!(device_count, 1);
    assert!(dialog_open);
}

#[gpui_kit::test]
fn dialog_validates_saves_updates_and_deletes_a_device(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let store = temp_store("dialog");
    let path = store.path.clone();
    let (handle, view) = open_test_view(cx, store);

    // An empty host is rejected and leaves both memory and disk untouched.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| view.open_add_editor(window, cx));
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| view.submit_editor(cx));
    })
    .expect("open and submit empty dialog");
    let error = cx
        .update(|cx| {
            view.read(cx)
                .editor
                .as_ref()
                .and_then(|editor| editor.error.clone())
        })
        .expect("validation error is shown");
    assert!(error.contains("主机地址"), "got {error:?}");
    assert!(cx.update(|cx| view.read(cx).store.devices.is_empty()));
    assert!(!path.exists(), "invalid input must not write a store");

    // Fill the real InputState entities and submit, as the Save button does.
    cx.update_window(handle, |_, window, cx| {
        let (name, host, user, port) = {
            let view = view.read(cx);
            let editor = view.editor.as_ref().unwrap();
            (
                editor.name.clone(),
                editor.host.clone(),
                editor.user.clone(),
                editor.port.clone(),
            )
        };
        name.update(cx, |state, cx| state.set_value("  开发机  ", window, cx));
        host.update(cx, |state, cx| {
            state.set_value("  dev.example.com  ", window, cx)
        });
        user.update(cx, |state, cx| state.set_value(" alice ", window, cx));
        port.update(cx, |state, cx| state.set_value(" 2222 ", window, cx));
        view.update(cx, |view, cx| view.submit_editor(cx));
    })
    .expect("fill and save device");

    let saved = cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.editor.is_none(), "successful save closes the dialog");
        assert_eq!(view.store.devices.len(), 1);
        assert_eq!(view.active_id, view.store.devices[0].id);
        view.store.devices[0].clone()
    });
    assert_eq!(saved.name, "开发机");
    assert_eq!(saved.host, "dev.example.com");
    assert_eq!(saved.port, 2222);
    assert_eq!(saved.username, "alice");
    let on_disk = DeviceStore::load(path.clone()).expect("reload saved store");
    assert_eq!(on_disk.devices, vec![saved.clone()]);

    // Editing the active device persists the new values.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.open_edit_editor(&saved.id, window, cx)
        });
        let name = view.read(cx).editor.as_ref().unwrap().name.clone();
        name.update(cx, |state, cx| state.set_value("生产机", window, cx));
        view.update(cx, |view, cx| view.submit_editor(cx));
    })
    .expect("edit device");
    assert_eq!(
        cx.update(|cx| view.read(cx).store.devices[0].name.clone()),
        "生产机"
    );
    assert_eq!(
        DeviceStore::load(path.clone()).unwrap().devices[0].name,
        "生产机"
    );

    // Delete is two-step: arming must not remove anything.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.open_edit_editor(&saved.id, window, cx)
        });
        view.update(cx, |view, cx| view.arm_delete(cx));
        assert!(view.read(cx).editor.as_ref().unwrap().confirm_delete);
        assert_eq!(view.read(cx).store.devices.len(), 1);
        view.update(cx, |view, cx| view.delete_editor(cx));
    })
    .expect("confirm delete");

    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.editor.is_none());
        assert!(view.store.devices.is_empty());
        assert_eq!(view.active_id, LOCAL_ID);
    });
    assert!(DeviceStore::load(path).unwrap().devices.is_empty());
}

#[gpui_kit::test]
fn theme_toggle_renders_both_modes_and_never_persists_from_the_test_view(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let store = temp_store("theme");
    let settings_path = store.path.with_file_name("settings.json");
    let (handle, view) = open_test_view(cx, store);

    cx.update_window(handle, |_, window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            view.set_theme(ThemePreference::Night, window, cx)
        });
        assert_eq!(view.read(cx).palette, palette(ThemePreference::Night));
        assert!(view.read(cx).palette.is_night);
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            view.set_theme(ThemePreference::Day, window, cx)
        });
        assert_eq!(view.read(cx).palette, palette(ThemePreference::Day));
        window.draw(cx).clear(cx);
    })
    .expect("toggle and draw both themes");

    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.theme, ThemePreference::Day);
        assert_eq!(view.palette, palette(ThemePreference::Day));
    });
    assert!(
        !settings_path.exists(),
        "the in-memory test view must not write real appearance settings"
    );
}

#[gpui_kit::test]
fn tabs_are_per_device_and_switching_preserves_each_workspace(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = temp_store("tabs");
    store.add(sample("ssh-tabs-a")).unwrap();
    store.add(sample("ssh-tabs-b")).unwrap();
    let (handle, view) = open_test_view(cx, store);

    cx.update_window(handle, |_, window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            view.new_tab(window, cx);
            view.new_tab(window, cx);
        });
        window.draw(cx).clear(cx);
    })
    .expect("open two more local tabs");
    let (local_tabs, local_active) = cx.update(|cx| {
        let view = view.read(cx);
        let workspace = &view.workspaces[LOCAL_ID];
        (workspace.tabs.clone(), workspace.active_tab)
    });
    assert_eq!(local_tabs.len(), 3);
    assert_eq!(local_active, 2);
    assert_eq!(
        local_tabs.iter().map(|tab| tab.title.as_str()).collect::<Vec<_>>(),
        ["终端 1", "终端 2", "终端 3"]
    );
    let unique_ids: std::collections::HashSet<_> =
        local_tabs.iter().map(|tab| tab.active_pane).collect();
    assert_eq!(unique_ids.len(), 3, "each tab owns a distinct session id");

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.select_device("ssh-tabs-a", window, cx)
        });
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| view.new_tab(window, cx));
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            view.select_device("ssh-tabs-b", window, cx)
        });
        window.draw(cx).clear(cx);
    })
    .expect("open and switch remote workspaces");

    cx.update(|cx| {
        let view = view.read(cx);
        let a = &view.workspaces["ssh-tabs-a"];
        let b = &view.workspaces["ssh-tabs-b"];
        assert_eq!((a.tabs.len(), a.active_tab), (2, 1));
        assert_eq!((b.tabs.len(), b.active_tab), (1, 0));
        assert_eq!(b.tabs[0].title, "终端 1");
        assert_eq!(view.workspaces[LOCAL_ID].tabs.len(), 3);
    });

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| view.select_device(LOCAL_ID, window, cx));
        window.draw(cx).clear(cx);
    })
    .expect("switch back to local workspace");
    cx.update(|cx| {
        let workspace = &view.read(cx).workspaces[LOCAL_ID];
        assert_eq!(workspace.tabs.len(), 3);
        assert_eq!(workspace.active_tab, 2, "last local tab is still selected");
    });
}

#[gpui_kit::test]
fn split_right_creates_equal_columns_closes_panes_and_resets_the_last_tab(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_test_view(cx, temp_store("split-layout"));

    cx.update_window(handle, |_, window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| view.split_active_right(window, cx));
        window.draw(cx).clear(cx);
    })
    .expect("first right split");

    let (original, right, widths, divider_count) = cx.update(|cx| {
        let view = view.read(cx);
        let workspace = &view.workspaces[LOCAL_ID];
        assert_eq!(workspace.tabs.len(), 1, "split stays inside the tab");
        let tab = &workspace.tabs[0];
        let ids = tab.root.session_ids();
        assert_eq!(ids.len(), 2);
        let left = view.pane_metrics[&ids[0]];
        let right = view.pane_metrics[&ids[1]];
        assert_eq!(tab.active_pane, ids[1], "new right pane is focused");
        assert!(left.width > 0.0 && (left.width - right.width).abs() < 0.01);
        assert!(left.x < right.x);
        assert_eq!(left.y, right.y);
        assert!(left.header_h > 0.0, "split panes get a compact header");
        assert_eq!(view.pane_dividers.len(), 1);
        let divider = view.pane_dividers[0];
        assert!(divider.x >= left.x + left.width - 0.01);
        assert!(divider.x <= right.x + 0.01);
        (ids[0], ids[1], [left.width, right.width], view.pane_dividers.len())
    });
    assert_ne!(original, right);
    assert!(widths[0] > 100.0);
    assert_eq!(divider_count, 1);

    // Splitting the active right pane again inserts a third column; a fourth
    // split is allowed, while a fifth is capped for readability.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.split_active_right(window, cx);
            view.split_active_right(window, cx);
        });
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            let tab = &view.workspaces[LOCAL_ID].tabs[0];
            assert_eq!(tab.root.pane_count(), 4);
            assert_eq!(tab.active_pane, *tab.root.session_ids().last().unwrap());
            view.split_active_right(window, cx);
        });
        window.draw(cx).clear(cx);
    })
    .expect("grow and cap pane count");

    let (ids, active, widths, dividers) = cx.update(|cx| {
        let view = view.read(cx);
        let tab = &view.workspaces[LOCAL_ID].tabs[0];
        assert_eq!(tab.root.pane_count(), 4, "pane count is capped at four");
        let ids = tab.root.session_ids();
        let mut columns: Vec<_> = ids
            .iter()
            .map(|id| {
                let metric = view.pane_metrics[id];
                (metric.x, metric.width, metric.cols)
            })
            .collect();
        columns.sort_by(|a, b| a.0.total_cmp(&b.0));
        let widths: Vec<f32> = columns.iter().map(|(_, width, _)| *width).collect();
        assert!(widths.windows(2).all(|pair| (pair[0] - pair[1]).abs() < 0.01));
        assert!(columns.iter().all(|(_, _, cols)| *cols >= crate::session::MIN_COLS));
        (
            ids,
            tab.active_pane,
            widths,
            view.pane_dividers.len(),
        )
    });
    assert_eq!(dividers, 3);
    assert_eq!(widths.len(), 4);
    assert_eq!(active, *ids.last().unwrap());

    // Close the active rightmost pane: its left neighbour becomes active.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| view.close_pane(active, window, cx));
        window.draw(cx).clear(cx);
    })
    .expect("close right pane");
    let (remaining, active) = cx.update(|cx| {
        let view = view.read(cx);
        let tab = &view.workspaces[LOCAL_ID].tabs[0];
        assert_eq!(tab.root.pane_count(), 3);
        assert_eq!(view.pane_metrics.len(), 3);
        assert_eq!(view.pane_dividers.len(), 2);
        (tab.root.session_ids(), tab.active_pane)
    });
    assert_eq!(active, remaining[2], "neighbour to the left gets focus");

    // Closing again collapses the tree down to a single-pane tab, and closing
    // its last pane replaces the whole tab with a fresh terminal tab.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| view.close_pane(remaining[2], window, cx));
        view.update(cx, |view, cx| view.close_pane(remaining[1], window, cx));
        window.draw(cx).clear(cx);
        {
            let view = view.read(cx);
            let tab = &view.workspaces[LOCAL_ID].tabs[0];
            assert_eq!(tab.root.pane_count(), 1);
            assert_eq!(tab.active_pane, remaining[0]);
            assert_eq!(view.pane_dividers.len(), 0);
        }
        view.update(cx, |view, cx| view.close_pane(remaining[0], window, cx));
        window.draw(cx).clear(cx);
    })
    .expect("close panes to one and close the last pane");

    cx.update(|cx| {
        let view = view.read(cx);
        let workspace = &view.workspaces[LOCAL_ID];
        assert_eq!(workspace.tabs.len(), 1);
        assert_eq!(workspace.active_tab, 0);
        let tab = &workspace.tabs[0];
        assert_eq!(tab.root.pane_count(), 1);
        assert!(!remaining.contains(&tab.active_pane));
        assert_eq!(view.pane_metrics.len(), 1);
        assert_eq!(view.pane_dividers.len(), 0);
    });
}

#[gpui_kit::test]
fn window_title_follows_the_selected_device(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = temp_store("window-title");
    store.add(sample("ssh-title")).unwrap();
    let (handle, view) = open_test_view(cx, store);

    cx.update_window(handle, |_, window, cx| {
        window.draw(cx).clear(cx);
        let check_order = |title: &str, device: &str| {
            let program = title.find("FF Term").expect("program name is in the title");
            let version = title
                .find(concat!("v", env!("CARGO_PKG_VERSION")))
                .expect("version follows the program name");
            let device_pos = title.find(device).expect("selected device is in the title");
            assert!(program < version && version < device_pos, "title is: {title}");
        };
        let local_title = view.read(cx).window_title.clone();
        check_order(&local_title, "这台电脑");
        view.update(cx, |view, cx| {
            view.select_device("ssh-title", window, cx)
        });
        window.draw(cx).clear(cx);
        let remote_title = view.read(cx).window_title.clone();
        check_order(&remote_title, "开发机");
        view.update(cx, |view, cx| view.select_device(LOCAL_ID, window, cx));
        window.draw(cx).clear(cx);
        let back_title = view.read(cx).window_title.clone();
        check_order(&back_title, "这台电脑");
    })
    .expect("draw with local and remote titles");
}

#[gpui_kit::test]
fn collapsing_the_sidebar_frees_terminal_width_and_can_be_restored(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_test_view(cx, temp_store("collapse-sidebar"));
    cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx))
        .expect("draw with expanded sidebar");
    let (pane_id, expanded_width) = cx.update(|cx| {
        let view = view.read(cx);
        assert!(!view.sidebar_collapsed);
        let pane_id = view.workspaces[LOCAL_ID].tabs[0].active_pane;
        (pane_id, view.pane_metrics[&pane_id].width)
    });
    assert!((expanded_width - 808.0).abs() < 1.0);

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| view.toggle_sidebar(window, cx));
        window.draw(cx).clear(cx);
    })
    .expect("collapse sidebar");
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.sidebar_collapsed);
        let width = view.pane_metrics[&pane_id].width;
        assert!((width - expanded_width - 292.0).abs() < 1.0);
        assert!((width - 1100.0).abs() < 1.0);
    });

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| view.split_active_right(window, cx));
        window.draw(cx).clear(cx);
    })
    .expect("split while collapsed");
    let (left_id, right_id) = cx.update(|cx| {
        let view = view.read(cx);
        let ids = view.workspaces[LOCAL_ID].tabs[0].root.session_ids();
        assert_eq!(ids.len(), 2);
        let (left, right) = (view.pane_metrics[&ids[0]], view.pane_metrics[&ids[1]]);
        assert!((left.width - right.width).abs() < 0.01);
        assert!(left.width > expanded_width / 2.0 + 100.0);
        (ids[0], ids[1])
    });

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| view.toggle_sidebar(window, cx));
        window.draw(cx).clear(cx);
    })
    .expect("expand sidebar");
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(!view.sidebar_collapsed);
        let left = view.pane_metrics[&left_id];
        let right = view.pane_metrics[&right_id];
        assert!((left.width - right.width).abs() < 0.01);
        assert!((left.width - expanded_width / 2.0).abs() < 1.0);
    });
}

#[test]
fn scrollbar_thumb_geometry_tracks_top_live_and_middle_history_positions() {
    let metrics = PaneMetrics {
        x: 0.0,
        y: 0.0,
        width: 470.0,
        height: 758.0,
        header_h: 30.0,
        cols: 50,
        rows: 70,
    };
    assert!(scrollbar_geometry(&metrics, 70, 0, 0).is_none());
    let top = scrollbar_geometry(&metrics, 70, 1000, 1000).unwrap();
    let live = scrollbar_geometry(&metrics, 70, 1000, 0).unwrap();
    let middle = scrollbar_geometry(&metrics, 70, 1000, 500).unwrap();
    assert_eq!(top.thumb_offset, 0.0);
    assert!((live.thumb_offset - live.travel).abs() < 0.01);
    assert!(live.travel > 0.0);
    assert!(top.thumb_height < top.track_height);
    assert!(middle.thumb_offset > 0.0 && middle.thumb_offset < live.thumb_offset);
    assert!((top.thumb_height - live.thumb_height).abs() < 0.01);
}

#[gpui_kit::test]
fn ime_composition_sets_a_visible_preedit_and_commit_or_unmark_clears_it(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let (handle, view) = open_test_view(cx, temp_store("ime-preedit"));
    let pane_id = cx.update(|cx| view.read(cx).workspaces[LOCAL_ID].tabs[0].active_pane);
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.sessions.insert(
                pane_id,
                TerminalSession::failed(24, 80, "IME preedit test"),
            );
            cx.notify();
        });
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
            assert_eq!(view.ime_preedit.as_deref(), Some("ni"));
        });
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            // The window still draws with composition text present.
            view.replace_text_in_range(None, "你好", window, cx);
            assert_eq!(view.ime_preedit, None);
            view.replace_and_mark_text_in_range(None, "hao", None, window, cx);
            assert_eq!(view.ime_preedit.as_deref(), Some("hao"));
            view.unmark_text(window, cx);
            assert_eq!(view.ime_preedit, None);
        });
        window.draw(cx).clear(cx);
    })
    .expect("draw terminal with IME preedit and then clear it");
}

#[gpui_kit::test]
fn ime_anchor_follows_a_tuis_fake_inverse_cursor_instead_of_the_row_end(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let (_, view) = open_test_view(cx, temp_store("ime-anchor"));
    let pane_id = cx.update(|cx| view.read(cx).workspaces[LOCAL_ID].tabs[0].active_pane);
    view.update(cx, |view, _cx| {
        let mut session = TerminalSession::failed(3, 10, "IME anchor test");
        session.parser = vt100::Parser::new(3, 10, 0);
        session.rows = 3;
        session.cols = 10;
        session
            .parser
            .process(b"\x1b[?1049h0123456789\r\n0123456789\r\n0123456789");
        // pi-style fake cursor: one reverse-video space at the real input
        // caret, while the hardware cursor is left at the end of a row.
        session
            .parser
            .process(b"\x1b[2;4H\x1b[7m \x1b[27m\x1b[3;11H");
        view.sessions.insert(pane_id, session);
    });
    cx.update(|cx| {
        let view = view.read(cx);
        let session = &view.sessions[&pane_id];
        let screen = session.parser.screen();
        assert!(screen.alternate_screen());
        assert_eq!(screen.cursor_position(), (2, 9));
        assert!(
            screen.cell(1, 3).is_some_and(|cell| cell.inverse()),
            "the fake cursor cell is reverse-video at row 1, col 3"
        );
        assert_eq!(
            view.ime_anchor(pane_id),
            Some((1, 3)),
            "the one-cell inverse fake cursor wins when pi leaves the hardware cursor at the row end"
        );
    });

    // When the hardware cursor is genuinely inside the row it remains the
    // anchor, even if some unrelated inverse UI cell exists elsewhere.
    view.update(cx, |view, _cx| {
        let session = view.sessions.get_mut(&pane_id).unwrap();
        session.parser.process(b"\x1b[2;6H");
    });
    cx.update(|cx| {
        assert_eq!(view.read(cx).ime_anchor(pane_id), Some((1, 5)));
    });
}

#[gpui_kit::test]
fn remote_devices_open_a_context_menu_whose_edit_action_opens_the_existing_editor(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let mut store = temp_store("device-context-menu");
    store.add(sample("ssh-menu")).unwrap();
    let (handle, view) = open_test_view(cx, store);
    cx.update_window(handle, |_, window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            view.open_device_menu(LOCAL_ID, Point::new(px(90.), px(140.)), window, cx);
            assert!(view.device_menu.is_none(), "local device has no edit menu");
            view.open_device_menu("ssh-menu", Point::new(px(90.), px(220.)), window, cx);
            let menu = view.device_menu.as_ref().expect("remote device menu is open");
            assert_eq!(menu.device_id, "ssh-menu");
            assert!(menu.x >= 8.0 && menu.y >= 8.0);
        });
        // Paints the custom menu overlay above the device sidebar.
        window.draw(cx).clear(cx);
        view.update(cx, |view, cx| {
            let edit_id = view.device_menu.as_ref().unwrap().device_id.clone();
            view.open_edit_editor(&edit_id, window, cx);
            assert!(view.device_menu.is_none(), "choosing edit closes the menu");
            assert!(matches!(
                view.editor.as_ref().map(|editor| &editor.mode),
                Some(EditorMode::Edit(id)) if id == "ssh-menu"
            ));
        });
        window.draw(cx).clear(cx);
    })
    .expect("draw the device context menu and its editor");
}
