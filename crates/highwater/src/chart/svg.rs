//! The parts that charts are made of. Every part has its light colors as attributes, so that a file
//! on its own works in every program, and a class, with which the HTML report changes the colors
//! for dark screens.
use super::geometry::{Axis, shorten, text_width};
use crate::markup::{Attribute, Markup};
use crate::ui::report::wrap;

pub const WIDTH: f64 = 720.0;
pub const MARGIN: f64 = 20.0;
pub const FONT_SIZE: f64 = 12.0;
pub const LINE_HEIGHT: f64 = 17.0;
/// Characters of the explanation that fit on one line.
const LINE_LENGTH: usize = 108;

/// Okabe and Ito, Color Universal Design, 2008. The order must not change: neighbors were checked
/// to be different for people with a color vision deficiency. `report.css` has the dark versions.
pub const COLORS: [&str; 6] = ["#0072B2", "#D55E00", "#009E73", "#CC79A7", "#E69F00", "#56B4E9"];

const FILLS: [&str; 6] = ["fill-1", "fill-2", "fill-3", "fill-4", "fill-5", "fill-6"];
const LINES: [&str; 6] = ["line-1", "line-2", "line-3", "line-4", "line-5", "line-6"];

pub const INK: &[Attribute] = &[("class", "ink"), ("fill", "#191919")];
pub const DIM: &[Attribute] = &[("class", "dim"), ("fill", "#5c5c5c")];
const SURFACE: &[Attribute] = &[("class", "surface"), ("fill", "#ffffff")];
const GRID: &[Attribute] = &[("class", "grid"), ("stroke", "#e7e7e7")];
const BASE: &[Attribute] = &[("class", "base"), ("stroke", "#c2c2c2")];
const REFERENCE: &[Attribute] =
    &[("class", "reference"), ("stroke", "#5c5c5c"), ("stroke-width", "1.5"), ("stroke-dasharray", "6 4")];
/// Keeps marks apart where they overlap.
const RING: &[Attribute] = &[("stroke", "#ffffff"), ("stroke-width", "1.5")];

/// Each color has its own shape, because color alone is not enough.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Circle,
    Square,
    Triangle,
    Diamond,
    Star,
    Cross,
}

pub const SHAPES: [Shape; 6] =
    [Shape::Circle, Shape::Square, Shape::Triangle, Shape::Diamond, Shape::Star, Shape::Cross];

impl Shape {
    /// Corners for a radius of 1. The shapes cover about the same area.
    fn corners(self) -> &'static [(f64, f64)] {
        match self {
            Shape::Circle => &[],
            Shape::Square => &[(-0.89, -0.89), (0.89, -0.89), (0.89, 0.89), (-0.89, 0.89)],
            Shape::Triangle => &[(0.0, -1.3), (1.2, 0.85), (-1.2, 0.85)],
            Shape::Diamond => &[(0.0, -1.3), (1.3, 0.0), (0.0, 1.3), (-1.3, 0.0)],
            Shape::Star => &[
                (0.0, -1.5),
                (0.4, -0.5),
                (1.43, -0.46),
                (0.61, 0.2),
                (0.88, 1.21),
                (0.0, 0.62),
                (-0.88, 1.21),
                (-0.61, 0.2),
                (-1.43, -0.46),
                (-0.4, -0.5),
            ],
            Shape::Cross => &[
                (-1.2, -0.75),
                (-0.75, -1.2),
                (0.0, -0.45),
                (0.75, -1.2),
                (1.2, -0.75),
                (0.45, 0.0),
                (1.2, 0.75),
                (0.75, 1.2),
                (0.0, 0.45),
                (-0.75, 1.2),
                (-1.2, 0.75),
                (-0.45, 0.0),
            ],
        }
    }

    fn path(self, (x, y): (f64, f64), radius: f64) -> String {
        if self == Shape::Circle {
            let (left, r, across) = (px(x - radius), px(radius), px(2.0 * radius));
            return format!("M{left} {}a{r} {r} 0 1 0 {across} 0a{r} {r} 0 1 0 -{across} 0z", px(y));
        }
        let corners: Vec<String> =
            self.corners().iter().map(|(dx, dy)| format!("{} {}", px(x + dx * radius), px(y + dy * radius))).collect();
        format!("M{}z", corners.join("L"))
    }
}

/// A position or length. Tenths of a pixel are fine enough and keep the files small.
fn px(v: f64) -> String {
    let text = format!("{v:.1}");
    let text = text.strip_suffix(".0").unwrap_or(&text);
    if text == "-0" { "0".into() } else { text.into() }
}

#[derive(Clone, Copy)]
pub enum Anchor {
    Start,
    Middle,
    End,
}

pub fn text(m: &mut Markup, (x, y): (f64, f64), anchor: Anchor, style: &[Attribute], text: &str) {
    let tag = m.tag("text").set("x", px(x)).set("y", px(y)).with(style);
    match anchor {
        Anchor::Start => tag,
        Anchor::Middle => tag.set("text-anchor", "middle"),
        Anchor::End => tag.set("text-anchor", "end"),
    }
    .text(text);
}

/// Like `text`, but cut to a width. The full text appears under the pointer.
pub fn short_text(m: &mut Markup, at: (f64, f64), width: f64, style: &[Attribute], full: &str) {
    let short = shorten(full, width, FONT_SIZE);
    if short == full {
        return text(m, at, Anchor::Start, style, full);
    }
    m.tag("text").set("x", px(at.0)).set("y", px(at.1)).with(style).holding(|m| {
        m.tag("title").text(full);
        m.text(short);
    });
}

fn line(m: &mut Markup, from: (f64, f64), to: (f64, f64), style: &[Attribute]) {
    let path = format!("M{} {}L{} {}", px(from.0), px(from.1), px(to.0), px(to.1));
    m.tag("path").set("d", path).with(style).empty();
}

pub fn reference(m: &mut Markup, from: (f64, f64), to: (f64, f64)) {
    line(m, from, to, REFERENCE);
}

/// How the marks of a series look.
#[derive(Clone, Copy)]
pub struct Look(pub usize);

impl Look {
    fn slot(self) -> usize {
        self.0 % COLORS.len()
    }

    pub fn stroke(self, m: &mut Markup, points: &[(f64, f64)], width: f64, opacity: f64) {
        let steps: Vec<String> = points.iter().map(|(x, y)| format!("{} {}", px(*x), px(*y))).collect();
        let tag = m.tag("path").set("d", format!("M{}", steps.join("L"))).set("class", LINES[self.slot()]);
        let tag = tag.set("fill", "none").set("stroke", COLORS[self.slot()]).set("stroke-width", width);
        let tag = tag.set("stroke-linejoin", "round").set("stroke-linecap", "round");
        if opacity < 1.0 { tag.set("stroke-opacity", opacity) } else { tag }.empty();
    }

    pub fn mark(self, m: &mut Markup, at: (f64, f64), radius: f64, shape: Shape) {
        let tag = m.tag("path").set("d", shape.path(at, radius)).set("class", FILLS[self.slot()]);
        tag.set("fill", COLORS[self.slot()]).with(RING).empty();
    }

    /// A bar around `middle`. Even the shortest one can be seen.
    pub fn bar(self, m: &mut Markup, (from, to): (f64, f64), middle: f64, height: f64, title: &str) {
        const SHORTEST: f64 = 2.0;
        let (top, bottom, to) = (px(middle - height / 2.0), px(middle + height / 2.0), to.max(from + SHORTEST));
        let path = format!("M{0} {top}L{1} {top}L{1} {bottom}L{0} {bottom}z", px(from), px(to));
        let tag = m.tag("path").set("d", path).set("class", FILLS[self.slot()]).set("fill", COLORS[self.slot()]);
        tag.holding(|m| m.tag("title").text(title));
    }

    /// One mark for every run. Runs beyond a number that nobody can point at share one element,
    /// which keeps thousands of them small, but gives up the text under the pointer.
    pub fn dots(self, m: &mut Markup, dots: &[Dot], radius: f64, shape: Shape) {
        const MOST_TITLES: usize = 200;
        let (class, color) = (FILLS[self.slot()], COLORS[self.slot()]);
        m.tag("g").set("class", class).set("fill", color).set("fill-opacity", 0.55).holding(|m| {
            if dots.len() > MOST_TITLES {
                let all: String = dots.iter().map(|d| shape.path(d.at, radius)).collect();
                return m.tag("path").set("d", all).empty();
            }
            for dot in dots {
                let tag = m.tag("path").set("class", "dot").set("d", shape.path(dot.at, radius));
                tag.holding(|m| m.tag("title").text(&dot.title));
            }
        });
    }
}

pub struct Dot {
    pub at: (f64, f64),
    pub title: String,
}

/// An empty circle around a mark.
pub fn halo(m: &mut Markup, (x, y): (f64, f64), radius: f64) {
    let path = Shape::Circle.path((x, y), radius);
    m.tag("path").set("d", path).with(&[("class", "halo"), ("fill", "none"), ("stroke", "#191919")]).empty();
}

/// Vertical lines at the ticks between `top` and `bottom`, with labels and a name below.
pub fn axis_below(m: &mut Markup, axis: &Axis, (top, bottom): (f64, f64), name: &str) {
    let ticks = axis.ticks();
    for (x, label) in &ticks {
        line(m, (*x, top), (*x, bottom), GRID);
        text(m, (*x, bottom + LINE_HEIGHT), Anchor::Middle, DIM, label);
    }
    let (left, right) = (ticks[0].0, ticks[ticks.len() - 1].0);
    line(m, (left, bottom), (right, bottom), BASE);
    text(m, ((left + right) / 2.0, bottom + 2.2 * LINE_HEIGHT), Anchor::Middle, DIM, name);
}

/// Horizontal lines at the ticks between `left` and `right`, with labels to the left.
pub fn axis_left(m: &mut Markup, axis: &Axis, (left, right): (f64, f64)) {
    for (y, label) in axis.ticks() {
        line(m, (left, y), (right, y), GRID);
        text(m, (left - 8.0, y + 4.0), Anchor::End, DIM, &label);
    }
}

/// Room that the labels of a vertical axis need.
pub fn labels_width(axis: &Axis) -> f64 {
    axis.ticks().iter().map(|t| text_width(&t.1, FONT_SIZE)).fold(0.0, f64::max) + 10.0
}

/// Names of the series in rows, or `None` for a name that is drawn as a `halo`. Gives the height.
pub fn legend(m: &mut Markup, top: f64, entries: &[(Option<Look>, String)]) -> f64 {
    const MARK: f64 = 16.0;
    const GAP: f64 = 22.0;
    const LONGEST: f64 = 300.0;
    let (mut x, mut y) = (MARGIN, top);
    for (look, name) in entries {
        let width = text_width(&shorten(name, LONGEST, FONT_SIZE), FONT_SIZE) + MARK;
        if x > MARGIN && x + width > WIDTH - MARGIN {
            (x, y) = (MARGIN, y + LINE_HEIGHT + 3.0);
        }
        let at = (x + 5.0, y - 4.0);
        match look {
            Some(look) => look.mark(m, at, 5.0, SHAPES[look.slot()]),
            None => halo(m, at, 5.0),
        }
        short_text(m, (x + MARK, y), LONGEST, INK, name);
        x += width + GAP;
    }
    y - top + LINE_HEIGHT
}

/// A chart with its title and an explanation of its marks. `draw` gets the first free line and
/// gives the end of what it drew. `id` must be unique in a report.
pub fn frame(id: &str, title: &str, explanation: &str, draw: impl FnOnce(&mut Markup, f64) -> f64) -> Markup {
    let lines = wrap(explanation, LINE_LENGTH);
    let mut content = Markup::default();
    content
        .tag("text")
        .set("x", MARGIN)
        .set("y", 26)
        .with(INK)
        .set("font-size", 15)
        .set("font-weight", 600)
        .text(title);
    for (i, words) in lines.iter().enumerate() {
        text(&mut content, (MARGIN, 46.0 + i as f64 * LINE_HEIGHT), Anchor::Start, DIM, words);
    }
    let end = draw(&mut content, 46.0 + lines.len() as f64 * LINE_HEIGHT);
    let height = px(end + MARGIN / 2.0);

    let mut out = Markup::default();
    let tag = out.tag("svg").set("xmlns", "http://www.w3.org/2000/svg").set("viewBox", format!("0 0 {WIDTH} {height}"));
    let tag = tag.set("width", WIDTH).set("height", &height).set("role", "img");
    let tag = tag.set("aria-labelledby", format!("{id}-title {id}-text")).set("font-size", FONT_SIZE);
    tag.set("font-family", "system-ui, -apple-system, 'Segoe UI', Roboto, sans-serif").holding(|m| {
        m.tag("title").set("id", format!("{id}-title")).text(title);
        m.tag("desc").set("id", format!("{id}-text")).text(explanation);
        m.tag("rect").set("width", WIDTH).set("height", &height).with(SURFACE).empty();
        m.append(&content);
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_short() {
        assert_eq!([px(1.0), px(-0.01), px(2.25), px(-3.19)], ["1", "0", "2.2", "-3.2"]);
        assert_eq!(Shape::Circle.path((10.0, 5.0), 2.0), "M8 5a2 2 0 1 0 4 0a2 2 0 1 0 -4 0z");
        assert_eq!(Shape::Diamond.path((0.0, 0.0), 10.0), "M0 -13L13 0L0 13L-13 0z");
    }

    #[test]
    fn long_legends_use_several_rows() {
        let entry = |n: usize| (Some(Look(n)), format!("configuration with a long name {n}"));
        let mut m = Markup::default();
        let one = legend(&mut m, 0.0, &[entry(0)]);
        let many = legend(&mut m, 0.0, &(0..6).map(entry).collect::<Vec<_>>());
        assert_eq!((one, many), (LINE_HEIGHT, 3.0 * LINE_HEIGHT + 6.0));
    }
}
