use serde::Deserialize;
use ui::Pixels;

#[derive(Debug)]
pub enum ScrollDirection {
    Upwards,
    Downwards,
    Rightwards,
    Leftwards,
}

impl ScrollDirection {
    pub fn is_upwards(&self) -> bool {
        matches!(self, ScrollDirection::Upwards)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub enum ScrollAmount {
    Line(f32),
    Page(f32),
    Column(f32),
    PageWidth(f32),
}

impl ScrollAmount {
    pub fn lines(&self, mut visible_line_count: f64) -> f64 {
        match self {
            Self::Line(count) => *count as f64,
            Self::Page(count) => {
                if self.is_full_page() {
                    visible_line_count -= 1.0
                }
                (visible_line_count * (*count as f64)).trunc()
            }
            Self::Column(_count) => 0.0,
            Self::PageWidth(_count) => 0.0,
        }
    }

    pub fn columns(&self, visible_column_count: f64) -> f64 {
        match self {
            Self::Line(_count) => 0.0,
            Self::Page(_count) => 0.0,
            Self::Column(count) => *count as f64,
            Self::PageWidth(count) => (visible_column_count * *count as f64).trunc(),
        }
    }

    pub fn pixels(&self, line_height: Pixels, height: Pixels) -> Pixels {
        match self {
            ScrollAmount::Line(x) => line_height * *x,
            ScrollAmount::Page(x) => height * *x,
            ScrollAmount::Column(_) => Pixels::ZERO,
            ScrollAmount::PageWidth(_) => Pixels::ZERO,
        }
    }

    pub fn is_full_page(&self) -> bool {
        matches!(self, ScrollAmount::Page(count) if count.abs() == 1.0)
    }

    pub fn direction(&self) -> ScrollDirection {
        match self {
            Self::Line(amount) if amount.is_sign_positive() => ScrollDirection::Downwards,
            Self::Page(amount) if amount.is_sign_positive() => ScrollDirection::Downwards,
            Self::Column(amount) if amount.is_sign_positive() => ScrollDirection::Rightwards,
            Self::Column(amount) if amount.is_sign_negative() => ScrollDirection::Leftwards,
            _ => ScrollDirection::Upwards,
        }
    }
}
