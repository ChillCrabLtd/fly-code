use gpui::Rgba;

use crate::IconColor;

/// The color of an icon as `#rrggbb`, on dark and on light themes.
#[derive(Debug, Clone)]
pub struct IconColorContent {
    /// The color on dark themes.
    pub dark: String,
    /// The color on light themes.
    pub light: String,
}

impl IconColorContent {
    /// Returns `None` for colors that cannot be parsed, which leaves the icon usable.
    pub fn parse(&self) -> Option<IconColor> {
        let parse = |color: &str| match Rgba::try_from(color) {
            Ok(color) => Some(color.into()),
            Err(error) => {
                log::warn!("ignoring invalid icon color {color:?}: {error:#}");
                None
            }
        };
        Some(IconColor {
            dark: parse(&self.dark)?,
            light: parse(&self.light)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::rgb;

    #[test]
    fn test_invalid_colors_are_ignored() {
        let parse = |dark: &str| {
            IconColorContent {
                dark: dark.into(),
                light: "#000000".into(),
            }
            .parse()
        };
        assert_eq!(
            parse("#ffffff"),
            Some(IconColor {
                dark: rgb(0xffffff).into(),
                light: rgb(0x000000).into(),
            })
        );
        assert_eq!(parse("white"), None);
    }
}
