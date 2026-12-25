use super::*;
use crate::app::terminal_view::{terminal_dimensions, terminal_metrics};

fn with_scale<T>(percent: u16, check: impl FnOnce() -> T) -> T {
    SCALE.set(f64::from(percent) / 100.0);
    let result = check();
    SCALE.set(1.0);
    result
}

#[test]
fn commands_step_through_the_offered_sizes() {
    let steps = |command, start| {
        let next = |size: &u16| Some(after(command, *size)).filter(|next| next != size);
        std::iter::successors(Some(start), next).collect::<Vec<_>>()
    };
    assert_eq!(steps(CommandId::IncreaseTextSize, 80), TEXT_SIZES);
    let mut down = TEXT_SIZES;
    down.reverse();
    assert_eq!(steps(CommandId::DecreaseTextSize, 200), down);
    assert_eq!(after(CommandId::ResetTextSize, 175), 100);
}

#[test]
fn stylesheet_scales_every_text_length_and_nothing_else() {
    let css = include_str!("../../../assets/style.css");
    assert_eq!(
        scale_stylesheet(css),
        css,
        "The designed size stays as it is"
    );
    let sizes = Regex::new(r"(?:font-size|line-height):\s*([^;]+);").unwrap();
    let lengths = |css: &str| -> Vec<String> {
        sizes
            .captures_iter(css)
            .map(|capture| capture[1].to_owned())
            .collect()
    };
    with_scale(150, || {
        let scaled = scale_stylesheet(css);
        let (before, after) = (lengths(css), lengths(&scaled));
        assert!(before.len() > 200);
        assert_eq!(before.len(), after.len());
        for (before, after) in before.iter().zip(&after) {
            let Some(length) = before.strip_suffix("px") else {
                // Only line heights without a unit, which follow the font size.
                assert!(before.parse::<f64>().is_ok(), "{before} would not scale");
                assert_eq!(before, after);
                continue;
            };
            let expected = length.parse::<f64>().unwrap() * 1.5;
            let after: f64 = after.strip_suffix("px").unwrap().parse().unwrap();
            assert!((after - expected).abs() < 0.01, "{before} became {after}px");
        }
        // Everything else is untouched, apart from the card rule at the end.
        let rest = sizes.replace_all(&scaled, "").into_owned();
        assert!(rest.starts_with(&*sizes.replace_all(css, "")));
        assert!(scaled.ends_with(".file-card { min-width: 174px; }\n"));
    });
}

#[test]
fn unknown_sizes_become_the_closest_one_offered() {
    for (saved, used) in [(0, 80), (100, 100), (104, 100), (130, 125), (u16::MAX, 200)] {
        assert_eq!(supported(saved), used);
    }
}

#[test]
fn terminal_grid_follows_the_text_size_in_whole_pixels() {
    assert_eq!(terminal_dimensions(800, 270), (14, 97));
    assert_eq!(with_scale(200, || terminal_dimensions(800, 270)), (7, 48));
    for size in TEXT_SIZES {
        let metrics = with_scale(size, terminal_metrics);
        assert_eq!(metrics.cell_width.fract(), 0.0, "{size}%");
        assert_eq!(metrics.cell_height.fract(), 0.0, "{size}%");
    }
}
