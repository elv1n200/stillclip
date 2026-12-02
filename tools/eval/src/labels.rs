//! Hand-made ground truth. One event per line: `time,type,note`.
//! Time is seconds (`754.5`) or a clock (`12:34`, `1:02:03.5`) in the video.
//! Types: `kill` (own kill), `round` (new round starts). Anything else, such as
//! `death`, is kept as a note and not scored. `#` starts a comment line.
use crate::Detection;
use std::{fs, path::Path};

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub at: f64,
    pub kind: String,
    pub note: String,
    pub line: usize,
}

pub fn seconds(value: &str) -> Option<f64> {
    let value = value.trim();
    let mut total = 0.0;
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    for (i, part) in parts.iter().enumerate() {
        let n: f64 = part.trim().parse().ok()?;
        if !n.is_finite() || n < 0.0 || (i > 0 && n >= 60.0) {
            return None;
        }
        total = total * 60.0 + n;
    }
    Some(total)
}

pub fn clock(at: f64) -> String {
    let at = at.max(0.0);
    let minutes = (at / 60.0).floor();
    let rest = at - minutes * 60.0;
    if minutes >= 60.0 {
        format!(
            "{}:{:02}:{:04.1}",
            (minutes / 60.0).floor(),
            minutes as u64 % 60,
            rest
        )
    } else {
        format!("{}:{:04.1}", minutes, rest)
    }
}

pub fn parse(text: &str) -> Result<Vec<Label>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.splitn(3, [',', ';', '\t']);
        let time = fields.next().unwrap_or_default();
        let Some(at) = seconds(time) else {
            if n == 0 {
                continue; // header row such as `time,type,note`
            }
            return Err(format!("labels line {}: invalid time {time:?}", n + 1));
        };
        let kind = fields.next().unwrap_or("kill").trim().to_ascii_lowercase();
        out.push(Label {
            at,
            kind: if kind.is_empty() { "kill".into() } else { kind },
            note: fields.next().unwrap_or_default().trim().into(),
            line: n + 1,
        });
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    Ok(out)
}

pub fn load(path: &Path) -> Result<Vec<Label>, String> {
    parse(&fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
}

/// Every detection as a labels file. Delete wrong lines, add missed kills.
pub fn draft(detection: &Detection) -> String {
    let mut lines = vec![(
        -1.0,
        "# Stillclip draft labels: delete false lines, add missing kills/rounds.\n\
         # time,type,note   (type: kill | round | death; times are video time)"
            .to_string(),
    )];
    for kill in &detection.kills {
        let tag = match kill.confidence {
            crate::valorant::Confidence::Confirmed => "",
            crate::valorant::Confidence::Review => "UNSURE ",
        };
        lines.push((
            kill.at,
            format!(
                "{},kill,{tag}{}",
                clock(kill.at),
                kill.text.replace([',', '\n'], " ")
            ),
        ));
    }
    for at in &detection.rounds {
        lines.push((*at, format!("{},round,", clock(*at))));
    }
    lines.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut text = lines
        .into_iter()
        .map(|(_, l)| l)
        .collect::<Vec<_>>()
        .join("\n");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn times_and_rows_parse() {
        assert_eq!(seconds("754.5"), Some(754.5));
        assert_eq!(seconds("12:34"), Some(754.0));
        assert_eq!(seconds("1:02:03.5"), Some(3723.5));
        assert_eq!(seconds("1:75"), None);
        assert_eq!(clock(754.0), "12:34.0");
        assert_eq!(clock(3723.5), "1:02:03.5");
        let labels = parse("time,type,note\n# c\n1:10,kill,Jett\n0:50;round\n2:00\n").unwrap();
        assert_eq!(labels.len(), 3);
        assert_eq!(labels[0].kind, "round");
        assert_eq!(labels[1].note, "Jett");
        assert_eq!(labels[2].kind, "kill");
        assert!(parse("x\n1:00,kill\nnope,kill").is_err());
    }
}
