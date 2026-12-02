//! Captions from transcripts: words placed on the timeline, corrected, and grouped into
//! short chunks that appear one after another, each word highlighted while it is spoken.

use std::collections::BTreeMap;

use serde_json::Value;

use super::plan::SpeechSource;

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub words: Vec<Word>,
    pub start: f64,
    pub end: f64,
    /// Highlight each word while it is spoken (false for written-out lines).
    pub timed: bool,
}

impl Chunk {
    pub fn text(&self) -> String {
        self.words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Words of a transcript (as saved by audio_transcribe) moved onto the timeline.
pub fn place_words(transcript: &Value, src: &SpeechSource) -> Vec<Word> {
    let mut out = Vec::new();
    let segments = transcript["segments"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for seg in segments {
        let words = seg["words"].as_array().cloned().unwrap_or_default();
        if words.is_empty() {
            // No word timings: spread the segment's words evenly over it.
            let text = seg["text"].as_str().unwrap_or("");
            let (s, e) = (
                seg["start"].as_f64().unwrap_or(0.0),
                seg["end"].as_f64().unwrap_or(0.0),
            );
            let ws: Vec<&str> = text.split_whitespace().collect();
            let step = (e - s) / ws.len().max(1) as f64;
            for (i, w) in ws.iter().enumerate() {
                push(
                    &mut out,
                    w,
                    s + step * i as f64,
                    s + step * (i + 1) as f64,
                    src,
                );
            }
            continue;
        }
        for w in words {
            let text = w["word"].as_str().unwrap_or("").trim();
            let (Some(s), Some(e)) = (w["start"].as_f64(), w["end"].as_f64()) else {
                continue;
            };
            push(&mut out, text, s, e, src);
        }
    }
    out
}

fn push(out: &mut Vec<Word>, text: &str, s: f64, e: f64, src: &SpeechSource) {
    if text.is_empty() || s < src.in_s - 0.05 || s >= src.in_s + src.src_s {
        return;
    }
    let map = |t: f64| src.start_s + (t - src.in_s).max(0.0) / src.speed;
    let (start, end) = (map(s), map(e.min(src.in_s + src.src_s)));
    if start >= src.end_s {
        return;
    }
    out.push(Word {
        text: text.to_string(),
        start,
        end: end.min(src.end_s).max(start + 0.05),
    });
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Replace misheard phrases ({"blue lemon": "Lumen"}), keeping trailing punctuation.
pub fn apply_fixes(words: Vec<Word>, fixes: &BTreeMap<String, String>) -> Vec<Word> {
    let rules: Vec<(Vec<String>, &String)> = fixes
        .iter()
        .map(|(k, v)| (k.split_whitespace().map(norm).collect::<Vec<_>>(), v))
        .filter(|(k, _)| !k.is_empty())
        .collect();
    let mut out = Vec::with_capacity(words.len());
    let mut i = 0;
    'outer: while i < words.len() {
        for (pat, rep) in &rules {
            let n = pat.len();
            if i + n <= words.len() && (0..n).all(|j| norm(&words[i + j].text) == pat[j]) {
                let last = &words[i + n - 1].text;
                let tail: String = last
                    .chars()
                    .rev()
                    .take_while(|c| !c.is_alphanumeric())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                out.push(Word {
                    text: format!("{rep}{tail}"),
                    start: words[i].start,
                    end: words[i + n - 1].end,
                });
                i += n;
                continue 'outer;
            }
        }
        out.push(words[i].clone());
        i += 1;
    }
    out
}

/// Group words into chunks of at most `max_words`, breaking at sentence ends and pauses,
/// and set when each chunk shows: from its first word until the next chunk (or a moment
/// after its last word when a pause follows).
pub fn chunk(mut words: Vec<Word>, max_words: usize, strip_punct: bool) -> Vec<Chunk> {
    words.sort_by(|a, b| a.start.total_cmp(&b.start));
    let max_words = max_words.max(1);
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut cur: Vec<Word> = Vec::new();
    for w in words {
        if let Some(prev) = cur.last() {
            let sentence_end = prev.text.ends_with(['.', '!', '?']);
            let clause_end = prev.text.ends_with([',', ';', ':']) && cur.len() * 2 >= max_words;
            let pause = w.start - prev.end > 0.5;
            if cur.len() >= max_words || sentence_end || clause_end || pause {
                chunks.push(make(std::mem::take(&mut cur)));
            }
        }
        cur.push(w);
    }
    if !cur.is_empty() {
        chunks.push(make(cur));
    }
    // Punctuation was needed to find sentence ends; bold captions read cleaner without it.
    if strip_punct {
        for w in chunks.iter_mut().flat_map(|c| c.words.iter_mut()) {
            let t = w.text.trim_end_matches([',', '.', ';', ':']).to_string();
            if !t.is_empty() {
                w.text = t;
            }
        }
    }
    // Display times: hold until the next chunk unless there is a real pause.
    for i in 0..chunks.len() {
        let last_end = chunks[i].words.last().map_or(chunks[i].end, |w| w.end);
        let mut end = (last_end + 0.4).max(chunks[i].start + 0.4);
        if let Some(next) = chunks.get(i + 1)
            && (next.start - last_end < 0.7 || end > next.start)
        {
            end = next.start;
        }
        chunks[i].end = end.max(chunks[i].start + 0.05);
    }
    chunks
}

fn make(words: Vec<Word>) -> Chunk {
    Chunk {
        start: words.first().map_or(0.0, |w| w.start),
        end: words.last().map_or(0.0, |w| w.end),
        words,
        timed: true,
    }
}

/// While a chunk shows, which word is highlighted when: (from, to, word index).
pub fn highlight_spans(c: &Chunk) -> Vec<(f64, f64, usize)> {
    let n = c.words.len();
    (0..n)
        .map(|i| {
            let from = if i == 0 { c.start } else { c.words[i].start };
            let to = if i + 1 < n {
                c.words[i + 1].start
            } else {
                c.end
            };
            (from.max(c.start), to.min(c.end), i)
        })
        .filter(|(a, b, _)| b > a)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn w(text: &str, start: f64, end: f64) -> Word {
        Word {
            text: text.into(),
            start,
            end,
        }
    }

    #[test]
    fn words_move_onto_the_timeline() {
        let t = json!({"segments": [{"start": 0.0, "end": 3.0, "text": "a b c",
            "words": [{"word": " Hello", "start": 0.2, "end": 0.6},
                      {"word": " big", "start": 1.2, "end": 1.5},
                      {"word": " world.", "start": 2.6, "end": 3.0}]}]});
        // Trimmed to 1.0-2.5 s of the source, at double speed, starting at 10 s.
        let src = SpeechSource {
            asset: "a".into(),
            start_s: 10.0,
            in_s: 1.0,
            src_s: 1.5,
            speed: 2.0,
            end_s: 10.75,
        };
        let words = place_words(&t, &src);
        assert_eq!(words, vec![w("big", 10.1, 10.25)]);
    }

    #[test]
    fn fixes_replace_phrases() {
        let words = vec![
            w("Blue", 0.0, 0.3),
            w("lemon,", 0.3, 0.6),
            w("shine", 0.7, 1.0),
        ];
        let mut fixes = BTreeMap::new();
        fixes.insert("blue lemon".to_string(), "Lumen".to_string());
        let out = apply_fixes(words, &fixes);
        assert_eq!(out, vec![w("Lumen,", 0.0, 0.6), w("shine", 0.7, 1.0)]);
    }

    #[test]
    fn chunks_break_on_count_sentences_and_pauses() {
        let words = vec![
            w("One", 0.0, 0.2),
            w("two", 0.25, 0.4),
            w("three", 0.45, 0.6),
            w("four.", 0.65, 0.9),
            w("Five", 1.0, 1.2),
            w("six", 2.5, 2.7),
        ];
        let c = chunk(words, 3, true);
        let texts: Vec<String> = c.iter().map(Chunk::text).collect();
        assert_eq!(texts, vec!["One two three", "four", "Five", "six"]);
        assert_eq!(c[0].end, c[1].start, "held until the next chunk");
        assert!(
            (c[2].end - 1.6).abs() < 1e-9,
            "a pause follows: shown 0.4 s more"
        );
        let spans = highlight_spans(&c[0]);
        assert_eq!(spans.len(), 3);
        assert_eq!((spans[1].0, spans[1].1), (0.25, 0.45));
        assert_eq!(spans[2].1, c[0].end);
    }
}
