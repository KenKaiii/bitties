//! "Tidy up what I say" without a language model: drops filler sounds and turns
//! spoken punctuation ("comma", "new line", "question mark") into the real thing.

const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "er", "erm", "hmm", "mm"];
// "the trial period" is a word, not a full stop.
const BEFORE_A_REAL_PERIOD: &[&str] = &[
    "the", "a", "an", "this", "that", "each", "every", "per", "trial", "grace",
];
const TRAILING: &[char] = &['.', ',', '!', '?', ';', ':'];

enum Mark {
    Punct(char),
    Break(&'static str),
}

enum Piece {
    Word(String),
    Break(&'static str),
}

// Lowercase word without surrounding punctuation or quotes, for matching.
fn core(word: &str) -> String {
    word.trim_matches(|c: char| TRAILING.contains(&c) || matches!(c, '"' | '\'' | '“' | '”'))
        .to_lowercase()
}

fn terminal(word: &str) -> Option<char> {
    word.chars()
        .rev()
        .take_while(|c| TRAILING.contains(c))
        .find(|c| matches!(c, '.' | '?' | '!'))
}

fn spoken_mark(word: &str, next: Option<&str>, previous: Option<&str>) -> Option<(Mark, usize)> {
    Some(match (word, next) {
        ("new", Some("line")) => (Mark::Break("\n"), 2),
        ("new", Some("paragraph")) => (Mark::Break("\n\n"), 2),
        ("full", Some("stop")) => (Mark::Punct('.'), 2),
        ("question", Some("mark")) => (Mark::Punct('?'), 2),
        ("exclamation", Some("mark" | "point")) => (Mark::Punct('!'), 2),
        ("comma", _) => (Mark::Punct(','), 1),
        ("period", _) if !previous.is_some_and(|p| BEFORE_A_REAL_PERIOD.contains(&p)) => {
            (Mark::Punct('.'), 1)
        }
        _ => return None,
    })
}

// Capitalises a sentence's first word, but leaves "iPhone" and "eBay" alone.
fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    match (chars.next(), chars.next()) {
        (Some(first), second)
            if first.is_lowercase() && !second.is_some_and(char::is_uppercase) =>
        {
            first.to_uppercase().chain(word.chars().skip(1)).collect()
        }
        _ => word.to_string(),
    }
}

fn last_word(pieces: &mut [Piece]) -> Option<&mut String> {
    match pieces.last_mut() {
        Some(Piece::Word(word)) => Some(word),
        _ => None,
    }
}

pub fn tidy(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut pieces: Vec<Piece> = Vec::new();
    let mut cap_next = true;
    let mut index = 0;
    while index < words.len() {
        let word = words[index];
        let lower = core(word);
        let next = words.get(index + 1).map(|next| core(next));
        let previous = index.checked_sub(1).map(|at| core(words[at]));
        if let Some((mark, used)) = spoken_mark(&lower, next.as_deref(), previous.as_deref()) {
            index += used;
            match mark {
                Mark::Punct(mark) => {
                    // A mark with no word before it has nothing to punctuate.
                    if let Some(previous) = last_word(&mut pieces) {
                        previous.truncate(previous.trim_end_matches(TRAILING).len());
                        previous.push(mark);
                        cap_next = matches!(mark, '.' | '?' | '!');
                    }
                }
                Mark::Break(gap) => {
                    pieces.push(Piece::Break(gap));
                    cap_next = true;
                }
            }
            continue;
        }
        index += 1;
        if FILLERS.contains(&lower.as_str()) {
            // "so it works, um." keeps its full stop on the word before.
            if let (Some(end), Some(previous)) = (terminal(word), last_word(&mut pieces))
                && terminal(previous).is_none()
            {
                previous.truncate(previous.trim_end_matches(TRAILING).len());
                previous.push(end);
                cap_next = true;
            }
            if word.chars().next().is_some_and(char::is_uppercase) {
                cap_next = true;
            }
            continue;
        }
        let word = if cap_next {
            capitalised(word)
        } else {
            word.to_string()
        };
        cap_next = terminal(&word).is_some();
        pieces.push(Piece::Word(word));
    }
    let mut out = String::new();
    let mut after_word = false;
    for piece in pieces {
        match piece {
            Piece::Word(word) => {
                if after_word {
                    out.push(' ');
                }
                out.push_str(&word);
                after_word = true;
            }
            Piece::Break(gap) => {
                out.push_str(gap);
                after_word = false;
            }
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::tidy;

    #[test]
    fn drops_filler_sounds_and_keeps_their_punctuation_tidy() {
        assert_eq!(tidy("So, um, I think it works."), "So, I think it works.");
        assert_eq!(tidy("Um, what time is it?"), "What time is it?");
        assert_eq!(tidy("it works uh."), "It works.");
        assert_eq!(tidy("Uh"), "");
        assert_eq!(tidy("I like the umbrella"), "I like the umbrella");
    }

    #[test]
    fn spoken_punctuation_becomes_marks() {
        assert_eq!(
            tidy("Hello comma how are you question mark"),
            "Hello, how are you?"
        );
        assert_eq!(tidy("Hello, comma, how are you?"), "Hello, how are you?");
        assert_eq!(tidy("Done full stop. next one"), "Done. Next one");
        assert_eq!(tidy("ship it exclamation point"), "Ship it!");
        assert_eq!(tidy("comma at the start"), "At the start");
    }

    #[test]
    fn period_after_a_determiner_is_a_word() {
        assert_eq!(tidy("It ends period"), "It ends.");
        assert_eq!(tidy("The trial period ended."), "The trial period ended.");
        assert_eq!(tidy("in the period before"), "In the period before");
    }

    #[test]
    fn new_line_and_new_paragraph_break_the_text() {
        assert_eq!(
            tidy("Dear Sam, new line thanks for the notes new paragraph see you."),
            "Dear Sam,\nThanks for the notes\n\nSee you."
        );
        assert_eq!(tidy("Hello new line."), "Hello");
    }

    #[test]
    fn capitalises_sentences_but_not_mixed_case_words() {
        assert_eq!(tidy("iPhone is great period"), "iPhone is great.");
        assert_eq!(tidy("one. two? three"), "One. Two? Three");
        assert_eq!(tidy("   "), "");
    }
}
