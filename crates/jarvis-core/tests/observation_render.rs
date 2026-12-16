//! Snapshot-style tests for `render_observation` with hand-built trees
//! (`docs/03-ACTION-IR.md` §5).

use jarvis_core::ir::{ElRef, ObsId, Rect};
use jarvis_core::mode::Mode;
use jarvis_core::obs::{
    FrameGeometry, FrameMark, Pattern, RenderOptions, UiNode, UiTree, frame_marks,
    render_observation, render_observation_diff,
};

fn el(n: u32) -> ElRef {
    ElRef::new(n).unwrap()
}

fn node(n: u32, depth: u16, control_type: &str, name: &str) -> UiNode {
    let mut node = UiNode::new(el(n), control_type, name);
    node.depth = depth;
    node
}

fn render(tree: &UiTree, opts: &RenderOptions) -> String {
    render_observation(tree, opts)
}

fn simple_tree() -> UiTree {
    let mut window = node(1, 0, "window", "Untitled - Notepad");
    window.bounds = Some(Rect::new(0, 0, 1280, 720));

    let mut menubar = node(2, 1, "menubar", "Application");
    menubar.bounds = Some(Rect::new(0, 30, 1280, 30));

    let mut file = node(3, 2, "menuitem", "File");
    file.patterns = vec![Pattern::Expand];
    file.bounds = Some(Rect::new(0, 30, 40, 30));

    let mut edit = node(4, 1, "document", "Text editor");
    edit.value = Some("Hello".to_owned());
    edit.patterns = vec![Pattern::Set, Pattern::Focus];
    edit.focused = true;
    edit.focusable = true;
    edit.bounds = Some(Rect::new(0, 60, 1280, 640));

    let mut close = node(9, 1, "button", "Close");
    close.patterns = vec![Pattern::Invoke];
    close.bounds = Some(Rect::new(1235, 0, 45, 30));

    UiTree {
        nodes: vec![window, menubar, file, edit, close],
        focus: Some(3),
        window_title: "Untitled - Notepad".to_owned(),
        process_name: "Notepad".to_owned(),
        pid: 42,
        hwnd: 1,
    }
}

#[test]
fn renders_header_tree_indentation_patterns_boxes_and_footer() {
    let tree = simple_tree();
    let mut opts = RenderOptions::new(ObsId(17), Mode::Background);
    opts.elapsed_secs = 12.4;
    opts.frame = Some(FrameGeometry {
        origin_x: 0,
        origin_y: 0,
        scale_x: 1.0,
        scale_y: 1.0,
        width: 1280,
        height: 720,
    });
    opts.notes = vec![
        "last action \"invoke e7\" ok".to_owned(),
        "settled in 120 ms".to_owned(),
    ];
    opts.errors = vec!["line 3 \"clik 10 10\": unknown action \"clik\"".to_owned()];
    opts.user = Some("kaydet ve kapat".to_owned());

    let expected = concat!(
        "[obs 17 t=12.40s] mode=background target=\"Notepad\" window=\"Untitled - Notepad\" focus=e4\n",
        "screen 1280x720 (frame attached)\n",
        "e1 window \"Untitled - Notepad\" @ 0,0,1280,720\n",
        " e2 menubar \"Application\" @ 0,30,1280,30\n",
        "  e3 menuitem \"File\" [expand] @ 0,30,40,30\n",
        " e4 document \"Text editor\" value=\"Hello\" [set,focus] @ 0,60,1280,640\n",
        " e9 button \"Close\" [invoke] @ 1235,0,45,30\n",
        "notes: last action \"invoke e7\" ok, settled in 120 ms\n",
        "errors: line 3 \"clik 10 10\": unknown action \"clik\"\n",
        "user: \"kaydet ve kapat\"",
    );
    assert_eq!(render(&tree, &opts), expected);
}

#[test]
fn pattern_order_is_canonical() {
    let mut button = node(1, 0, "button", "All");
    button.patterns = vec![
        Pattern::Focus,
        Pattern::Scroll,
        Pattern::Invoke,
        Pattern::Select,
        Pattern::Toggle,
        Pattern::Set,
        Pattern::Expand,
    ];
    let tree = UiTree {
        nodes: vec![button],
        ..UiTree::default()
    };
    let out = render(&tree, &RenderOptions::default());
    assert!(
        out.ends_with("e1 button \"All\" [invoke,set,toggle,expand,select,scroll,focus]"),
        "unexpected output: {out}"
    );
}

#[test]
fn password_value_is_always_hidden() {
    let mut password = node(1, 1, "edit", "Password");
    password.is_password = true;
    password.value = Some("hunter2".to_owned());
    password.patterns = vec![Pattern::Set, Pattern::Focus];

    let mut empty_password = node(2, 1, "edit", "PIN");
    empty_password.is_password = true;

    let mut container = node(3, 0, "window", "Login");
    container.enabled = true;

    let tree = UiTree {
        nodes: vec![container, password, empty_password],
        ..UiTree::default()
    };
    let out = render(&tree, &RenderOptions::default());
    assert!(
        out.contains(" e1 edit \"Password\" value=<hidden> [set,focus]"),
        "{out}"
    );
    assert!(out.contains(" e2 edit \"PIN\" value=<hidden>"), "{out}");
    assert!(!out.contains("hunter2"), "password leaked: {out}");
}

#[test]
fn collapses_unnamed_single_child_panes_and_groups() {
    // window -> unnamed pane -> unnamed group -> button (all single-child containers collapse)
    let window = node(1, 0, "window", "App");
    let pane = node(2, 1, "pane", "");
    let group = node(3, 2, "group", "");
    let button = node(4, 3, "button", "OK");
    let tree = UiTree {
        nodes: vec![window, pane, group, button],
        ..UiTree::default()
    };
    let out = render(&tree, &RenderOptions::default());
    assert_eq!(
        out,
        concat!(
            "[obs 0 t=0.00s] mode=background target=\"\" window=\"\"\n",
            "no frame\n",
            "e1 window \"App\"\n",
            " e4 button \"OK\"",
        )
    );
    assert!(!out.contains("e2"), "{out}");
    assert!(!out.contains("e3"), "{out}");
}

#[test]
fn keeps_unnamed_pane_with_multiple_children_and_drops_empty_pane() {
    let window = node(1, 0, "window", "App");
    let pane = node(2, 1, "pane", "");
    let ok = node(3, 2, "button", "OK");
    let cancel = node(4, 2, "button", "Cancel");
    let empty = node(5, 1, "group", "");
    let tree = UiTree {
        nodes: vec![window, pane, ok, cancel, empty],
        ..UiTree::default()
    };
    let out = render(&tree, &RenderOptions::default());
    assert_eq!(
        out,
        concat!(
            "[obs 0 t=0.00s] mode=background target=\"\" window=\"\"\n",
            "no frame\n",
            "e1 window \"App\"\n",
            " e2 pane \"\"\n",
            "  e3 button \"OK\"\n",
            "  e4 button \"Cancel\"",
        )
    );
}

#[test]
fn skips_offscreen_subtrees_and_meaningless_disabled_leaves() {
    let window = node(1, 0, "window", "App");
    let mut offscreen = node(2, 1, "pane", "Hidden");
    offscreen.offscreen = true;
    let hidden_child = node(3, 2, "button", "Never");
    let mut disabled_leaf = node(4, 1, "text", "");
    disabled_leaf.enabled = false;
    let mut disabled_named = node(5, 1, "button", "Disabled");
    disabled_named.enabled = false;
    let mut disabled_with_pattern = node(6, 1, "button", "");
    disabled_with_pattern.enabled = false;
    disabled_with_pattern.patterns = vec![Pattern::Invoke];

    let tree = UiTree {
        nodes: vec![
            window,
            offscreen,
            hidden_child,
            disabled_leaf,
            disabled_named,
            disabled_with_pattern,
        ],
        ..UiTree::default()
    };
    let out = render(&tree, &RenderOptions::default());
    assert_eq!(
        out,
        concat!(
            "[obs 0 t=0.00s] mode=background target=\"\" window=\"\"\n",
            "no frame\n",
            "e1 window \"App\"\n",
            " e5 button \"Disabled\"\n",
            " e6 button \"\" [invoke]",
        )
    );
}

#[test]
fn truncates_long_values_at_200_chars_and_escapes_control_chars() {
    let long = "a".repeat(205);
    let mut edit = node(1, 0, "document", "Text");
    edit.value = Some(long);

    let mut multiline = node(2, 1, "edit", "Notes");
    multiline.value = Some("line1\nline2\t\"quoted\"\\end".to_owned());

    let tree = UiTree {
        nodes: vec![edit, multiline],
        ..UiTree::default()
    };
    let out = render(&tree, &RenderOptions::default());
    let expected_long = format!(" value=\"{}{}…\"", "a".repeat(200), "");
    assert!(
        out.contains(&format!("e1 document \"Text\"{expected_long}")),
        "{out}"
    );
    assert!(
        out.contains(" e2 edit \"Notes\" value=\"line1\\nline2\\t\\\"quoted\\\"\\\\end\""),
        "{out}"
    );
}

#[test]
fn truncates_at_max_elements_with_remaining_count_and_parent() {
    let window = node(1, 0, "window", "App");
    let pane = node(2, 1, "list", "Items");
    let a = node(3, 2, "listitem", "A");
    let b = node(4, 2, "listitem", "B");
    let c = node(5, 2, "listitem", "C");
    let tree = UiTree {
        nodes: vec![window, pane, a, b, c],
        ..UiTree::default()
    };
    let opts = RenderOptions {
        max_elements: 3,
        ..RenderOptions::default()
    };
    let out = render(&tree, &opts);
    assert_eq!(
        out,
        concat!(
            "[obs 0 t=0.00s] mode=background target=\"\" window=\"\"\n",
            "no frame\n",
            "e1 window \"App\"\n",
            " e2 list \"Items\"\n",
            "  e3 listitem \"A\"\n",
            "  … 2 more under e2",
        )
    );
}

#[test]
fn truncates_at_max_depth_with_remaining_count_under_parent() {
    let window = node(1, 0, "window", "App");
    let pane = node(2, 1, "list", "Items");
    let a = node(3, 2, "listitem", "A");
    let b = node(4, 2, "listitem", "B");
    let tree = UiTree {
        nodes: vec![window, pane, a, b],
        ..UiTree::default()
    };
    let opts = RenderOptions {
        max_depth: 1,
        ..RenderOptions::default()
    };
    let out = render(&tree, &opts);
    assert_eq!(
        out,
        concat!(
            "[obs 0 t=0.00s] mode=background target=\"\" window=\"\"\n",
            "no frame\n",
            "e1 window \"App\"\n",
            " e2 list \"Items\"\n",
            "  … 2 more under e2",
        )
    );
}

#[test]
fn no_frame_omits_boxes_and_maps_boxes_through_frame_geometry() {
    let mut button = node(1, 0, "button", "Go");
    button.bounds = Some(Rect::new(150, 100, 100, 50));
    let tree = UiTree {
        nodes: vec![button],
        ..UiTree::default()
    };

    let no_frame = render(&tree, &RenderOptions::default());
    assert!(no_frame.contains("no frame"), "{no_frame}");
    assert!(!no_frame.contains(" @ "), "{no_frame}");

    // Scaled capture: origin (50, 20), half-size frame (2 screen px per frame px).
    let opts = RenderOptions {
        frame: Some(FrameGeometry {
            origin_x: 50,
            origin_y: 20,
            scale_x: 2.0,
            scale_y: 2.0,
            width: 640,
            height: 360,
        }),
        ..RenderOptions::default()
    };
    let framed = render(&tree, &opts);
    assert!(
        framed.contains("screen 640x360 (frame attached)"),
        "{framed}"
    );
    assert!(
        framed.ends_with("e1 button \"Go\" @ 50,40,50,25"),
        "{framed}"
    );
}

#[test]
fn frame_marks_maps_visible_elements_to_frame_pixels_and_skips_unbounded_or_hidden_ones() {
    let mut window = node(1, 0, "window", "App");
    window.bounds = Some(Rect::new(100, 50, 400, 300));
    let mut button = node(2, 1, "button", "Go");
    button.bounds = Some(Rect::new(140, 70, 80, 40));
    let mut offscreen = node(3, 1, "button", "Hidden");
    offscreen.offscreen = true;
    offscreen.bounds = Some(Rect::new(140, 200, 80, 40));
    let text = node(4, 1, "text", "Label");
    let mut unnamed = node(5, 1, "pane", "");
    unnamed.bounds = Some(Rect::new(0, 0, 10, 10));
    let mut disabled = node(6, 1, "button", "");
    disabled.enabled = false;
    disabled.bounds = Some(Rect::new(0, 0, 10, 10));
    let tree = UiTree {
        nodes: vec![window, button, offscreen, text, unnamed, disabled],
        ..UiTree::default()
    };

    // No frame: nothing to mark.
    assert!(frame_marks(&tree, &RenderOptions::default()).is_empty());

    // Scaled capture: origin (50, 20), half-size frame (2 screen px per frame px).
    let opts = RenderOptions {
        frame: Some(FrameGeometry {
            origin_x: 50,
            origin_y: 20,
            scale_x: 2.0,
            scale_y: 2.0,
            width: 640,
            height: 360,
        }),
        ..RenderOptions::default()
    };
    assert_eq!(
        frame_marks(&tree, &opts),
        vec![
            FrameMark {
                el: el(1),
                rect: Rect::new(25, 15, 200, 150),
            },
            FrameMark {
                el: el(2),
                rect: Rect::new(45, 25, 40, 20),
            },
        ]
    );
}

#[test]
fn frame_marks_respects_the_element_cap_like_the_observation_text() {
    let window = node(1, 0, "window", "App");
    let mut go = node(2, 1, "button", "Go");
    go.bounds = Some(Rect::new(10, 10, 20, 20));
    let unbounded = node(3, 1, "text", "Label");
    let mut later = node(4, 1, "button", "Later");
    later.bounds = Some(Rect::new(40, 10, 20, 20));
    let tree = UiTree {
        nodes: vec![window, go, unbounded, later],
        ..UiTree::default()
    };
    let opts = RenderOptions {
        frame: Some(FrameGeometry {
            origin_x: 0,
            origin_y: 0,
            scale_x: 1.0,
            scale_y: 1.0,
            width: 100,
            height: 100,
        }),
        max_elements: 2,
        ..RenderOptions::default()
    };
    // e1 (no bounds) and e2 (mark) fill the two slots; e3/e4 are truncated like in the text.
    assert_eq!(
        frame_marks(&tree, &opts),
        vec![FrameMark {
            el: el(2),
            rect: Rect::new(10, 10, 20, 20),
        }]
    );
    let text = render(&tree, &opts);
    assert!(text.contains("e1 window \"App\""), "{text}");
    assert!(text.contains(" e2 button \"Go\""), "{text}");
    assert!(!text.contains("e3"), "{text}");
    assert!(!text.contains("e4"), "{text}");
    assert!(text.contains("… 2 more under e1"), "{text}");
}

#[test]
fn long_user_text_and_titles_are_escaped() {
    let mut window = node(1, 0, "window", "a \"title\"\nline");
    window.focused = true;
    let tree = UiTree {
        nodes: vec![window],
        window_title: "a \"title\"\nline".to_owned(),
        process_name: "proc.exe".to_owned(),
        ..UiTree::default()
    };
    let mut opts = RenderOptions::new(ObsId(2), Mode::Drive);
    opts.target = Some("custom \"target\"".to_owned());
    opts.user = Some("say \"hi\"\nnow".to_owned());
    let out = render(&tree, &opts);
    assert_eq!(
        out,
        concat!(
            "[obs 2 t=0.00s] mode=drive target=\"custom \\\"target\\\"\" window=\"a \\\"title\\\"\\nline\" focus=e1\n",
            "no frame\n",
            "e1 window \"a \\\"title\\\"\\nline\"\n",
            "user: \"say \\\"hi\\\"\\nnow\"",
        )
    );
}

#[test]
fn diff_lists_added_changed_and_removed_elements() {
    let before = simple_tree();
    let mut after = simple_tree();
    after.nodes[3].value = Some("Hello world".to_owned());
    after.nodes.remove(2); // File menu item gone
    let mut saved = node(12, 1, "text", "Saved");
    saved.bounds = Some(Rect::new(0, 700, 100, 20));
    after.nodes.push(saved);
    after.focus = Some(2);
    let opts = RenderOptions {
        obs_id: ObsId(18),
        notes: vec!["last action \"type\" ok".to_owned()],
        ..RenderOptions::default()
    };
    let text = render_observation_diff(&before, &after, &opts).expect("small diff");
    let body: Vec<&str> = text.lines().skip(2).collect();
    assert_eq!(
        body,
        [
            "changes since the previous observation:",
            "~  e4 document \"Text editor\" value=\"Hello world\" [set,focus]",
            "+  e12 text \"Saved\"",
            "- e3",
            "notes: last action \"type\" ok",
        ],
        "{text}"
    );
}

#[test]
fn diff_falls_back_to_full_when_large_or_another_window() {
    let before = simple_tree();
    let opts = RenderOptions::default();
    let same = render_observation_diff(&before, &before, &opts).unwrap();
    assert!(same.contains("no element changes"), "{same}");
    let mut other = simple_tree();
    other.hwnd = 2;
    assert!(render_observation_diff(&before, &other, &opts).is_none());
    let mut renamed = simple_tree();
    for node in &mut renamed.nodes {
        node.name.push_str(" (2)");
    }
    assert!(
        render_observation_diff(&before, &renamed, &opts).is_none(),
        "everything changed"
    );
}
