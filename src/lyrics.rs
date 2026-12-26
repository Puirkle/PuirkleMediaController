//! Finds time-synced lyrics for the current song and tells which line belongs
//! to a playback position. Sources, in order: the video's own YouTube
//! subtitles (when the floating player picked them up), lrclib.net, NetEase
//! Cloud Music, Kugou; and finally lyrics the app wrote itself by recognising
//! the singing.
//! Japanese lines get a romaji reading.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::media::Track;

const RETRY_FAILED_AFTER: Duration = Duration::from_secs(60);
/// Length difference (seconds) that counts as certainly the same recording.
const SURE_DIFF: f64 = 3.0;
/// Largest length difference still accepted (music videos add intros/outros).
const MAX_DIFF: f64 = 15.0;
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                          (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct Line {
    /// Start time in seconds.
    pub time: f64,
    pub text: String,
    /// Latin-letter reading for Japanese lines.
    pub romaji: Option<String>,
}

/// Lines sorted by start time.
pub type Lines = Arc<Vec<Line>>;

/// Lyrics plus where they came from (shown in the settings page).
pub struct Found {
    pub lines: Lines,
    pub source: &'static str,
}

enum Entry {
    Found(Lines, &'static str),
    Missing,
    Failed(Instant),
}

type Outcome = (String, Result<Option<Found>, String>);

pub struct Lookup {
    cache: HashMap<String, Entry>,
    pending: HashSet<String>,
    tx: Sender<Outcome>,
    rx: Receiver<Outcome>,
    generated: crate::generated::Store,
    captions: crate::captions::Store,
}

impl Lookup {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            cache: HashMap::new(),
            pending: HashSet::new(),
            tx,
            rx,
            generated: crate::generated::Store::default(),
            captions: crate::captions::Store::default(),
        }
    }

    /// Where the lyrics `get` returns for this song came from.
    pub fn source(&mut self, track: &Track) -> Option<&'static str> {
        if self.captions.get(track).is_some() {
            return Some("YouTube captions");
        }
        match self.cache.get(&track.key()) {
            Some(Entry::Found(_, source)) => Some(*source),
            Some(Entry::Missing) => self.generated.get(track).map(|_| "written by ear"),
            _ => None,
        }
    }

    /// True once every source has been tried for this song and none had lyrics.
    pub fn missing(&self, track: &Track) -> bool {
        matches!(self.cache.get(&track.key()), Some(Entry::Missing))
    }

    pub fn get(&mut self, track: &Track) -> Option<Lines> {
        while let Ok((key, outcome)) = self.rx.try_recv() {
            self.pending.remove(&key);
            if self.cache.len() > 100 {
                self.cache.clear();
            }
            let entry = match outcome {
                Ok(Some(found)) => Entry::Found(found.lines, found.source),
                Ok(None) => Entry::Missing,
                Err(_) => Entry::Failed(Instant::now()),
            };
            self.cache.insert(key, entry);
        }

        // The video's own subtitles beat every other source: they are timed
        // to this exact video.
        if !track.title.trim().is_empty() {
            if let Some(lines) = self.captions.get(track) {
                return Some(lines);
            }
        }
        if track.title.trim().is_empty() || track.duration <= 0.0 {
            return None;
        }
        let key = track.key();
        match self.cache.get(&key) {
            Some(Entry::Found(lines, _)) => return Some(lines.clone()),
            // No source has them: fall back to lyrics written by ear, if any.
            Some(Entry::Missing) => return self.generated.get(track),
            Some(Entry::Failed(at)) if at.elapsed() < RETRY_FAILED_AFTER => return None,
            _ => {}
        }
        if self.pending.insert(key.clone()) {
            let tx = self.tx.clone();
            let (title, artist, duration) =
                (track.title.clone(), track.artist.clone(), track.duration);
            std::thread::spawn(move || {
                let _ = tx.send((key, search(&title, &artist, duration)));
            });
        }
        None
    }
}

/// The line being sung at `position`, plus the one after it.
pub fn current(lines: &[Line], position: f64) -> (Option<&Line>, Option<&Line>) {
    let at = position + 0.25; // show a line a touch early so it reads in time
    let next = lines.partition_point(|line| line.time <= at);
    (next.checked_sub(1).and_then(|i| lines.get(i)), lines.get(next))
}

/// Tries every source in order.
pub fn search(title: &str, artist: &str, duration: f64) -> Result<Option<Found>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(8))
        .build();
    let artist = artist.trim();
    let names = song_names(title, artist);

    // Only lrclib's failure is reported (so the lookup is retried later); the
    // other sources are best-effort and their errors just mean "nothing here".
    let mut lrclib_error = None;
    let mut found: Option<(Vec<Line>, &'static str)> = None;
    if found.is_none() {
        match search_lrclib(&agent, &names, artist, duration) {
            Ok(lines) => found = lines.map(|l| (l, "lrclib.net")),
            Err(error) => lrclib_error = Some(error),
        }
    }
    if found.is_none() {
        found = search_netease(&agent, &names, artist, duration)
            .ok()
            .flatten()
            .map(|l| (l, "NetEase Cloud Music"));
    }
    if found.is_none() {
        found = search_kugou(&agent, &names, artist, duration)
            .ok()
            .flatten()
            .map(|l| (l, "Kugou"));
    }
    match found {
        Some((mut lines, source)) => {
            add_romaji(&mut lines);
            Ok(Some(Found {
                lines: Arc::new(lines),
                source,
            }))
        }
        None => lrclib_error.map_or(Ok(None), Err),
    }
}

/// Prints what each source returns for a song (used by `--dump`).
pub fn debug_sources(title: &str, artist: &str, duration: f64) {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(8))
        .build();
    let names = song_names(title, artist);
    let count = |r: Result<Option<Vec<Line>>, String>| match r {
        Ok(Some(lines)) => format!("{} lines, first: {:?}", lines.len(), lines.iter().find(|l| !l.text.is_empty()).map(|l| &l.text)),
        Ok(None) => "nothing".to_string(),
        Err(error) => format!("error: {error}"),
    };
    println!("  song name guesses: {names:?}");
    println!("  lrclib.net: {}", count(search_lrclib(&agent, &names, artist.trim(), duration)));
    println!("  NetEase: {}", count(search_netease(&agent, &names, artist.trim(), duration)));
    println!("  Kugou: {}", count(search_kugou(&agent, &names, artist.trim(), duration)));
}

// ------------------------------------------------------------------ Kugou

fn search_kugou(
    agent: &ureq::Agent,
    names: &[String],
    artist: &str,
    duration: f64,
) -> Result<Option<Vec<Line>>, String> {
    for name in names.iter().take(2) {
        let query = format!("{name} {artist}");
        let url = format!(
            "http://mobilecdn.kugou.com/api/v3/search/song?format=json&keyword={}&page=1&pagesize=10",
            percent_encode(query.trim())
        );
        let found = fetch_json(agent.get(&url).set("User-Agent", BROWSER_UA))?;
        let best = found
            .pointer("/data/info")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|song| {
                let hash = song.get("hash")?.as_str()?.to_string();
                let length = song.get("duration")?.as_f64()?;
                let same = names.iter().any(|n| related(n, song.get("songname").and_then(Value::as_str).unwrap_or("")));
                let diff = (length - duration).abs();
                (same && diff <= MAX_DIFF && !hash.is_empty()).then_some((diff, hash, length))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, hash, length)) = best else { continue };

        let url = format!(
            "http://krcs.kugou.com/search?ver=1&man=yes&client=mobi&keyword=&duration={}&hash={hash}",
            (length * 1000.0) as u64
        );
        let candidates = fetch_json(agent.get(&url).set("User-Agent", BROWSER_UA))?;
        let Some(first) = candidates.pointer("/candidates/0") else { continue };
        let text_of = |v: Option<&Value>| match v {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let (id, access) = (text_of(first.get("id")), text_of(first.get("accesskey")));
        if id.is_empty() || access.is_empty() {
            continue;
        }
        let url = format!(
            "http://lyrics.kugou.com/download?ver=1&client=pc&id={id}&accesskey={access}&fmt=lrc&charset=utf8"
        );
        let lyric = fetch_json(agent.get(&url).set("User-Agent", BROWSER_UA))?;
        let Some(text) = lyric.get("content").and_then(Value::as_str).and_then(base64_text) else {
            continue;
        };
        let mut lines = parse_lrc(&text);
        lines.retain(|l| !l.text.contains(" : ") && !l.text.contains("："));
        // Kugou opens with a "Song - Artist" credit line.
        if lines.first().is_some_and(|l| l.text.contains(" - ")) {
            lines.remove(0);
        }
        if lines.len() >= 4 {
            return Ok(Some(lines));
        }
    }
    Ok(None)
}

/// Decodes standard base64 into UTF-8 text.
fn base64_text(encoded: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(encoded.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for c in encoded.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        buffer = (buffer << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    String::from_utf8(bytes).ok()
}

// ----------------------------------------------------------------- lrclib

fn search_lrclib(
    agent: &ureq::Agent,
    names: &[String],
    artist: &str,
    duration: f64,
) -> Result<Option<Vec<Line>>, String> {
    let wanted: Vec<String> = names.iter().map(|n| normalize(n)).collect();
    // (length difference, lyrics) of the best candidate seen so far.
    let mut close: Option<(f64, String)> = None;
    let mut same_name: Option<(f64, String)> = None;
    let mut errors = 0;

    let mut queries: Vec<String> = Vec::new();
    for name in names {
        for query in [format!("{name} {artist}"), name.clone()] {
            let query = query.trim().to_string();
            if !query.is_empty() && !queries.contains(&query) {
                queries.push(query);
            }
        }
    }
    queries.truncate(6);
    let total = queries.len();

    for query in queries {
        let url = format!("https://lrclib.net/api/search?q={}", percent_encode(&query));
        let results = match fetch_json(agent.get(&url).set("User-Agent", "media-controller/0.3")) {
            Ok(v) => v,
            Err(_) => {
                errors += 1;
                continue;
            }
        };
        for result in results.as_array().into_iter().flatten() {
            let Some(synced) = result.get("syncedLyrics").and_then(Value::as_str) else {
                continue;
            };
            if synced.trim().is_empty() {
                continue;
            }
            let diff = (result.get("duration").and_then(Value::as_f64).unwrap_or(0.0) - duration).abs();
            let name = result.get("trackName").and_then(Value::as_str).unwrap_or("");
            let by = result.get("artistName").and_then(Value::as_str).unwrap_or("");
            // Length alone is not proof: another song by the same uploader can
            // be just as long. The title has to relate too, or (for titles in
            // another script) the artist plus a near-exact length.
            let same_song = names.iter().any(|n| related(n, name))
                || (diff <= 1.5 && related(artist, by) && !shares_latin(names, name));
            if !same_song {
                continue;
            }
            if diff <= MAX_DIFF && close.as_ref().is_none_or(|(d, _)| diff < *d) {
                close = Some((diff, synced.to_string()));
            }
            if wanted.contains(&normalize(name)) && same_name.as_ref().is_none_or(|(d, _)| diff < *d) {
                same_name = Some((diff, synced.to_string()));
            }
        }
        if close.as_ref().is_some_and(|(d, _)| *d <= SURE_DIFF) {
            break;
        }
    }

    // Prefer a length match; otherwise a same-titled song (timing may drift).
    match close.or(same_name) {
        Some((_, synced)) => Ok(Some(parse_lrc(&synced)).filter(|l| !l.is_empty())),
        None if errors == total && total > 0 => Err("lrclib unreachable".into()),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------- NetEase

fn search_netease(
    agent: &ureq::Agent,
    names: &[String],
    artist: &str,
    duration: f64,
) -> Result<Option<Vec<Line>>, String> {
    let wanted: Vec<String> = names.iter().map(|n| normalize(n)).collect();
    for name in names.iter().take(2) {
        let query = format!("{name} {artist}");
        let url = format!(
            "https://music.163.com/api/search/get?s={}&type=1&limit=10",
            percent_encode(query.trim())
        );
        let found = fetch_json(
            agent
                .get(&url)
                .set("User-Agent", BROWSER_UA)
                .set("Referer", "https://music.163.com/"),
        )?;
        let songs = found.pointer("/result/songs").and_then(Value::as_array);
        let best = songs
            .into_iter()
            .flatten()
            .filter_map(|song| {
                let id = song.get("id")?.as_i64()?;
                let diff = (song.get("duration")?.as_f64()? / 1000.0 - duration).abs();
                let name = song.get("name")?.as_str()?;
                let same = wanted.contains(&normalize(name)) || names.iter().any(|n| related(n, name));
                (same && diff <= MAX_DIFF).then_some((diff, id))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, id)) = best else { continue };

        let url = format!("https://music.163.com/api/song/lyric?id={id}&lv=1&rv=1");
        let lyric = fetch_json(
            agent
                .get(&url)
                .set("User-Agent", BROWSER_UA)
                .set("Referer", "https://music.163.com/"),
        )?;
        let text = |path: &str| lyric.pointer(path).and_then(Value::as_str).unwrap_or("");
        let mut lines = parse_lrc(text("/lrc/lyric"));
        // Credit lines ("作词 : ...") carry a timestamp but are not lyrics.
        lines.retain(|l| !l.text.contains(" : ") && !l.text.contains("："));
        if lines.len() < 4 {
            continue;
        }
        // NetEase often ships a human-made romaji track with the same timestamps.
        let romaji = parse_lrc(text("/romalrc/lyric"));
        for line in &mut lines {
            line.romaji = romaji
                .iter()
                .find(|r| (r.time - line.time).abs() < 0.02 && !r.text.is_empty())
                .map(|r| r.text.clone());
        }
        return Ok(Some(lines));
    }
    Ok(None)
}

fn fetch_json(request: ureq::Request) -> Result<Value, String> {
    let body = request
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

// ----------------------------------------------------------------- romaji

/// Adds a romaji reading to lines of Japanese songs that don't have one yet.
pub(crate) fn add_romaji(lines: &mut [Line]) {
    let is_kana = |c: char| ('\u{3040}'..='\u{30ff}').contains(&c);
    let is_kanji = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
    // Kana anywhere means Japanese; kanji-only lyrics are Chinese, where a
    // Japanese reading would be wrong.
    if !lines.iter().any(|l| l.text.chars().any(is_kana)) {
        return;
    }
    for line in lines {
        if line.romaji.is_none() && line.text.chars().any(|c| is_kana(c) || is_kanji(c)) {
            let reading = kakasi::convert(&line.text).romaji;
            let reading = reading.split_whitespace().collect::<Vec<_>>().join(" ");
            if !reading.is_empty() {
                line.romaji = Some(reading);
            }
        }
    }
}

// ------------------------------------------------------------ title clean

/// Video titles carry extras ("【Official Music Video】", "Artist - Song"), so
/// list the likely song names from most to least specific.
fn song_names(title: &str, artist: &str) -> Vec<String> {
    let clean = strip_noise(&strip_brackets(title));
    let mut names: Vec<String> = Vec::new();

    // Japanese releases put the song name in corner brackets: Artist「Song」.
    for (open, close) in [('「', '」'), ('『', '』')] {
        if let Some(inner) = between(title, open, close) {
            names.push(inner);
        }
    }
    for part in clean.split(['/', '|', '／', '｜']) {
        // "Artist - Song", also with en/em dashes.
        match part.split_once(" - ").or_else(|| part.split_once(" – ")).or_else(|| part.split_once(" — ")) {
            Some((before, song)) => {
                names.push(song.to_string());
                names.push(before.to_string());
            }
            None => names.push(part.to_string()),
        }
    }
    names.push(clean);

    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim().trim_matches(['"', '\'', '“', '”']).trim().to_string();
        if !name.is_empty() && !out.contains(&name) && !just_credit(&name, artist) {
            out.push(name);
        }
    }
    out.truncate(4);
    out
}

/// True when `part` of a title only credits the performer ("Shania Yan
/// Cover", "covered by X", "X ver."), so it is no song name: as one it would
/// match every other upload with the same credit.
fn just_credit(part: &str, artist: &str) -> bool {
    const WORDS: [&str; 10] = ["cover", "covered", "by", "ver", "version", "feat", "ft", "official", "歌ってみた", "翻唱"];
    let artist = normalize(artist);
    let mut rest = part.to_lowercase();
    for word in WORDS {
        rest = rest.replace(word, " ");
    }
    let rest = normalize(&rest);
    rest.is_empty() || (!artist.is_empty() && (rest == artist || artist.contains(&rest)))
}

/// Drops trailing tags that are about the upload, not the song.
fn strip_noise(text: &str) -> String {
    const TAGS: [&str; 12] = [
        "official music video", "official video", "official audio", "official mv",
        "music video", "lyric video", "lyrics video", "official lyric", "audio",
        "lyrics", "mv", "m/v",
    ];
    let mut out = text.trim().to_string();
    loop {
        let lower = out.to_lowercase();
        let Some(tag) = TAGS.iter().find(|t| lower.ends_with(*t)) else {
            break;
        };
        // Only strip a whole trailing word (so "Bad Audio" keeps nothing odd,
        // but "Maudio" is left alone).
        let Some(cut) = out.len().checked_sub(tag.len()).filter(|c| out.is_char_boundary(*c)) else {
            break;
        };
        if cut > 0 && !out[..cut].ends_with([' ', '-', '|', '/']) {
            break;
        }
        out = out[..cut].trim_end_matches([' ', '-', '|', '/']).to_string();
        if out.is_empty() {
            return text.trim().to_string();
        }
    }
    out
}

fn between(text: &str, open: char, close: char) -> Option<String> {
    let start = text.find(open)? + open.len_utf8();
    let end = text[start..].find(close)? + start;
    Some(text[start..end].to_string())
}

/// Removes "(...)", "[...]", "【...】" and corner-bracket groups.
fn strip_brackets(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '(' | '[' | '【' | '（' | '「' | '『' => depth += 1,
            ')' | ']' | '】' | '）' | '」' | '』' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// True when `name` and one of our song names both use Latin letters. Then a
/// title mismatch is real (another song), not just a different alphabet.
fn shares_latin(names: &[String], name: &str) -> bool {
    let latin = |text: &str| text.chars().filter(|c| c.is_ascii_alphabetic()).count() >= 3;
    latin(name) && names.iter().any(|n| latin(n))
}

/// True when one name contains the other (ignoring case, spaces and
/// punctuation) and they are of similar length. The length check matters:
/// a video title "Song - ABC" yields "ABC" (the artist) as a possible song
/// name, and without it every track with "ABC" in its name would match.
fn related(a: &str, b: &str) -> bool {
    let (a, b) = (normalize(a), normalize(b));
    let (short, long) = (a.chars().count().min(b.chars().count()), a.chars().count().max(b.chars().count()));
    short >= 2 && short * 5 >= long * 2 && (a.contains(&b) || b.contains(&a))
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Parses LRC text: "[mm:ss.xx] line", possibly several timestamps per line.
fn parse_lrc(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(tag) = rest.strip_prefix('[') {
            let Some(end) = tag.find(']') else { break };
            match parse_stamp(&tag[..end]) {
                Some(secs) => stamps.push(secs),
                None => break,
            }
            rest = tag[end + 1..].trim_start();
        }
        for time in stamps {
            lines.push(Line {
                time,
                text: rest.trim().to_string(),
                romaji: None,
            });
        }
    }
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    lines
}

fn parse_stamp(stamp: &str) -> Option<f64> {
    let (minutes, seconds) = stamp.split_once(':')?;
    // NetEase sometimes writes "mm:ss:xx".
    let seconds = seconds.replacen(':', ".", 1);
    Some(minutes.trim().parse::<f64>().ok()? * 60.0 + seconds.trim().parse::<f64>().ok()?)
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn performer_credit_is_not_a_song_name() {
        let names = song_names("Kokoronashi \"心做し\" | Shania Yan Cover", "Shania Yan");
        assert!(names.iter().any(|n| n.contains("Kokoronashi")), "{names:?}");
        assert!(!names.iter().any(|n| just_credit(n, "Shania Yan")), "{names:?}");
        assert!(!names.contains(&"Shania Yan Cover".to_string()), "{names:?}");
    }

    #[test]
    fn other_song_by_same_artist_is_rejected() {
        let names = song_names("Kokoronashi \"心做し\" | Shania Yan Cover", "Shania Yan");
        assert!(!names.iter().any(|n| related(n, "Angel Baby | Shania Yan Cover")));
        assert!(shares_latin(&names, "Angel Baby | Shania Yan Cover"));
    }

    #[test]
    fn ordinary_titles_keep_their_song_name() {
        let names = song_names("YOASOBI「アイドル」 Official Music Video", "YOASOBI");
        assert_eq!(names.first().map(String::as_str), Some("アイドル"));
        assert!(song_names("Adele - Easy On Me (Official Video)", "Adele").contains(&"Easy On Me".to_string()));
    }
}
