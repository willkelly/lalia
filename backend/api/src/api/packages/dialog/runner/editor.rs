//! Common checks for the native editor and its display budget.
use crate::api::extension_window::ExtensionEventValueDto as Value;
use crate::api::extensions::drawing::wire::Field;
use lalia_node::sync::app_reader::dated::{BODY_LIMIT, Entry, Interval, draft};

/// Measure a reference encoding with one byte per editable value. Only
/// those slots change size as the user types or adjusts the dates.
pub(super) fn budget(known: usize, old: Option<&Entry<'_>>) -> Option<u32> {
    let shortest = Interval {
        all_day: true,
        start: 0,
        end: 1,
    };
    let size = draft(shortest, [""; 8].get(..known)?, old)?.len();
    (BODY_LIMIT + known + 2).checked_sub(size)?.try_into().ok()
}

pub(super) fn validate<'a>(rules: &[Field], value: &'a Value) -> Option<Vec<&'a str>> {
    let interval = Interval {
        all_day: value.all_day,
        start: value.start,
        end: value.end,
    };
    if !interval.valid() || value.fields.len() != rules.len() {
        return None;
    }
    value
        .fields
        .iter()
        .zip(rules)
        .map(|(text, (_, multiline, required))| {
            if text.len() > BODY_LIMIT
                || *required && text.trim().is_empty()
                || !*multiline
                    && text
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                None
            } else {
                Some(text.as_str())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_reserves_the_unknown_field_and_trailing_element_once() {
        let span = Interval {
            all_day: true,
            start: -25,
            end: 256,
        };
        let mut original = draft(span, &["Lunch", "☀", "future"], None).unwrap();
        original[0] = 0x85;
        original.extend_from_slice(&[0x18, 0x01]);
        let old = Entry::read(&original, 2).unwrap();
        assert_eq!(budget(2, None).unwrap() - budget(2, Some(&old)).unwrap(), 9);
        let edited = draft(span, &["Tea", "☀"], Some(&old)).unwrap();
        // -25: 2 bytes; 256: 3 bytes; each text: 1 + 3 bytes.
        assert_eq!(
            budget(2, Some(&old)).unwrap() - 13,
            u32::try_from(BODY_LIMIT - edited.len()).unwrap()
        );
        assert_eq!(
            Entry::read(&edited, 3).unwrap().fields,
            ["Tea", "☀", "future"]
        );
        assert!(edited.ends_with(&[0x18, 0x01]));
    }

    #[test]
    fn submit_requires_the_exact_fields_and_a_valid_interval() {
        let rules = [("Title".into(), false, true), ("Notes".into(), true, false)];
        let mut value = Value {
            all_day: false,
            start: -1,
            end: 1,
            fields: vec!["Tea".into(), "A\nB".into()],
        };
        assert_eq!(validate(&rules, &value).unwrap(), ["Tea", "A\nB"]);
        for title in [" ", "A\nB", "A\u{2028}B"] {
            value.fields[0] = title.into();
            assert!(validate(&rules, &value).is_none());
        }
        value.fields[0] = "Tea".into();
        value.end = value.start;
        assert!(validate(&rules, &value).is_none());
        value.end = 1;
        value.fields.pop();
        assert!(validate(&rules, &value).is_none());
        value.fields.extend(["".into(), "extra".into()]);
        assert!(validate(&rules, &value).is_none());
    }
}
