//! What the log has said of a lasting trouble, so that it says it once.
//!
//! [`Told`] keeps the text of the error that was logged last. An error with the same text is no
//! news while it lasts; once it is gone, the same error is news again.

/// The error that was told last, for as long as it lasts.
#[derive(Debug, Default)]
pub(crate) struct Told(Option<String>);

impl Told {
    /// `error`, unless it was there the last time too. `None` says that the trouble is over.
    pub(crate) fn news(&mut self, error: Option<String>) -> Option<String> {
        if error == self.0 {
            return None;
        }
        self.0.clone_from(&error);
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(error: &str) -> String {
        error.to_owned()
    }

    #[test]
    fn an_error_is_news_until_it_was_told() {
        let mut told = Told::default();

        assert_eq!(told.news(None), None);
        assert_eq!(told.news(Some(text("one"))), Some(text("one")));
        assert_eq!(told.news(Some(text("one"))), None);
        assert_eq!(told.news(Some(text("two"))), Some(text("two")));
        assert_eq!(told.news(Some(text("one"))), Some(text("one")));
        // Once it was gone, it is news again.
        assert_eq!(told.news(None), None);
        assert_eq!(told.news(Some(text("one"))), Some(text("one")));
    }
}
