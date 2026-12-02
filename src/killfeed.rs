//! Shared local image reader for review and automatic VALORANT highlights.
//! It observes saved video pixels only; game state is never accessed.
use crate::{capture::command, export::Snapshot, i18n::text, jobs::Control, recorder};
pub use crate::feed::{validate_name, Reader, Region};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

impl Reader {
    pub fn load() -> Result<Self, String> {
        let root = models_dir().ok_or(text(
            "OCR-Modelle fehlen. Nutze den vollständigen Installer.",
            "OCR models are missing. Use the complete installer.",
        ))?;
        Self::load_from(&root)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Suggestion {
    pub at: f64,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub events: Vec<f64>,
    pub kills: usize,
    pub confidence: crate::valorant::Confidence,
}

#[derive(Clone, Debug, Serialize)]
pub struct Review {
    pub suggestions: Vec<Suggestion>,
    pub samples: usize,
    pub recognized_rows: usize,
}

pub fn decode_frames(
    ffmpeg: &Path,
    input: &Path,
    directory: &Path,
    start: f64,
    length: f64,
    control: &Control,
) -> Result<Vec<PathBuf>, String> {
    control.check()?;
    let mut cmd = command(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000 | 0x00004000); // No window; below-normal priority.
    }
    cmd.args([
        "-hide_banner",
        "-v",
        "error",
        "-nostdin",
        "-y",
        "-threads",
        "1",
        "-ss",
    ])
    .arg(format!("{start:.6}"))
    .arg("-i")
    .arg(input)
    .arg("-t")
    .arg(format!("{length:.6}"))
    .args([
        "-vf",
        "fps=2,scale=w='min(1920,iw)':h='min(1080,ih)':force_original_aspect_ratio=decrease",
        "-an",
        "-threads",
        "1",
        "-c:v",
        "bmp",
        "-frames:v",
        "24",
    ])
    .arg(directory.join("frame-%03d.bmp"));
    let result = control.run(
        &mut cmd,
        length,
        text("Spielereignisse lesen", "Reading game events"),
    )?;
    if !result.status.success() {
        return Err(recorder::diagnostic(&result.stderr));
    }
    Ok((1..=24)
        .map(|i| directory.join(format!("frame-{i:03}.bmp")))
        .take_while(|p| p.is_file())
        .collect())
}

pub fn models_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::var_os("STILLCLIP_MODELS_DIR").map(PathBuf::from),
        Some(crate::settings::application_dir().join("models")),
        std::env::current_dir().ok().map(|p| p.join("models")),
    ];
    candidates.into_iter().flatten().find(|p| {
        p.join("text-detection.onnx").is_file() && p.join("text-recognition.onnx").is_file()
    })
}

pub fn analyze(
    ffmpeg: &Path,
    input: &Path,
    scratch: &Path,
    player: &str,
    region: Region,
    start: f64,
    end: f64,
    before: f64,
    after: f64,
    control: &Control,
) -> Result<Review, String> {
    validate_name(player)?;
    if !region.valid() {
        return Err(text("Ungültiger Killfeed-Bereich.", "Invalid killfeed region.").into());
    }
    let info = recorder::probe_media(ffmpeg, input)?;
    if !start.is_finite()
        || !end.is_finite()
        || start < 0.0
        || end <= start
        || end > info.duration + 0.1
        || end - start > 1800.0
    {
        return Err(text(
            "Wähle für die experimentelle Analyse einen Bereich von maximal 30 Minuten.",
            "Select a range of up to 30 minutes for experimental analysis.",
        )
        .into());
    }
    control.progress(
        0.01,
        text("Lokale OCR-Modelle laden", "Loading local OCR models"),
    );
    let reader = Reader::load()?;
    let staging = Snapshot::new(scratch, &[])?;
    let mut tracker = crate::valorant::Tracker::default();
    let mut rounds = crate::valorant::Rounds::default();
    let mut moments = crate::valorant::Moments::new(crate::valorant::Preferences::default());
    let mut found = Vec::new();
    let mut samples = 0;
    let mut recognized_rows = 0;
    let mut at = start;
    while at < end {
        control.check()?;
        let length = (end - at).min(10.0);
        let frames = decode_frames(
            ffmpeg,
            input,
            &staging.dir,
            at,
            length,
            &control.part(0.02 + 0.95 * (at - start) / (end - start), 0.0),
        )?;
        for (index, path) in frames.iter().enumerate() {
            control.check()?;
            let time = (at + index as f64 * 0.5).min(end);
            let pixels = image::open(path).map_err(|e| e.to_string())?.into_rgb8();
            let observation = reader.observe(&pixels, player, region)?;
            recognized_rows += observation.rows.len();
            for event in tracker.frame(time, &observation.rows) {
                moments.event(event);
            }
            if rounds.frame(time, observation.score, observation.round_banner) {
                moments.boundary();
            }
            moments.advance(time);
            found.extend(moments.take_ready(time, false));
            samples += 1;
            fs::remove_file(path).map_err(|e| e.to_string())?;
            control.progress(
                0.02 + 0.97 * (time - start) / (end - start),
                text(
                    "Highlights erkennen · experimentell",
                    "Detecting highlights · experimental",
                ),
            );
        }
        at += length;
    }
    found.extend(moments.take_ready(info.duration, true));
    control.check()?;
    let suggestions = found
        .into_iter()
        .map(|m| {
            let at = m.events[0].at;
            let last = m.events.last().unwrap().at;
            let confidence = if m.confirmed_kills() == m.events.len() {
                crate::valorant::Confidence::Confirmed
            } else {
                crate::valorant::Confidence::Review
            };
            Suggestion {
                at,
                start: (at - before.clamp(1.0, 120.0)).max(start),
                end: (last + after.clamp(1.0, 60.0)).min(info.duration),
                text: if m.events.len() == 1 {
                    m.events[0].text.clone()
                } else {
                    m.label()
                },
                kills: m.events.len(),
                events: m.events.iter().map(|e| e.at).collect(),
                confidence,
            }
        })
        .collect();
    Ok(Review {
        suggestions,
        samples,
        recognized_rows,
    })
}

