//! Grading rules for exam answers, free of I/O so they are unit tested directly.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

pub const MULTIPLE_CHOICE: &str = "multiple_choice";
pub const TRUE_FALSE: &str = "true_false";
pub const SHORT_ANSWER: &str = "short_answer";
pub const ESSAY: &str = "essay";

/// Strips spaces and control characters (everything up to U+0020) at both ends.
fn trim_control(value: &str) -> &str {
    value.trim_matches(|c: char| c <= '\u{20}')
}

/// Whether an answer is graded on submit: multiple choice and true/false always, short answers
/// only with a non-blank key; essays (and short answers without a key) wait for the teacher.
pub fn is_auto_graded(question_type: &str, correct_answer: Option<&str>) -> bool {
    match question_type {
        MULTIPLE_CHOICE | TRUE_FALSE => true,
        SHORT_ANSWER => correct_answer
            .map(|k| !k.trim().is_empty())
            .unwrap_or(false),
        _ => false,
    }
}

pub fn is_correct(question_type: &str, answer: Option<&str>, correct_answer: Option<&str>) -> bool {
    let (Some(answer), Some(key)) = (answer, correct_answer) else {
        return false;
    };
    match question_type {
        MULTIPLE_CHOICE | TRUE_FALSE => {
            trim_control(answer).to_lowercase() == trim_control(key).to_lowercase()
        }
        SHORT_ANSWER => {
            let given = normalize(answer);
            !given.is_empty()
                && key
                    .split('|')
                    .map(normalize)
                    .filter(|k| !k.is_empty())
                    .any(|k| k == given)
        }
        _ => false,
    }
}

fn is_ascii_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r')
}

/// Removes accents, lower-cases, collapses whitespace and drops ASCII punctuation at both ends
/// ("  Jakarta. " equals "jakarta").
pub fn normalize(value: &str) -> String {
    let without_marks: String = value.nfd().filter(|c| !is_combining_mark(*c)).collect();
    let lowered = without_marks.to_lowercase();
    let trimmed = trim_control(&lowered);
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut in_space = false;
    for c in trimmed.chars() {
        if is_ascii_space(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    let edge = |c: char| c.is_ascii_punctuation() || is_ascii_space(c);
    collapsed.trim_matches(edge).to_string()
}

pub fn score_percent(earned: i64, possible: i64) -> i32 {
    if possible > 0 {
        ((earned * 100) / possible) as i32
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grades_answers_by_question_type() {
        assert!(is_correct(MULTIPLE_CHOICE, Some(" b "), Some("B")));
        assert!(!is_correct(MULTIPLE_CHOICE, Some("A"), Some("B")));
        let key = Some("Jakarta|DKI Jakarta");
        assert!(is_correct(SHORT_ANSWER, Some("  Jakarta. "), key));
        assert!(is_correct(SHORT_ANSWER, Some("dki   JAKARTA"), key));
        assert!(is_correct(SHORT_ANSWER, Some("Bogotá"), Some("Bogota")));
        assert!(!is_correct(SHORT_ANSWER, Some("Bandung"), key));
        assert!(!is_correct(SHORT_ANSWER, Some("..."), Some("Jakarta")));
        assert!(!is_correct(SHORT_ANSWER, Some(""), Some("|")));
        assert!(!is_correct(ESSAY, Some("same"), Some("same")));
        assert!(!is_correct(TRUE_FALSE, None, Some("true")));
        assert!(is_auto_graded(MULTIPLE_CHOICE, None));
        assert!(is_auto_graded(SHORT_ANSWER, Some("Jakarta")));
        assert!(!is_auto_graded(SHORT_ANSWER, Some("   ")));
        assert!(!is_auto_graded(ESSAY, Some("anything")));
        assert_eq!(score_percent(2, 3), 66);
        assert_eq!(score_percent(5, 5), 100);
        assert_eq!(score_percent(0, 0), 0);
    }
}
