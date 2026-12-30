# Harnium Terminal

Harnium Terminal is a Rust terminal engine for local and remote viewers. It supports Unix PTYs, resumable output and timed playback.

A checkpoint captures screen and parser state at a sequence number. Output, resize and exit records use the producer’s monotonic clock.

Playback preserves record order. A gap requires a new checkpoint. Viewers control timing, rendering, selection and scrolling.

[MIT licence](LICENSE) · [Third-party notices](NOTICE)
