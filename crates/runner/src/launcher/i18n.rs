//! Bilingual (Spanish / English) strings for the XenRust Xbox 360 Dashboard launcher.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiLang {
    #[default]
    Es,
    En,
}

impl UiLang {
    pub fn key(self) -> &'static str {
        match self {
            Self::Es => "es",
            Self::En => "en",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" | "en-us" | "english" => Self::En,
            _ => Self::Es,
        }
    }

    pub fn is_es(self) -> bool {
        self == Self::Es
    }

    /// Picks the Spanish or English variant cleanly.
    #[inline]
    pub fn t<'a>(self, es: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::Es => es,
            Self::En => en,
        }
    }
}
