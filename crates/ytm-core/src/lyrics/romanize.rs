//! Produce a second reading locally. Work on runs of the same script so mixed
//! lines keep their original Latin spelling, punctuation and spacing.

use lipilekhika::{Script as Indic, transliterate};
use std::borrow::Cow;
use unicode_script::{Script, UnicodeScript};
use uroman::{Uroman, rom_format};

fn is_passthrough_script(script: Script) -> bool {
    matches!(
        script,
        Script::Latin | Script::Common | Script::Unknown | Script::Inherited
    )
}

pub(super) fn reading(text: &str) -> Option<String> {
    if text.is_ascii() || !text.chars().any(|c| !is_passthrough_script(c.script())) {
        return None;
    }
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let script = first.script();
        let end = if is_passthrough_script(script) {
            rest.find(|c: char| !is_passthrough_script(c.script()))
                .unwrap_or(rest.len())
        } else {
            // Coalesce consecutive words in the same non-Latin script across spaces
            // and neutral punctuation (`Script::Common`) so a whole phrase runs
            // through one romanizer invocation instead of one per word.
            let mut last_same_end = first.len_utf8();
            for (idx, c) in rest.char_indices().skip(1) {
                let s = c.script();
                if s == script || s == Script::Inherited {
                    last_same_end = idx + c.len_utf8();
                } else if s == Script::Common {
                    continue;
                } else {
                    break;
                }
            }
            last_same_end
        };
        let (run, tail) = rest.split_at(end);
        rest = tail;
        match script {
            Script::Latin | Script::Common | Script::Unknown | Script::Inherited => {
                output.push_str(run);
            }
            Script::Malayalam => southern(run, Indic::Malayalam, &mut output),
            Script::Tamil => southern(run, Indic::Tamil, &mut output),
            Script::Telugu => southern(run, Indic::Telugu, &mut output),
            Script::Kannada => southern(run, Indic::Kannada, &mut output),
            _ => {
                let roman = general(run, script);
                output.push_str(if roman.trim().is_empty() { run } else { &roman });
            }
        }
    }
    (output != text && !output.trim().is_empty()).then_some(output)
}

fn replace_if_present(s: String, from: &str, to: &str) -> String {
    if s.contains(from) {
        s.replace(from, to)
    } else {
        s
    }
}

fn general(run: &str, script: Script) -> String {
    let engine = Uroman::new();
    let romanize = |text: &str, language| -> String {
        engine
            .romanize_string::<rom_format::Str>(text, language)
            .to_string()
    };
    match script {
        Script::Devanagari => {
            // Nasal vowels in words like हाँ and मैं are conventionally written
            // with an n in sing-along text. Keep the m before labial consonants.
            let nasal = nasal_vowels(run, &['ं', 'ँ'], "न्", "पफबभम");
            let r = romanize(&nasal, Some("hin"));
            let r = replace_if_present(r, "c", "ch");
            let r = replace_if_present(r, "ii", "ee");
            replace_if_present(r, "uu", "oo")
        }
        Script::Gurmukhi => {
            let nasal = nasal_vowels(run, &['ਂ', 'ੰ'], "ਨ੍", "ਪਫਬਭਮ");
            let r = romanize(&nasal, Some("pan"));
            let r = replace_if_present(r, "ee", "e");
            let r = replace_if_present(r, "ii", "ee");
            replace_if_present(r, "ttt", "tt")
        }
        _ => romanize(run, None),
    }
}

fn nasal_vowels<'a>(run: &'a str, marks: &[char], nasal: &str, labials: &str) -> Cow<'a, str> {
    if !run.contains(marks) {
        return Cow::Borrowed(run);
    }
    let mut result = String::with_capacity(run.len() + 8);
    let mut chars = run.chars().peekable();
    while let Some(c) = chars.next() {
        if marks.contains(&c) && !chars.peek().is_some_and(|next| labials.contains(*next)) {
            result.push_str(nasal);
        } else {
            result.push(c);
        }
    }
    Cow::Owned(result)
}

/// The Indic converter understands chillu letters and conjuncts. Simplify the
/// scholarly diacritics to spellings commonly used in Roman-script lyrics.
fn southern(run: &str, script: Indic, out: &mut String) {
    let roman = transliterate(run, script, Indic::Romanized, None);
    let mut chars = roman.chars().peekable();
    while let Some(c) = chars.next() {
        out.push_str(match c {
            'ā' => "aa",
            'ī' => "ee",
            'ū' => "oo",
            'ē' => "e",
            'ō' => "o",
            'ṁ' | 'ṃ' => "m",
            'ṅ' => "ng",
            'ñ' => "nj",
            'ṇ' | 'ṉ' => "n",
            'ḻ' => "zh",
            'ḷ' => "l",
            'ṭ' => "t",
            'ḍ' => "d",
            'ś' | 'ṣ' => "sh",
            'ṛ' => "ri",
            'ḥ' => "h",
            'ṟ' if script == Indic::Malayalam && chars.next_if_eq(&'ṟ').is_some() => "tt",
            'ṟ' if script == Indic::Malayalam && out.ends_with('n') => "t",
            'ṟ' => "r",
            't' if script == Indic::Malayalam && !matches!(chars.peek(), Some('h' | 't')) => "th",
            _ => {
                out.push(c);
                continue;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::reading;

    #[test]
    fn mixed_lyrics_keep_latin_text_punctuation_and_pronunciation() {
        assert_eq!(
            reading("Hmm, हाँ, ओ (ആ) — déjà vu!").as_deref(),
            Some("Hmm, haan, o (aa) — déjà vu!")
        );
        assert_eq!(
            reading("മഴ ഞാൻ കാറ്റേ നിൻ മലയാളം").as_deref(),
            Some("mazha njaan kaatte nin malayaalam")
        );
        assert_eq!(
            reading("मैं हूँ, मेरा दिल").as_deref(),
            Some("main hoon, meraa dil")
        );
        assert_eq!(reading("ਪੰਜਾਬੀ").as_deref(), Some("panjaabee"));
        assert_eq!(reading("தமிழ்").as_deref(), Some("tamizh"));
        assert_eq!(
            reading("I love you, 사랑해").as_deref(),
            Some("I love you, saranghae")
        );
    }

    #[test]
    fn latin_text_and_instrumental_cues_need_no_alternative() {
        for text in ["", "♪ Instrumental ♪", "Hmm, déjà vu…", "123", "Stay 🌙"] {
            assert!(reading(text).is_none());
        }
    }
}
