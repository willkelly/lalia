//! Single-line labels for invitation review and signed account names.

use std::borrow::Cow;

use icu_normalizer::ComposingNormalizer;
use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{
        DefaultIgnorableCodePoint, Emoji, EmojiModifier, EmojiModifierBase, ExtendedPictographic,
        GeneralCategory, GeneralCategoryGroup,
    },
};

pub const MAX_LABEL: usize = 128;

pub fn valid_label(label: &str) -> bool {
    visible_label(label, false)
}

pub fn valid_chat_name(name: &str) -> bool {
    visible_label(name, true)
}

pub(crate) fn account_name(name: &str) -> Option<Cow<'_, str>> {
    if !valid_label(name) || name.contains("  ") {
        return None;
    }
    // Bound the input before normalization. NFC can also expand a name.
    let name = ComposingNormalizer::new_nfc().normalize(name);
    (name.len() <= MAX_LABEL).then_some(name)
}

fn visible_label(label: &str, chat_name: bool) -> bool {
    if label.len() > MAX_LABEL || label.trim() != label {
        return false;
    }
    let categories = CodePointMapData::<GeneralCategory>::new();
    let hidden = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let is_pictograph = |c| {
        CodePointSetData::new::<Emoji>().contains(c)
            && CodePointSetData::new::<ExtendedPictographic>().contains(c)
    };
    let mut has_base = false;
    let mut chars = label.chars().peekable();
    while let Some(c) = chars.next() {
        let category = categories.get(c);
        // Braille pattern blank is a symbol, not Unicode whitespace.
        if hidden.contains(c)
            || GeneralCategoryGroup::Other.contains(category)
            || (c != ' ' && GeneralCategoryGroup::Separator.contains(category))
            || c == '\u{2800}'
            || (!has_base && GeneralCategoryGroup::Mark.contains(category))
        {
            return false;
        }
        has_base = c != ' ';

        // Only chat names may use VS16 after a pictograph or ZWJ between
        // pictographs. Check the next base normally, even in a chain.
        if chat_name && is_pictograph(c) {
            chars.next_if_eq(&'\u{fe0f}');
            if CodePointSetData::new::<EmojiModifierBase>().contains(c) {
                chars.next_if(|&m| CodePointSetData::new::<EmojiModifier>().contains(m));
            }
            if chars.next_if_eq(&'\u{200d}').is_some()
                && !chars.peek().copied().is_some_and(is_pictograph)
            {
                return false;
            }
        }
    }
    has_base
}
