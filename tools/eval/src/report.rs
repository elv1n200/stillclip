//! Compare detections with labels. Each label matches at most one detection;
//! extra detections near a labelled kill count as duplicates, others as false.
use crate::{
    labels::{clock, Label},
    valorant::Confidence,
    Detection,
};
use serde::Serialize;

#[derive(Serialize)]
pub struct Event {
    pub at: f64,
    pub clock: String,
    pub text: String,
}

#[derive(Serialize, Default)]
pub struct Score {
    pub labelled: usize,
    pub detected: usize,
    pub correct: usize,
    pub missed: Vec<Event>,
    pub false_positives: Vec<Event>,
    pub duplicates: Vec<Event>,
    /// Mean seconds from labelled time to detection (positive = later).
    pub mean_delay: Option<f64>,
}

#[derive(Serialize)]
pub struct Report {
    pub video: String,
    pub frames: usize,
    pub frames_with_own_rows: usize,
    pub ocr_ms_per_frame: f64,
    pub confirmed_kills: Vec<Event>,
    pub review_kills: Vec<Event>,
    pub round_changes: Vec<Event>,
    pub clips: Vec<Event>,
    pub kills: Option<Score>,
    /// Labelled kills missed by the automatic path but listed for manual review.
    pub missed_but_in_review: Option<usize>,
    pub rounds: Option<Score>,
}

fn event(at: f64, text: &str) -> Event {
    Event {
        at,
        clock: clock(at),
        text: text.into(),
    }
}

fn score(truth: &[&Label], found: &[(f64, String)], early: f64, late: f64) -> Score {
    let mut used = vec![false; found.len()];
    let mut out = Score {
        labelled: truth.len(),
        detected: found.len(),
        ..Score::default()
    };
    let mut delays = Vec::new();
    for label in truth {
        let hit = found.iter().enumerate().find(|(i, (at, _))| {
            !used[*i] && *at >= label.at - early && *at <= label.at + late
        });
        match hit {
            Some((i, (at, _))) => {
                used[i] = true;
                out.correct += 1;
                delays.push(at - label.at);
            }
            None => out.missed.push(event(label.at, &label.note)),
        }
    }
    for (i, (at, text)) in found.iter().enumerate() {
        if used[i] {
            continue;
        }
        let near = truth
            .iter()
            .any(|l| *at >= l.at - early && *at <= l.at + late);
        if near {
            out.duplicates.push(event(*at, text));
        } else {
            out.false_positives.push(event(*at, text));
        }
    }
    out.mean_delay =
        (!delays.is_empty()).then(|| delays.iter().sum::<f64>() / delays.len() as f64);
    out
}

pub fn build(video: &str, d: &Detection, truth: Option<&Vec<Label>>, tolerance: f64) -> Report {
    let of = |c: Confidence| -> Vec<(f64, String)> {
        d.kills
            .iter()
            .filter(|k| k.confidence == c)
            .map(|k| (k.at, k.text.clone()))
            .collect()
    };
    let confirmed = of(Confidence::Confirmed);
    let review = of(Confidence::Review);
    let mut report = Report {
        video: video.into(),
        frames: d.frames,
        frames_with_own_rows: d.frames_with_rows,
        ocr_ms_per_frame: d.ocr_ms,
        confirmed_kills: confirmed.iter().map(|(a, t)| event(*a, t)).collect(),
        review_kills: review.iter().map(|(a, t)| event(*a, t)).collect(),
        round_changes: d.rounds.iter().map(|a| event(*a, "")).collect(),
        clips: d
            .moments
            .iter()
            .map(|m| {
                event(
                    m.start,
                    &format!("{} until {}", m.label(), clock(m.end)),
                )
            })
            .collect(),
        kills: None,
        missed_but_in_review: None,
        rounds: None,
    };
    if let Some(truth) = truth {
        let kills: Vec<&Label> = truth.iter().filter(|l| l.kind == "kill").collect();
        let rounds: Vec<&Label> = truth.iter().filter(|l| l.kind == "round").collect();
        let kill_score = score(&kills, &confirmed, 1.0, tolerance);
        let missed: Vec<Label> = kill_score
            .missed
            .iter()
            .map(|e| Label {
                at: e.at,
                kind: "kill".into(),
                note: String::new(),
                line: 0,
            })
            .collect();
        let missed_refs: Vec<&Label> = missed.iter().collect();
        report.missed_but_in_review =
            Some(score(&missed_refs, &review, 1.0, tolerance).correct);
        report.kills = Some(kill_score);
        if !rounds.is_empty() {
            report.rounds = Some(score(&rounds, &d.rounds.iter().map(|a| (*a, String::new())).collect::<Vec<_>>(), 6.0, 6.0));
        }
    }
    report
}

fn percent(a: usize, b: usize) -> String {
    if b == 0 {
        "-".into()
    } else {
        format!("{:.0}%", 100.0 * a as f64 / b as f64)
    }
}

pub fn text(r: &Report) -> String {
    let mut s = format!(
        "{}: {} frames, {} with own killfeed rows, {:.0} ms OCR per frame\n\
         detected: {} kills, {} review-only, {} round changes, {} clips\n",
        r.video,
        r.frames,
        r.frames_with_own_rows,
        r.ocr_ms_per_frame,
        r.confirmed_kills.len(),
        r.review_kills.len(),
        r.round_changes.len(),
        r.clips.len()
    );
    let section = |s: &mut String, name: &str, score: &Score| {
        s.push_str(&format!(
            "\n{name}: {} labelled, {} correct (recall {}), {} false, {} duplicate (precision {}){}\n",
            score.labelled,
            score.correct,
            percent(score.correct, score.labelled),
            score.false_positives.len(),
            score.duplicates.len(),
            percent(score.correct, score.detected),
            score
                .mean_delay
                .map(|d| format!(", mean delay {d:+.1} s"))
                .unwrap_or_default()
        ));
        for (title, list) in [
            ("missed", &score.missed),
            ("false", &score.false_positives),
            ("duplicate", &score.duplicates),
        ] {
            for e in list {
                s.push_str(&format!("  {title:<9} {:>9}  {}\n", e.clock, e.text));
            }
        }
    };
    if let Some(k) = &r.kills {
        section(&mut s, "KILLS", k);
    }
    if let Some(n) = r.missed_but_in_review {
        if n > 0 {
            s.push_str(&format!("  ({n} missed kills appear as review-only)\n"));
        }
    }
    if let Some(k) = &r.rounds {
        section(&mut s, "ROUNDS", k);
    }
    if r.kills.is_none() {
        s.push('\n');
        for e in &r.confirmed_kills {
            s.push_str(&format!("  kill   {:>9}  {}\n", e.clock, e.text));
        }
        for e in &r.review_kills {
            s.push_str(&format!("  unsure {:>9}  {}\n", e.clock, e.text));
        }
    }
    for e in &r.clips {
        s.push_str(&format!("  clip   {:>9}  {}\n", e.clock, e.text));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    fn label(at: f64) -> Label {
        Label {
            at,
            kind: "kill".into(),
            note: String::new(),
            line: 0,
        }
    }
    #[test]
    fn matches_once_and_separates_duplicates_from_false_alarms() {
        let truth = [label(10.0), label(30.0), label(60.0)];
        let refs: Vec<&Label> = truth.iter().collect();
        let found = vec![
            (10.5, "a".to_string()),
            (12.0, "a again".to_string()),
            (45.0, "ghost".to_string()),
            (61.0, "c".to_string()),
        ];
        let s = score(&refs, &found, 1.0, 4.0);
        assert_eq!(s.correct, 2);
        assert_eq!(s.missed.len(), 1);
        assert_eq!(s.missed[0].at, 30.0);
        assert_eq!(s.duplicates.len(), 1);
        assert_eq!(s.false_positives.len(), 1);
        assert!((s.mean_delay.unwrap() - 0.75).abs() < 1e-9);
    }
}
