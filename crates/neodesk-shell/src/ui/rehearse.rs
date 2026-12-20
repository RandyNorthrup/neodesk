// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Drawing a hidden surface's widgets offscreen, so its first showing costs what a later one does.
//!
//! A surface's first frames in a process pay for first uses: Pango's glyphs and metrics, the renderer's glyph and
//! icon textures, and the GL pipelines of each way the renderer draws its parts (~25 ms each on Mesa). [`draw`]
//! draws a widget tree as its widgets would draw themselves, through the window's renderer, so those are paid while
//! nothing waits. GTK draws a widget only while its window is on screen; these are GTK's own CSS box and text
//! drawing entry points (deprecated for widgets, which draw themselves), which give the same render nodes.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use super::warmup::Step;

const CLIPS: [Clip; 3] = [Clip::None, Clip::Straight, Clip::Round];
const DAMAGES: usize = 6;
/// A part of a drawing drawn on its own before the drawing's first view: the renderer makes its GL programs as it
/// first draws a kind of node (3 to 8 ms each on the owner's machine), so a first view that met them all at once
/// held the main loop for 30 to 45 ms (the key OSD's card, the switcher's views).
const PARTS_PER_STEP: usize = 1;

/// Draw `node` (the part of it in `view`) offscreen through `renderer`, so what that makes is made. Every drawing ahead
/// goes through here: one that cannot be drawn ([`drawable`]) is left out.
pub fn ahead(renderer: &gtk::gsk::Renderer, node: &gtk::gsk::RenderNode, view: Option<&gtk::graphene::Rect>) {
    if drawable(renderer, node, view) {
        let _ = renderer.render_texture(node, view);
    }
}

/// Whether GTK makes a texture of `node` (or `view`): it makes none of a view that covers no pixel, nor through a
/// renderer whose surface is gone (its output was unplugged or changed while the start-up work ran), and the bindings
/// end the process on the texture that is not there.
fn drawable(renderer: &gtk::gsk::Renderer, node: &gtk::gsk::RenderNode, view: Option<&gtk::graphene::Rect>) -> bool {
    let bounds = view.copied().unwrap_or_else(|| node.bounds());
    renderer.is_realized() && bounds.width() > 0.0 && bounds.height() > 0.0
}

/// Draw `root` (laid out and allocated, in a hidden window) and what is inside it through `renderer`: plain, cut
/// straight and cut round (the renderer has a pipeline for each way an operation is clipped), through damage
/// windows that leave each part whole or cut it (as a frame that redraws only what changed), at every monitor's
/// scale.
pub fn draw(renderer: &gtk::gsk::Renderer, root: &impl IsA<gtk::Widget>, what: &'static str) {
    let always: Rc<dyn Fn() -> bool> = Rc::new(|| true);
    for step in steps(renderer, root, &always, what) {
        step();
    }
}

/// [`draw`] as steps of one drawing each, for [`super::warmup`]; each step does nothing once `wanted` says no
/// (the surface was opened for real meanwhile). `root` must stay as it is until the last step has run; `what` names it
/// in the steps' trace lines.
pub fn steps(
    renderer: &gtk::gsk::Renderer,
    root: &impl IsA<gtk::Widget>,
    wanted: &Rc<dyn Fn() -> bool>,
    what: &'static str,
) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    for clip in CLIPS {
        let node: Rc<RefCell<Option<gtk::gsk::RenderNode>>> = Rc::default();
        for index in 0..DAMAGES {
            let (renderer, root, node, wanted) =
                (renderer.clone(), root.as_ref().clone(), Rc::clone(&node), Rc::clone(wanted));
            steps.push(Box::new(move || {
                super::warmup::name(format!("{what} drawn ahead: {clip:?} clip, view {index}"));
                if !wanted() {
                    return;
                }
                if index == 0 {
                    // made now, drawn in the steps after: first its parts one by one, then this view
                    let made = drawing(&root, clip);
                    node.replace(made.clone());
                    super::warmup::name(format!("{what} drawn ahead: {clip:?} clip, made"));
                    let mut first: Vec<Step> = Vec::new();
                    for (number, part) in made.as_ref().map_or_default(parts).into_iter().enumerate() {
                        let (renderer, wanted) = (renderer.clone(), Rc::clone(&wanted));
                        first.push(super::warmup::named(
                            format!("{what} drawn ahead: {clip:?} clip, part {number}"),
                            move || {
                                if wanted() {
                                    ahead(&renderer, &part, None);
                                }
                            },
                        ));
                    }
                    let (renderer, node, wanted) = (renderer.clone(), Rc::clone(&node), Rc::clone(&wanted));
                    first.push(super::warmup::named(format!("{what} drawn ahead: {clip:?} clip, view 0"), move || {
                        if let Some(drawn) = node.borrow().clone().filter(|_| wanted()) {
                            ahead(&renderer, &drawn, damages(&drawn.bounds())[0].as_ref());
                        }
                    }));
                    super::warmup::next(first);
                    return;
                }
                let Some(drawn) = node.borrow().clone() else { return };
                let view = damages(&drawn.bounds())[index];
                ahead(&renderer, &drawn, view.as_ref());
            }));
        }
    }
    steps
}

/// The parts of a drawing to draw on its own, each as it lies in the drawing (under its scale): the children of each
/// scale's drawing, in groups of [`PARTS_PER_STEP`].
fn parts(drawing: &gtk::gsk::RenderNode) -> Vec<gtk::gsk::RenderNode> {
    let mut found = Vec::new();
    let tops: Vec<gtk::gsk::RenderNode> = drawing
        .downcast_ref::<gtk::gsk::ContainerNode>()
        .map_or_else(|| vec![drawing.clone()], |c| (0..c.n_children()).map(|i| c.child(i)).collect());
    for top in tops {
        let Some(scaled) = top.downcast_ref::<gtk::gsk::TransformNode>() else {
            found.push(top);
            continue;
        };
        let transform = scaled.transform();
        let inside = scaled.child();
        let children: Vec<gtk::gsk::RenderNode> = inside
            .downcast_ref::<gtk::gsk::ContainerNode>()
            .map_or_else(|| vec![inside.clone()], |c| (0..c.n_children()).map(|i| c.child(i)).collect());
        for group in children.chunks(PARTS_PER_STEP) {
            let part = gtk::gsk::ContainerNode::new(group);
            found.push(gtk::gsk::TransformNode::new(part, Some(&transform)).upcast());
        }
    }
    // a part that covers no pixel (an empty box) has nothing to draw: GTK renders no texture for it
    found.retain(|part| {
        let bounds = part.bounds();
        bounds.width() > 0.0 && bounds.height() > 0.0
    });
    found
}

/// `root` and what is inside it, cut by `clip`, at every monitor's scale.
fn drawing(root: &gtk::Widget, clip: Clip) -> Option<gtk::gsk::RenderNode> {
    let snapshot = gtk::Snapshot::new();
    for scale in monitor_scales(&root.display()) {
        snapshot.save();
        #[allow(clippy::cast_precision_loss)] // a monitor's scale factor
        let factor = scale as f32;
        snapshot.scale(factor, factor);
        draw_window_background(root, &snapshot);
        draw_widgets(root, root, &snapshot, scale, clip);
        snapshot.restore();
    }
    snapshot.to_node()
}

/// The background of the window `root` is in, under `root` (the window's own CSS: a full-screen surface's tint).
#[allow(deprecated)] // the style context: see the module's comment
fn draw_window_background(root: &gtk::Widget, snapshot: &gtk::Snapshot) {
    let Some(window) = root.root().and_downcast::<gtk::Window>() else { return };
    let Some(bounds) = root.compute_bounds(root) else { return };
    let (x, y) = (f64::from(bounds.x()), f64::from(bounds.y()));
    snapshot.render_background(&window.style_context(), x, y, f64::from(bounds.width()), f64::from(bounds.height()));
}

/// The parts of a drawing a frame may redraw: each quarter (together all of it: every part drawn, those inside a
/// quarter whole, those across its edges cut; one drawing of all of it took 50 to 70 ms on the owner's machine at
/// scale 2, too long to hold a key up for), its middle clear of the corners, and a band across it.
fn damages(bounds: &gtk::graphene::Rect) -> [Option<gtk::graphene::Rect>; DAMAGES] {
    let (x, y, width, height) = (bounds.x(), bounds.y(), bounds.width(), bounds.height());
    let (half_w, half_h) = (width * 0.5, height * 0.5);
    [
        Some(gtk::graphene::Rect::new(x, y, half_w, half_h)),
        Some(gtk::graphene::Rect::new(x + half_w, y, half_w, half_h)),
        Some(gtk::graphene::Rect::new(x, y + half_h, half_w, half_h)),
        Some(gtk::graphene::Rect::new(x + half_w, y + half_h, half_w, half_h)),
        Some(gtk::graphene::Rect::new(x + width * 0.3, y + height * 0.3, width * 0.4, height * 0.4)),
        Some(gtk::graphene::Rect::new(x, y + height * 0.35, width, height * 0.3)),
    ]
}

/// Every monitor's integer scale, once each.
fn monitor_scales(display: &gtk::gdk::Display) -> Vec<i32> {
    let monitors = display.monitors();
    let mut found: Vec<i32> = (0..monitors.n_items())
        .filter_map(|i| monitors.item(i).and_downcast::<gtk::gdk::Monitor>())
        .map(|m| m.scale_factor())
        .collect();
    found.sort_unstable();
    found.dedup();
    if found.is_empty() {
        found.push(1);
    }
    found
}

/// How [`draw_widgets`] cuts each part it draws.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Clip {
    None,
    Straight,
    Round,
}

/// Draw `widget` and what is inside it into `snapshot`, offset as they sit in `origin`, as their own drawing does:
/// each CSS box's background, shadows and border, the labels' text and the images' symbolic icons in their CSS
/// colours.
///
/// GTK draws a widget only while its window is on screen, and the card's is not until a key; these are GTK's own
/// CSS box and text drawing (deprecated for widgets, which draw themselves) giving the same render nodes offscreen.
#[allow(deprecated)] // gtk_snapshot_render_* and the style context: see above
fn draw_widgets(widget: &gtk::Widget, origin: &gtk::Widget, snapshot: &gtk::Snapshot, scale: i32, clip: Clip) {
    // its own flags: the window is hidden, so none of its widgets counts as visible on screen
    if !widget.get_visible() || !widget.is_child_visible() {
        return;
    }
    let Some(bounds) = widget.compute_bounds(origin) else { return };
    let (x, y) = (f64::from(bounds.x()), f64::from(bounds.y()));
    let (width, height) = (f64::from(bounds.width()), f64::from(bounds.height()));
    let context = widget.style_context();
    #[allow(clippy::cast_possible_truncation)] // a radius in logical pixels
    let radius = (width.min(height) / 2.0) as f32;
    match clip {
        Clip::None => snapshot.push_clip(&bounds), // contains the part: the renderer drops it
        Clip::Straight => snapshot.push_clip(&bounds.inset_r(1.0, 1.0)),
        Clip::Round => snapshot.push_rounded_clip(&gtk::gsk::RoundedRect::from_rect(bounds, radius)),
    }
    snapshot.render_background(&context, x, y, width, height);
    snapshot.render_frame(&context, x, y, width, height);
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        snapshot.render_layout(&context, x, y, &label.layout());
    }
    if let Some(picture) = widget.downcast_ref::<gtk::Picture>()
        && let Some(paintable) = picture.paintable()
    {
        snapshot.save();
        #[allow(clippy::cast_possible_truncation)] // positions in logical pixels
        snapshot.translate(&gtk::graphene::Point::new(x as f32, y as f32));
        paintable.snapshot(snapshot, width, height);
        snapshot.restore();
    }
    if let Some(image) = widget.downcast_ref::<gtk::Image>()
        && let Some(name) = image.icon_name()
    {
        #[allow(clippy::cast_possible_truncation)] // an icon's size in logical pixels
        let size = width.min(height) as i32;
        let icon = gtk::IconTheme::for_display(&widget.display()).lookup_icon(
            &name,
            &[],
            size,
            scale,
            widget.direction(),
            gtk::IconLookupFlags::empty(),
        );
        let colour = context.color();
        snapshot.save();
        #[allow(clippy::cast_possible_truncation)] // positions in logical pixels
        snapshot.translate(&gtk::graphene::Point::new(x as f32, y as f32));
        icon.snapshot_symbolic(snapshot, width, height, &[colour, colour, colour, colour]);
        snapshot.restore();
    }
    snapshot.pop();
    let mut child = widget.first_child();
    while let Some(inside) = child {
        draw_widgets(&inside, origin, snapshot, scale, clip);
        child = inside.next_sibling();
    }
}

#[cfg(test)]
mod tests {
    use gtk::prelude::*;

    use super::{damages, drawable, parts};

    #[test]
    fn nothing_is_drawn_through_a_renderer_whose_surface_is_gone() {
        let node = gtk::gsk::ColorNode::new(&gtk::gdk::RGBA::WHITE, &gtk::graphene::Rect::new(0.0, 0.0, 1.0, 1.0));
        let renderer = gtk::gsk::CairoRenderer::new(); // not realized, as once its surface has gone
        assert!(!drawable(renderer.upcast_ref(), node.upcast_ref(), None));
    }

    #[test]
    fn a_drawing_is_drawn_first_in_parts_each_under_its_scale() {
        let colour = |x: f32| {
            gtk::gsk::ColorNode::new(&gtk::gdk::RGBA::WHITE, &gtk::graphene::Rect::new(x, 0.0, 1.0, 1.0)).upcast()
        };
        let scale = gtk::gsk::Transform::new().scale(2.0, 2.0);
        let empty: gtk::gsk::RenderNode = gtk::gsk::ContainerNode::new(&[]).upcast();
        let inside = gtk::gsk::ContainerNode::new(&[colour(0.0), empty, colour(1.0), colour(2.0)]);
        let scaled: gtk::gsk::RenderNode = gtk::gsk::TransformNode::new(inside, Some(&scale)).upcast();
        let drawing: gtk::gsk::RenderNode = gtk::gsk::ContainerNode::new(&[scaled]).upcast();
        let found = parts(&drawing);
        assert_eq!(found.len(), 3, "a part a child of the scale's drawing, none for one that covers no pixel");
        for (index, part) in found.iter().enumerate() {
            let part = part.downcast_ref::<gtk::gsk::TransformNode>().expect("under its scale");
            assert_eq!(part.transform().to_2d(), scale.to_2d(), "at the drawing's scale");
            #[allow(clippy::cast_precision_loss)] // three parts
            let x = index as f32 * 2.0;
            assert_eq!(part.bounds().x(), x, "part {index} is the drawing's own child, in its place");
        }
    }

    #[test]
    fn the_quarters_cover_the_drawing_exactly_and_no_view_is_a_whole_drawing() {
        let bounds = gtk::graphene::Rect::new(10.0, 20.0, 2560.0, 1600.0);
        let views: Vec<gtk::graphene::Rect> = damages(&bounds).iter().flatten().copied().collect();
        assert_eq!(views.len(), damages(&bounds).len(), "every view is a part, never the whole drawing");
        let quarters = &views[..4];
        let area: f32 = quarters.iter().map(|q| q.width() * q.height()).sum();
        assert!((area - 2560.0 * 1600.0).abs() < 1.0, "the quarters add up to the drawing");
        let union = quarters.iter().skip(1).fold(quarters[0], |all, q| all.union(q));
        assert_eq!((union.x(), union.y(), union.width(), union.height()), (10.0, 20.0, 2560.0, 1600.0));
        assert!(views.iter().all(|v| v.width() * v.height() <= 0.3 * 2560.0 * 1600.0 + 1.0), "none over 30 %");
    }
}
