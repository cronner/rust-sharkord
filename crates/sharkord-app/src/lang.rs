//! App language: Danish by default, English optional.
//!
//! The source texts are written in Danish (the default). English texts are
//! passed next to them through `tr!` for static texts and `tr_fmt!` for
//! formatted texts. The language is a process-wide atomic so the worker and
//! UI threads agree; it is set from `Prefs::language` at startup and when the
//! user changes the language in settings.

use std::sync::atomic::{AtomicU8, Ordering};

static LANG: AtomicU8 = AtomicU8::new(0);

/// Stored code for English.
pub const ENGLISH: &str = "en";

fn code_is_en(code: &str) -> bool {
    code.eq_ignore_ascii_case(ENGLISH)
}

/// Switch the UI language. Anything other than `"en"` selects Danish.
pub fn set(code: &str) {
    let value = if code_is_en(code) { 1 } else { 0 };
    LANG.store(value, Ordering::Relaxed);
}

#[cfg(test)]
thread_local! {
    // Test-local override so parallel tests never see the process language change.
    static TEST_LANG: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// True when English is selected.
pub fn is_en() -> bool {
    #[cfg(test)]
    if let Some(en) = TEST_LANG.with(|c| c.get()) {
        return en;
    }
    LANG.load(Ordering::Relaxed) == 1
}

/// Pick the text for the active language.
pub fn tr(da: &'static str, en: &'static str) -> &'static str {
    if is_en() {
        en
    } else {
        da
    }
}

/// Pick a static UI text for the active language.
#[macro_export]
macro_rules! tr {
    ($da:literal, $en:literal) => {
        $crate::lang::tr($da, $en)
    };
}

/// Pick a format string for the active language. The arguments after the two
/// format strings are passed to `format!` unchanged.
#[macro_export]
macro_rules! tr_fmt {
    ($da:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::lang::is_en() {
            format!($en $(, $($arg)*)?)
        } else {
            format!($da $(, $($arg)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn danish_default_and_english_switch() {
        set("da");
        assert!(!is_en());
        assert_eq!(tr("Hej", "Hello"), "Hej");
        assert_eq!(tr_fmt!("Hej {}", "Hello {}", "verden"), "Hej verden");

        TEST_LANG.with(|c| c.set(Some(true)));
        assert!(is_en());
        assert_eq!(tr("Hej", "Hello"), "Hello");
        assert_eq!(tr_fmt!("Hej {}", "Hello {}", "verden"), "Hello verden");

        TEST_LANG.with(|c| c.set(Some(false)));
        assert!(!is_en());
        assert_eq!(tr("Hej", "Hello"), "Hej");
        TEST_LANG.with(|c| c.set(None));

        assert!(code_is_en("en"));
        assert!(code_is_en("EN"));
        assert!(!code_is_en("da"));
        assert!(!code_is_en("fr"));
        set("da");
    }
}
