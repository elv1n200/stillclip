//! Offline accuracy check for Stillclip's VALORANT killfeed detection.
//!
//! `scan` runs the app's real OCR on a recording and writes a trace of the raw
//! words per frame. `eval` replays a trace through the app's real interpretation,
//! tracker, round and grouping code and compares the result with hand-made
//! labels. Replaying needs no OCR, so rule changes can be checked in seconds.
//!
//! The detection modules are included from the app sources, not copied.
#[path = "../../../src/feed.rs"]
#[allow(dead_code)]
mod feed;
#[path = "../../../src/i18n.rs"]
#[allow(dead_code)]
mod i18n;
#[path = "../../../src/valorant.rs"]
#[allow(dead_code)]
mod valorant;

mod labels;
mod report;

use feed::{Raw, Reader, Region};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

const USAGE: &str = "\
stillclip-eval: offline accuracy check for the VALORANT killfeed detection

USAGE
  stillclip-eval scan <video> --trace <out.jsonl> [--region L,T,W,H]
                 [--models DIR] [--start SEC] [--end SEC] [--ffmpeg PATH]
  stillclip-eval eval <trace.jsonl> --player NAME [--labels labels.csv]
                 [--draft out.csv] [--report out.json] [--tolerance SEC]
                 [--live] [--min-kills N] [--dump FROM-TO]

scan   Decodes 2 frames per second exactly like the app and stores the raw OCR
       words of the killfeed and round HUD. Slow (OCR), run once per video.
eval   Replays a trace through the app's detection. With --labels it reports
       correct, missed, false and duplicate kills and round changes. --draft
       writes every detection as a labels file to correct by hand. --dump
       prints the OCR words and own rows per frame in a time range.

Region defaults to the app default 0.55,0.02,0.44,0.30 (fractions of the frame).
Models default to $STILLCLIP_MODELS_DIR, then ./models.";

#[derive(Serialize, Deserialize)]
struct Header {
    version: u32,
    video: String,
    region: Region,
    start: f64,
}

#[derive(Serialize, Deserialize)]
struct Frame {
    t: f64,
    ms: u32,
    raw: Raw,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("scan") => scan(&args[1..]),
        Some("eval") => eval(&args[1..]),
        _ => {
            println!("{USAGE}");
            return;
        }
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

struct Options {
    positional: Vec<String>,
    named: HashMap<String, String>,
    flags: Vec<String>,
}
fn options(args: &[String], flags: &[&str]) -> Result<Options, String> {
    let mut out = Options {
        positional: Vec::new(),
        named: HashMap::new(),
        flags: Vec::new(),
    };
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(name) = arg.strip_prefix("--") {
            if flags.contains(&name) {
                out.flags.push(name.into());
            } else {
                let value = iter.next().ok_or(format!("--{name} needs a value"))?;
                out.named.insert(name.into(), value.clone());
            }
        } else {
            out.positional.push(arg.clone());
        }
    }
    Ok(out)
}
impl Options {
    fn number(&self, name: &str) -> Result<Option<f64>, String> {
        self.named
            .get(name)
            .map(|v| labels::seconds(v).ok_or(format!("--{name}: invalid number {v}")))
            .transpose()
    }
}

fn parse_region(value: &str) -> Result<Region, String> {
    let parts: Vec<f64> = value
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .map_err(|_| format!("invalid region {value}"))?;
    let [left, top, width, height] = parts[..] else {
        return Err("region needs four values L,T,W,H".into());
    };
    let region = Region {
        left,
        top,
        width,
        height,
    };
    region
        .valid()
        .then_some(region)
        .ok_or(format!("region {value} is outside the frame or too small"))
}

fn scan(args: &[String]) -> Result<(), String> {
    let o = options(args, &[])?;
    let [video] = &o.positional[..] else {
        return Err("scan needs exactly one video".into());
    };
    let trace = PathBuf::from(o.named.get("trace").ok_or("scan needs --trace <out.jsonl>")?);
    let region = match o.named.get("region") {
        Some(v) => parse_region(v)?,
        None => Region::default(),
    };
    let models = o
        .named
        .get("models")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("STILLCLIP_MODELS_DIR").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("models"));
    let ffmpeg = o.named.get("ffmpeg").cloned().unwrap_or("ffmpeg".into());
    let start = o.number("start")?.unwrap_or(0.0);
    let end = o.number("end")?;
    let reader = Reader::load_from(&models)
        .map_err(|e| format!("{e} (models: {})", models.display()))?;

    // Same decoding filter and BMP intermediate as killfeed::decode_frames,
    // streamed instead of written to files in ten-second batches.
    let mut cmd = Command::new(&ffmpeg);
    cmd.args(["-hide_banner", "-v", "error", "-nostdin", "-ss"])
        .arg(format!("{start:.6}"))
        .arg("-i")
        .arg(video);
    if let Some(end) = end {
        cmd.arg("-t").arg(format!("{:.6}", end - start));
    }
    cmd.args([
        "-vf",
        "fps=2,scale=w='min(1920,iw)':h='min(1080,ih)':force_original_aspect_ratio=decrease",
        "-an",
        "-c:v",
        "bmp",
        "-f",
        "image2pipe",
        "-",
    ])
    .stdout(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {ffmpeg}: {e}"))?;
    let mut input = BufReader::new(child.stdout.take().unwrap());
    let mut out = BufWriter::new(fs::File::create(&trace).map_err(|e| e.to_string())?);
    let header = Header {
        version: 1,
        video: Path::new(video)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        region,
        start,
    };
    writeln!(out, "{}", serde_json::to_string(&header).unwrap()).map_err(|e| e.to_string())?;
    let began = Instant::now();
    let mut index = 0usize;
    let mut total_ms = 0u64;
    while let Some(bytes) = next_bmp(&mut input)? {
        let pixels = image::load_from_memory(&bytes)
            .map_err(|e| e.to_string())?
            .into_rgb8();
        let clock = Instant::now();
        let raw = reader.read(&pixels, region)?;
        let ms = clock.elapsed().as_millis() as u32;
        total_ms += ms as u64;
        let frame = Frame {
            t: start + index as f64 * 0.5,
            ms,
            raw,
        };
        writeln!(out, "{}", serde_json::to_string(&frame).unwrap())
            .map_err(|e| e.to_string())?;
        index += 1;
        if index % 120 == 0 {
            eprintln!(
                "{} video, {:.0} ms OCR per frame",
                labels::clock(frame.t),
                total_ms as f64 / index as f64
            );
        }
    }
    out.flush().map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("ffmpeg failed with {status}"));
    }
    eprintln!(
        "{index} frames in {:.0} s, {:.0} ms OCR per frame -> {}",
        began.elapsed().as_secs_f64(),
        total_ms as f64 / index.max(1) as f64,
        trace.display()
    );
    Ok(())
}

/// Read one BMP from an image2pipe stream; the header stores the file size.
fn next_bmp(input: &mut impl Read) -> Result<Option<Vec<u8>>, String> {
    let mut head = [0u8; 6];
    match input.read_exact(&mut head) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.to_string()),
    }
    if &head[..2] != b"BM" {
        return Err("unexpected ffmpeg output (no BMP header)".into());
    }
    let size = u32::from_le_bytes(head[2..6].try_into().unwrap()) as usize;
    if size < 54 {
        return Err("invalid BMP size from ffmpeg".into());
    }
    let mut bytes = head.to_vec();
    bytes.resize(size, 0);
    input
        .read_exact(&mut bytes[6..])
        .map_err(|e| e.to_string())?;
    Ok(Some(bytes))
}

pub(crate) struct Detection {
    pub kills: Vec<valorant::Kill>,
    pub rounds: Vec<f64>,
    pub moments: Vec<valorant::Moment>,
    pub frames: usize,
    pub frames_with_rows: usize,
    pub ocr_ms: f64,
    pub end: f64,
}

/// The same per-frame sequence as killfeed::analyze.
fn detect(
    frames: &[Frame],
    player: &str,
    live: bool,
    preferences: valorant::Preferences,
) -> Detection {
    let mut tracker = if live {
        valorant::Tracker::live()
    } else {
        valorant::Tracker::default()
    };
    let mut rounds = valorant::Rounds::default();
    let mut moments = valorant::Moments::new(preferences);
    let mut out = Detection {
        kills: Vec::new(),
        rounds: Vec::new(),
        moments: Vec::new(),
        frames: frames.len(),
        frames_with_rows: 0,
        ocr_ms: frames.iter().map(|f| f.ms as f64).sum::<f64>() / frames.len().max(1) as f64,
        end: frames.last().map_or(0.0, |f| f.t),
    };
    for frame in frames {
        let observation = feed::interpret(&frame.raw, player);
        out.frames_with_rows += usize::from(!observation.rows.is_empty());
        for event in tracker.frame(frame.t, &observation.rows) {
            out.kills.push(event.clone());
            moments.event(event);
        }
        if rounds.frame(frame.t, observation.score, observation.round_banner) {
            out.rounds.push(frame.t);
            moments.boundary();
        }
        moments.advance(frame.t);
        out.moments.extend(moments.take_ready(frame.t, false));
    }
    out.moments.extend(moments.take_ready(out.end, true));
    out
}

/// Print what the rules see per frame, for debugging a missed or false event.
fn dump(frames: &[Frame], player: &str, range: &str) -> Result<(), String> {
    let (from, to) = range
        .split_once('-')
        .and_then(|(a, b)| Some((labels::seconds(a)?, labels::seconds(b)?)))
        .ok_or("--dump needs FROM-TO, e.g. 1:05-1:20")?;
    for frame in frames.iter().filter(|f| f.t >= from && f.t <= to) {
        let o = feed::interpret(&frame.raw, player);
        let words = |list: &[feed::Word]| {
            let mut list = list.to_vec();
            list.sort_by_key(|w| (w.y, w.x));
            list.iter()
                .map(|w| format!("{}@{},{}", w.text, w.x, w.y))
                .collect::<Vec<_>>()
                .join(" ")
        };
        println!("{} feed: {}", labels::clock(frame.t), words(&frame.raw.feed));
        println!("         hud: {}", words(&frame.raw.hud));
        for row in &o.rows {
            println!(
                "         own row: {} ({})",
                row.text,
                if row.exact { "exact" } else { "similar" }
            );
        }
        println!(
            "         score: {:?}, round banner: {}",
            o.score, o.round_banner
        );
    }
    Ok(())
}

fn load_trace(path: &Path) -> Result<(Header, Vec<Frame>), String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut lines = BufReader::new(file).lines();
    let header: Header = serde_json::from_str(
        &lines
            .next()
            .ok_or("empty trace")?
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("trace header: {e}"))?;
    let mut frames = Vec::new();
    for (n, line) in lines.enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        frames.push(
            serde_json::from_str(&line).map_err(|e| format!("trace line {}: {e}", n + 2))?,
        );
    }
    Ok((header, frames))
}

fn eval(args: &[String]) -> Result<(), String> {
    let o = options(args, &["live"])?;
    let [trace] = &o.positional[..] else {
        return Err("eval needs exactly one trace".into());
    };
    let player = o.named.get("player").ok_or("eval needs --player NAME")?;
    feed::validate_name(player)?;
    let (header, frames) = load_trace(Path::new(trace))?;
    let mut preferences = valorant::Preferences::default();
    if let Some(n) = o.number("min-kills")? {
        preferences.min_kills = n as u32;
    }
    if let Some(range) = o.named.get("dump") {
        dump(&frames, player, range)?;
    }
    let detection = detect(&frames, player, o.flags.iter().any(|f| f == "live"), preferences);
    if let Some(path) = o.named.get("draft") {
        fs::write(path, labels::draft(&detection)).map_err(|e| e.to_string())?;
        eprintln!("draft labels -> {path}");
    }
    let truth = o
        .named
        .get("labels")
        .map(|p| labels::load(Path::new(p)))
        .transpose()?;
    let tolerance = o.number("tolerance")?.unwrap_or(4.0);
    let result = report::build(&header.video, &detection, truth.as_ref(), tolerance);
    print!("{}", report::text(&result));
    if let Some(path) = o.named.get("report") {
        fs::write(path, serde_json::to_string_pretty(&result).unwrap())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
