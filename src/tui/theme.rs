//! Colors and shapes. A terminal can lack 24-bit colors, a dark background or a Powerline font.
use ratatui::style::{Color, Style};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub text: Color,
    pub dim: Color,
    pub line: Color,
    /// Behind the texts of the bars.
    pub bar: Color,
    /// Behind the selected row.
    pub selected: Color,
    /// Behind a dialog.
    pub raised: Color,
    /// The text on a colored background.
    pub on_color: Color,
    pub green: Color,
    pub amber: Color,
    pub red: Color,
    pub blue: Color,
    pub violet: Color,
    pub cyan: Color,
    /// Behind tags.
    pub tags: [Color; 4],
    /// A placeholder, from resting to the brightest part of the shimmer.
    pub shimmer: [Color; 3],
}

const fn rgb(value: u32) -> Color {
    Color::Rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

const DARK: Theme = Theme {
    text: rgb(0xf5f5f4),
    dim: rgb(0x9a928c),
    line: rgb(0x45403c),
    bar: rgb(0x292524),
    selected: rgb(0x1d3a2a),
    raised: rgb(0x211d1b),
    on_color: rgb(0x0c0a09),
    green: rgb(0x4ecb8b),
    amber: rgb(0xf5b13d),
    red: rgb(0xf26d6d),
    blue: rgb(0x6cb2ff),
    violet: rgb(0xb79bff),
    cyan: rgb(0x5fd4cf),
    tags: [rgb(0x1f6b41), rgb(0x4a3c78), rgb(0x1f5673), rgb(0x7a4a1c)],
    shimmer: [rgb(0x2e2a28), rgb(0x4b4541), rgb(0x6a625d)],
};

const LIGHT: Theme = Theme {
    text: rgb(0x1c1917),
    dim: rgb(0x78716c),
    line: rgb(0xd6d3d1),
    bar: rgb(0xe7e5e4),
    selected: rgb(0xdcf5e7),
    raised: rgb(0xf5f5f4),
    on_color: rgb(0xffffff),
    green: rgb(0x1f7a49),
    amber: rgb(0xa85b04),
    red: rgb(0xc62222),
    blue: rgb(0x1d63b8),
    violet: rgb(0x6b46c1),
    cyan: rgb(0x0f766e),
    tags: [rgb(0xbfe8d0), rgb(0xdcd2f7), rgb(0xc9e3f2), rgb(0xf6dfc0)],
    shimmer: [rgb(0xe7e5e4), rgb(0xd6d3d1), rgb(0xc4bfbb)],
};

impl Theme {
    pub fn new(light: bool, true_color: bool) -> Self {
        let theme = if light { LIGHT } else { DARK };
        if true_color {
            return theme;
        }
        let Theme {
            text,
            dim,
            line,
            bar,
            selected,
            raised,
            on_color,
            green,
            amber,
            red,
            blue,
            violet,
            cyan,
            tags,
            shimmer,
        } = theme;
        Self {
            text: indexed(text),
            dim: indexed(dim),
            line: indexed(line),
            bar: indexed(bar),
            selected: indexed(selected),
            raised: indexed(raised),
            on_color: indexed(on_color),
            green: indexed(green),
            amber: indexed(amber),
            red: indexed(red),
            blue: indexed(blue),
            violet: indexed(violet),
            cyan: indexed(cyan),
            tags: tags.map(indexed),
            shimmer: shimmer.map(indexed),
        }
    }

    pub fn text(&self) -> Style {
        Style::new().fg(self.text)
    }

    pub fn dim(&self) -> Style {
        Style::new().fg(self.dim)
    }
}

/// The nearest of the 256 colors that nearly every terminal has.
fn indexed(color: Color) -> Color {
    let Color::Rgb(red, green, blue) = color else {
        return color;
    };
    let parts = [red, green, blue].map(i32::from);
    let distance = |other: [i32; 3]| -> i32 {
        let pairs = parts.iter().zip(other);
        pairs.map(|(a, b)| (a - b).pow(2)).sum()
    };
    let steps = [0, 95, 135, 175, 215, 255];
    let near = parts.map(|part| {
        let nearest = (0..6).min_by_key(|index| (steps[*index] - part).abs());
        nearest.unwrap_or(0)
    });
    let cube = near.map(|index| steps[index]);
    let gray = (((parts.iter().sum::<i32>() / 3) - 8 + 5) / 10).clamp(0, 23);
    if distance([8 + gray * 10; 3]) < distance(cube) {
        Color::Indexed(232 + gray as u8)
    } else {
        Color::Indexed((16 + 36 * near[0] + 6 * near[1] + near[2]) as u8)
    }
}

/// `COLORFGBG` ends with the number of the background color, such as `0;15` for a light one.
pub fn light_background(colors: Option<&str>) -> bool {
    let background = colors.and_then(|colors| colors.rsplit(';').next()?.parse::<u8>().ok());
    matches!(background, Some(7 | 9..=15))
}

/// Shapes at the edges of colored areas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shapes {
    pub right: &'static str,
    pub left: &'static str,
    pub thin: &'static str,
    pub round: [&'static str; 2],
}

pub const POWERLINE: Shapes = Shapes {
    right: "\u{e0b0}",
    left: "\u{e0b2}",
    thin: "\u{e0b1}",
    round: ["\u{e0b6}", "\u{e0b4}"],
};

/// For a font without the Powerline characters.
pub const PLAIN: Shapes = Shapes {
    right: "",
    left: "",
    thin: "│",
    round: ["", ""],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_have_a_near_one_among_256() {
        assert_eq!(indexed(rgb(0xffffff)), Color::Indexed(231));
        assert_eq!(indexed(rgb(0x292524)), Color::Indexed(235));
        assert_eq!(indexed(rgb(0xff0000)), Color::Indexed(196));
        let few = Theme::new(false, false);
        assert!(matches!(few.tags[0], Color::Indexed(_)));
    }

    #[test]
    fn the_terminal_says_whether_it_is_light() {
        assert!(light_background(Some("0;15")));
        assert!(light_background(Some("0;default;15")));
        assert!(!light_background(Some("15;0")));
        assert!(!light_background(Some("")));
        assert!(!light_background(None));
    }
}
