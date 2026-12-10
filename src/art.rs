//! The title bar's phoenix and terminal cursor, adapted from the app icon.
use gpui::{prelude::*, *};

/// Paint the angular mark with antialiased edges and a muted tint when inactive.
pub fn mark(side: Pixels, tint: Option<u32>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let mut path = PathBuilder::fill();
            let p = |x, y| point(px(x), px(y));

            // Keep sharp feather tips and the zigzag tail without stair-stepping the diagonals.
            path.move_to(p(0.25, 0.25));
            path.curve_to(p(6.2, 3.3), p(2.1, 2.3));
            path.line_to(p(5.2, 2.1));
            path.curve_to(p(10.5, 4.1), p(8.0, 3.8));
            path.cubic_bezier_to(p(11.8, 6.45), p(11.8, 4.3), p(12.45, 5.7));
            path.curve_to(p(10.7, 5.8), p(11.75, 5.75));
            path.curve_to(p(8.1, 7.0), p(9.3, 5.9));
            path.line_to(p(10.7, 9.3));
            path.line_to(p(1.2, 15.75));
            path.line_to(p(1.2, 13.1));
            path.line_to(p(6.8, 9.0));
            path.curve_to(p(0.8, 4.15), p(1.25, 5.85));
            path.curve_to(p(4.65, 5.4), p(2.8, 5.15));
            path.curve_to(p(0.25, 0.25), p(0.7, 3.35));
            path.close();

            // Reverse the eye contour so it stays transparent even in the inactive tint.
            path.move_to(p(8.7, 4.15));
            path.line_to(p(9.65, 5.05));
            path.line_to(p(10.85, 5.0));
            path.close();

            path.move_to(p(9.05, 12.3));
            path.line_to(p(15.75, 12.3));
            path.line_to(p(15.75, 13.85));
            path.line_to(p(9.05, 13.85));
            path.close();

            path.scale(f32::from(side) / 16.);
            path.translate(bounds.origin);
            let color = tint.map_or_else(
                || {
                    linear_gradient(
                        180.,
                        linear_color_stop(rgb(0xffe1a1), 0.),
                        linear_color_stop(rgb(0xdfa658), 1.),
                    )
                },
                |tint| solid_background(rgb(tint)),
            );
            window.paint_path(path.build().expect("the phoenix mark is a valid path"), color);
        },
    )
    .size(side)
    .flex_none()
}
