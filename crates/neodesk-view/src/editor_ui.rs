// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Inline frosted-glass Markup, Crop, Save, and Share UI controls for `neodesk-view`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::editor::{CropAspect, EditTool, EditorState, MARKUP_COLORS, STROKE_SIZES};

/// Callbacks invoked by editor toolbar and Share menu buttons.
pub struct EditorHooks {
    /// Triggered whenever markup or crop preview state changes and the overlay must repaint.
    pub redraw: Box<dyn Fn()>,
    /// Triggered when the user clicks Apply Crop.
    pub apply_crop: Box<dyn Fn()>,
    /// Triggered when the user clicks Save (`overwrite = true`) or Save Copy (`overwrite = false`).
    pub save: Box<dyn Fn(bool)>,
    /// Triggered when the user clicks Copy Image.
    pub copy_image: Box<dyn Fn()>,
    /// Triggered when the user clicks Copy File Path.
    pub copy_path: Box<dyn Fn()>,
    /// Triggered when the user clicks Open in Editor (GIMP / external editor).
    pub open_editor: Box<dyn Fn()>,
    /// Triggered when the user clicks Show in File Explorer.
    pub reveal: Box<dyn Fn()>,
}

/// Constructed inline editor toolbar widgets (wrapped in a `gtk::Revealer`).
pub struct EditorBar {
    /// Top-level revealer tucked cleanly below the header bar.
    pub revealer: gtk::Revealer,
    /// Apply Crop button (enabled only when a valid crop rectangle exists).
    pub apply_crop_btn: gtk::Button,
    /// Undo button.
    pub undo_btn: gtk::Button,
    /// Redo button.
    pub redo_btn: gtk::Button,
    /// Save button.
    pub save_btn: gtk::Button,
}

impl EditorBar {
    /// Synchronize button sensitivity from `state`.
    pub fn sync(&self, state: &EditorState) {
        self.apply_crop_btn.set_sensitive(state.crop.is_some_and(crate::editor::NormRect::is_valid));
        self.undo_btn.set_sensitive(!state.annotations.is_empty());
        self.redo_btn.set_sensitive(!state.redo_stack.is_empty());
        self.save_btn.set_sensitive(state.has_changes());
    }
}

/// Build the frosted-glass Share popover attached to the header bar's Share button.
#[must_use]
pub fn build_share_button(hooks: &Rc<EditorHooks>) -> gtk::MenuButton {
    let menu_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
    menu_box.add_css_class("viewer-share-menu");

    let pop = gtk::Popover::builder().child(&menu_box).build();
    let add_item = |icon: &str, label: &str, action: Box<dyn Fn()>| {
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        row.append(&gtk::Image::from_icon_name(icon));
        row.append(&gtk::Label::builder().label(label).halign(gtk::Align::Start).hexpand(true).build());
        let btn = gtk::Button::builder().child(&row).css_classes(["share-item"]).build();
        btn.update_property(&[gtk::accessible::Property::Label(label)]);
        let p = pop.clone();
        btn.connect_clicked(move |_| {
            p.popdown();
            action();
        });
        menu_box.append(&btn);
    };

    let h = Rc::clone(hooks);
    add_item("edit-copy-symbolic", "Copy Image", Box::new(move || (h.copy_image)()));
    let h = Rc::clone(hooks);
    add_item("insert-link-symbolic", "Copy File Path", Box::new(move || (h.copy_path)()));
    let h = Rc::clone(hooks);
    add_item("document-save-as-symbolic", "Save Copy", Box::new(move || (h.save)(false)));
    let h = Rc::clone(hooks);
    add_item("applications-graphics-symbolic", "Open in Editor", Box::new(move || (h.open_editor)()));
    let h = Rc::clone(hooks);
    add_item("folder-open-symbolic", "Show in File Explorer", Box::new(move || (h.reveal)()));

    let share = gtk::MenuButton::builder()
        .icon_name("emblem-shared-symbolic")
        .tooltip_text("Share Image")
        .popover(&pop)
        .focusable(false)
        .build();
    share.update_property(&[gtk::accessible::Property::Label("Share image")]);
    share
}

/// Build the collapsible inline Markup, Crop, and Save toolbar.
#[must_use]
pub fn build_editor_bar(state: &Rc<RefCell<EditorState>>, hooks: &Rc<EditorHooks>) -> EditorBar {
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    strip.add_css_class("editor-bar");
    strip.set_halign(gtk::Align::Center);

    let aspect_box = build_aspect_selector(state);
    aspect_box.set_visible(false);
    append_tool_buttons(&strip, state, hooks, &aspect_box);
    strip.append(&aspect_box);
    strip.append(&build_color_swatches(state));
    strip.append(&build_stroke_selector(state));

    let (undo_btn, redo_btn, apply_crop_btn, save_btn, save_copy_btn) = build_action_buttons(state, hooks);
    for w in [&undo_btn, &redo_btn, &apply_crop_btn, &save_btn, &save_copy_btn] {
        strip.append(w);
    }

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&strip)
        .build();
    scroll.add_css_class("editor-bar-wrap");

    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .reveal_child(false)
        .child(&scroll)
        .build();
    EditorBar { revealer, apply_crop_btn, undo_btn, redo_btn, save_btn }
}

fn append_tool_buttons(
    strip: &gtk::Box,
    state: &Rc<RefCell<EditorState>>,
    hooks: &Rc<EditorHooks>,
    aspect_box: &gtk::Box,
) {
    let tool_buttons: Rc<RefCell<Vec<(EditTool, gtk::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    let tools = [
        (EditTool::Pen, "Pen", "Freehand Pen Markup"),
        (EditTool::Arrow, "Arrow", "Draw Arrow"),
        (EditTool::Rect, "Box", "Draw Highlight Box"),
        (EditTool::Redact, "Redact", "Privacy Redact Box"),
        (EditTool::Crop, "Crop", "Drag to Crop Image"),
    ];
    for (tool, label, tip) in tools {
        let btn = gtk::Button::builder().label(label).tooltip_text(tip).css_classes(["editor-tool"]).build();
        btn.update_property(&[gtk::accessible::Property::Label(tip)]);
        if tool == EditTool::Pen {
            btn.add_css_class("active-tool");
        }
        tool_buttons.borrow_mut().push((tool, btn.clone()));
        let st = Rc::clone(state);
        let list = Rc::clone(&tool_buttons);
        let abox = aspect_box.clone();
        let h = Rc::clone(hooks);
        btn.connect_clicked(move |_| {
            st.borrow_mut().tool = tool;
            abox.set_visible(tool == EditTool::Crop);
            for (t, b) in list.borrow().iter() {
                if *t == tool {
                    b.add_css_class("active-tool");
                } else {
                    b.remove_css_class("active-tool");
                }
            }
            (h.redraw)();
        });
        strip.append(&btn);
    }
}

fn build_action_buttons(
    state: &Rc<RefCell<EditorState>>,
    hooks: &Rc<EditorHooks>,
) -> (gtk::Button, gtk::Button, gtk::Button, gtk::Button, gtk::Button) {
    let undo_btn = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text("Undo Markup (Ctrl+Z)")
        .sensitive(false)
        .css_classes(["editor-tool"])
        .build();
    undo_btn.update_property(&[gtk::accessible::Property::Label("Undo markup")]);
    let redo_btn = gtk::Button::builder()
        .icon_name("edit-redo-symbolic")
        .tooltip_text("Redo Markup (Ctrl+Shift+Z)")
        .sensitive(false)
        .css_classes(["editor-tool"])
        .build();
    redo_btn.update_property(&[gtk::accessible::Property::Label("Redo markup")]);
    let apply_crop_btn = gtk::Button::builder()
        .label("Apply Crop")
        .tooltip_text("Apply Selected Crop")
        .sensitive(false)
        .css_classes(["editor-tool", "editor-accent"])
        .build();
    let save_btn = gtk::Button::builder()
        .label("Save")
        .tooltip_text("Save Changes to File (Ctrl+S)")
        .sensitive(false)
        .css_classes(["editor-tool", "editor-accent"])
        .build();
    let save_copy_btn = gtk::Button::builder()
        .label("Save Copy")
        .tooltip_text("Save Edited Copy Beside Original")
        .css_classes(["editor-tool"])
        .build();

    let (st, h) = (Rc::clone(state), Rc::clone(hooks));
    undo_btn.connect_clicked(move |_| {
        if st.borrow_mut().undo() {
            (h.redraw)();
        }
    });
    let (st, h) = (Rc::clone(state), Rc::clone(hooks));
    redo_btn.connect_clicked(move |_| {
        if st.borrow_mut().redo() {
            (h.redraw)();
        }
    });
    let h = Rc::clone(hooks);
    apply_crop_btn.connect_clicked(move |_| (h.apply_crop)());
    let h = Rc::clone(hooks);
    save_btn.connect_clicked(move |_| (h.save)(true));
    let h = Rc::clone(hooks);
    save_copy_btn.connect_clicked(move |_| (h.save)(false));
    (undo_btn, redo_btn, apply_crop_btn, save_btn, save_copy_btn)
}

fn build_aspect_selector(state: &Rc<RefCell<EditorState>>) -> gtk::Box {
    let bx = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    let aspects = [CropAspect::Free, CropAspect::Square, CropAspect::Wide16x9, CropAspect::Photo4x3];
    let btns: Rc<RefCell<Vec<(CropAspect, gtk::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for asp in aspects {
        let b = gtk::Button::builder().label(asp.label()).css_classes(["editor-tool"]).build();
        b.update_property(&[gtk::accessible::Property::Label(&format!("Crop aspect {}", asp.label()))]);
        if asp == CropAspect::Free {
            b.add_css_class("active-tool");
        }
        btns.borrow_mut().push((asp, b.clone()));
        let st = Rc::clone(state);
        let list = Rc::clone(&btns);
        b.connect_clicked(move |_| {
            st.borrow_mut().aspect = asp;
            for (a, btn) in list.borrow().iter() {
                if *a == asp {
                    btn.add_css_class("active-tool");
                } else {
                    btn.remove_css_class("active-tool");
                }
            }
        });
        bx.append(&b);
    }
    bx
}

fn build_color_swatches(state: &Rc<RefCell<EditorState>>) -> gtk::Box {
    let bx = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let btns: Rc<RefCell<Vec<(usize, gtk::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for (idx, (name, _, _, _)) in MARKUP_COLORS.iter().enumerate() {
        let cls = format!("swatch-{idx}");
        let b = gtk::Button::builder()
            .tooltip_text(*name)
            .valign(gtk::Align::Center)
            .css_classes(["editor-swatch", cls.as_str()])
            .build();
        b.update_property(&[gtk::accessible::Property::Label(&format!("Colour {name}"))]);
        if idx == 0 {
            b.add_css_class("active-swatch");
        }
        btns.borrow_mut().push((idx, b.clone()));
        let st = Rc::clone(state);
        let list = Rc::clone(&btns);
        b.connect_clicked(move |_| {
            st.borrow_mut().color_idx = idx;
            for (i, btn) in list.borrow().iter() {
                if *i == idx {
                    btn.add_css_class("active-swatch");
                } else {
                    btn.remove_css_class("active-swatch");
                }
            }
        });
        bx.append(&b);
    }
    bx
}

fn build_stroke_selector(state: &Rc<RefCell<EditorState>>) -> gtk::DropDown {
    let labels: Vec<&str> = STROKE_SIZES.iter().map(|(l, _)| *l).collect();
    let drop = gtk::DropDown::new(Some(gtk::StringList::new(&labels)), gtk::Expression::NONE);
    drop.set_selected(1);
    drop.update_property(&[gtk::accessible::Property::Label("Stroke thickness")]);
    let st = Rc::clone(state);
    drop.connect_selected_notify(move |dd| {
        st.borrow_mut().stroke_idx = usize::try_from(dd.selected()).unwrap_or(1);
    });
    drop
}
