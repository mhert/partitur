//! What the Windows backend writes: the toast's XML and the application's registration.
//!
//! [`toast_xml`] builds a notice's toast: the generic toast template with the summary as its
//! heading and the body under it, and the key's tag as its launch argument. Every text in it is
//! escaped for XML, so a session title holding `<`, `&` or quotes stays text, and the characters
//! XML 1.0 cannot hold at all (control characters other than tab, line feed and carriage return)
//! are dropped.
//!
//! Windows shows a toast under an application id, `mhert.partitur`, only once that id is
//! registered. The MSI registers it for the machine under
//! `HKLM\Software\Classes\AppUserModelId\mhert.partitur`; the zip build has no installer, so the
//! backend writes the same key under HKCU. [`user_registration`] decides that: no values when
//! the machine's registration exists, else the display name.
//!
//! This module holds no Windows call, so its rules are tested on every platform.

use partitur_core::Notice;

/// The values of the registration, by name.
const REGISTRATION: &[(&str, &str)] = &[("DisplayName", "Partitur")];

/// The values to write under HKCU, or `None` when the machine's registration exists.
pub(crate) fn user_registration(
    machine_registered: bool,
) -> Option<&'static [(&'static str, &'static str)]> {
    (!machine_registered).then_some(REGISTRATION)
}

/// The toast XML that shows `notice`.
pub(crate) fn toast_xml(notice: &Notice) -> String {
    format!(
        r#"<toast launch="{}"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual></toast>"#,
        escape(&notice.key.tag()),
        escape(&notice.summary),
        escape(&notice.body),
    )
}

/// `text` as XML character data or attribute value.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\t' | '\n' | '\r' => escaped.push(character),
            control if control.is_control() => {}
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use partitur_core::{NoticeKey, SessionId};

    use super::*;

    #[test]
    fn the_machine_registration_needs_none_of_the_user() {
        assert_eq!(user_registration(true), None);
    }

    #[test]
    fn without_the_machine_registration_the_user_gets_the_display_name() {
        assert_eq!(
            user_registration(false),
            Some(&[("DisplayName", "Partitur")][..])
        );
    }

    #[test]
    fn a_toast_names_its_tag_summary_and_body() {
        let id = SessionId::new();
        let notice = Notice {
            key: NoticeKey::Session(id.clone()),
            summary: "Fix login".to_owned(),
            body: "Waiting for you".to_owned(),
        };
        assert_eq!(
            toast_xml(&notice),
            format!(
                r#"<toast launch="session:{id}"><visual><binding template="ToastGeneric"><text>Fix login</text><text>Waiting for you</text></binding></visual></toast>"#
            )
        );
    }

    #[test]
    fn the_update_toast_launches_with_its_tag() {
        let notice = Notice {
            key: NoticeKey::Update,
            summary: "Partitur 0.7.0 is available".to_owned(),
            body: "Click to open the release page.".to_owned(),
        };
        assert!(toast_xml(&notice).starts_with(r#"<toast launch="update">"#));
    }

    #[test]
    fn a_toast_escapes_its_texts() {
        let id = SessionId::new();
        let notice = Notice {
            key: NoticeKey::Session(id),
            summary: r#"<a> & "b""#.to_owned(),
            body: "it's > c".to_owned(),
        };
        let xml = toast_xml(&notice);
        assert!(
            xml.contains("<text>&lt;a&gt; &amp; &quot;b&quot;</text>"),
            "{xml}"
        );
        assert!(xml.contains("<text>it&apos;s &gt; c</text>"), "{xml}");
    }

    #[test]
    fn escaping_keeps_line_breaks_and_tabs_and_drops_other_controls() {
        assert_eq!(escape("a\tb\nc\rd\u{1}e\u{7f}f"), "a\tb\nc\rdef");
    }

    #[test]
    fn escaping_keeps_other_text() {
        assert_eq!(escape("Grüße – 漢字"), "Grüße – 漢字");
    }
}
