/// A message supplied in both UI languages.
///
/// Used where text comes from outside the built-in string tables,
/// for example messages of profile-provided SQL rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub en: String,
    pub tr: String,
}

impl Text {
    pub fn new(en: impl Into<String>, tr: impl Into<String>) -> Self {
        Self {
            en: en.into(),
            tr: tr.into(),
        }
    }

    /// The Turkish text when `turkish` is true, otherwise the English one.
    pub fn get(&self, turkish: bool) -> &str {
        if turkish { &self.tr } else { &self.en }
    }
}
