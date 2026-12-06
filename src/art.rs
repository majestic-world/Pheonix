//! The phoenix pixel art of the title bar: wings raised over a flame tail.
//! Letters pick a palette tone; `.` is empty.
use gpui::{prelude::*, *};

const MARK: [&str; 12] = [
    "b.............b",
    "cb.....d.....bc",
    "dcb...ddd...bcd",
    ".dcb..dfd..bcd.",
    ".ddcb.ccc.bcdd.",
    "..cddcccccddc..",
    "...bccdcdccb...",
    "....bbcccbb....",
    "......ccc......",
    ".....e.e.e.....",
    "....e.efe.e....",
    "......e.e......",
];

/// Iris feathers from shadow to highlight, then the ember tones of the flame.
fn tone(c: u8) -> Option<u32> {
    Some(match c {
        b'b' => 0x776b9c,
        b'c' => 0xac98d7,
        b'd' => 0xe4dafa,
        b'e' => 0xf0b06a,
        b'f' => 0xf6d88a,
        _ => return None,
    })
}

/// Paint the mark with `cell`-pixel squares; `tint` paints it in one color (an inactive window).
pub fn mark(cell: f32, tint: Option<u32>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (y, row) in MARK.iter().enumerate() {
                for (x, c) in row.bytes().enumerate() {
                    let Some(color) = tone(c) else { continue };
                    window.paint_quad(fill(
                        Bounds::new(
                            bounds.origin + point(px(x as f32 * cell), px(y as f32 * cell)),
                            size(px(cell), px(cell)),
                        ),
                        rgb(tint.unwrap_or(color)),
                    ));
                }
            }
        },
    )
    .w(px(MARK[0].len() as f32 * cell))
    .h(px(MARK.len() as f32 * cell))
    .flex_none()
}
