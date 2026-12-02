# stillclip-eval

Prüft die VALORANT-Killerkennung offline an echten Aufnahmen. Das Tool nutzt
dieselben Quelldateien wie die App (`src/feed.rs`, `src/valorant.rs`), läuft
aber ohne Fenster, Aufnahme oder Windows, also auch unter Linux und macOS.

Zwei Schritte:

1. **`scan`** dekodiert wie die App zwei Bilder pro Sekunde und speichert die
   rohen OCR-Wörter aus Killfeed und Rundenanzeige in einer Trace-Datei. Das ist
   der langsame Teil (OCR, etwa 250 ms pro Bild) und muss pro Video nur einmal
   laufen.
2. **`eval`** spielt die Trace durch die Erkennungsregeln der App und vergleicht
   mit handgemachten Labels. Ohne OCR dauert das Sekunden, daher lassen sich
   Regeländerungen schnell an allen Aufnahmen prüfen.

```sh
cd tools/eval
cargo build --release
export STILLCLIP_MODELS_DIR=/pfad/zu/models   # text-detection.onnx, text-recognition.onnx

# Einmal pro Aufnahme (Bereich wie in den App-Einstellungen, Anteile des Bildes)
target/release/stillclip-eval scan match1.mp4 --trace match1.jsonl --region 0.55,0.02,0.44,0.30

# Entwurf der Labels erzeugen, von Hand korrigieren ...
target/release/stillclip-eval eval match1.jsonl --player NAME --draft match1.csv

# ... und auswerten
target/release/stillclip-eval eval match1.jsonl --player NAME --labels match1.csv --report match1.json

# Was sieht die Erkennung zwischen 3:10 und 3:20?
target/release/stillclip-eval eval match1.jsonl --player NAME --dump 3:10-3:20
```

## Labels

Eine Zeile pro Ereignis, `zeit,typ,notiz`. Zeit in Sekunden oder als `m:ss`
bzw. `h:mm:ss` in der Aufnahme. Typen: `kill` (eigener Kill), `round` (neue
Runde beginnt). Andere Typen wie `death` sind nur Notizen. `#` leitet Kommentare
ein.

```csv
time,type,note
1:42.5,kill,Jett
1:44,kill,Sova
2:30,round,
```

## Auswertung

Ein Label passt zu einer bestätigten Erkennung zwischen 1 s davor und
`--tolerance` (Standard 4 s) danach, jedes Label höchstens einmal. Übrige
Erkennungen in der Nähe eines Labels zählen als doppelt, andere als Fehlalarm.
Runden passen innerhalb von ±6 s. Nur-Prüfung-Ereignisse (unsichere Namen) werden
getrennt ausgewiesen, weil sie keinen automatischen Clip auslösen.

Die Modelle stehen mit Prüfsummen in `packaging/ocr-models.json`; die Windows-App
lädt sie mit `packaging/fetch-models.ps1`.
