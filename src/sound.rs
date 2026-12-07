//! The chime when a Pomodoro phase or the timer ends: made here, played by the OS. Blocks until it
//! has played; call it off the UI thread. With no audio device or player it does nothing.

/// Samples per second.
const RATE: u32 = 44_100;

/// Two bell notes, the second higher, as a mono 16-bit WAV file.
fn chime() -> Vec<u8> {
    // Each note's pitch (Hz) and when it starts (seconds).
    const NOTES: [(f32, f32); 2] = [(880.0, 0.0), (1318.5, 0.16)];
    const SECS: f32 = 1.1;
    let total = (SECS * RATE as f32) as u32;
    let pcm: Vec<u8> = (0..total).flat_map(|i| {
        let t = i as f32 / RATE as f32;
        let bells: f32 = NOTES.iter().filter(|n| t >= n.1).map(|(pitch, from)| {
            let t = t - from;
            // A 5 ms attack, then a decay: neither end of the note clicks.
            (std::f32::consts::TAU * pitch * t).sin() * (t / 0.005).min(1.0) * (-6.0 * t).exp()
        }).sum();
        ((bells * 0.3 * ((SECS - t) / 0.05).min(1.0) * f32::from(i16::MAX)) as i16).to_le_bytes()
    }).collect();
    let size = pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend(b"RIFF");
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    // PCM, one channel.
    wav.extend([1, 0, 1, 0]);
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 2).to_le_bytes());
    // Bytes per sample, then bits.
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    wav.extend(pcm);
    wav
}

#[cfg(windows)]
pub fn play_chime() {
    use windows_sys::Win32::Media::Audio::{PlaySoundA, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    let wav = chime();
    // SAFETY: `wav` is a whole WAV file, and SND_SYNC returns only once it is done with it.
    unsafe { PlaySoundA(wav.as_ptr(), std::ptr::null_mut(), SND_MEMORY | SND_NODEFAULT | SND_SYNC) };
}

/// Each player and the arguments before the file. Linux desktops differ in which they have.
#[cfg(not(windows))]
const PLAYERS: &[(&str, &[&str])] = if cfg!(target_os = "macos") { &[("/usr/bin/afplay", &[])] } else {
    &[("pw-play", &[]), ("paplay", &[]), ("aplay", &["-q"]), ("canberra-gtk-play", &["-f"])]
};

#[cfg(not(windows))]
pub fn play_chime() {
    // The players take a file. The app folder is the user's own, unlike a shared /tmp.
    let Some(dir) = crate::paths::app_dir() else { return };
    let path = dir.join("chime.wav");
    if std::fs::write(&path, chime()).is_ok() { play(PLAYERS, &path.to_string_lossy()); }
}

/// Plays `file` with the first of `players` that is there and works; false when none does.
#[cfg(not(windows))]
fn play(players: &[(&str, &[&str])], file: &str) -> bool {
    players.iter().any(|(program, args)| crate::system::output(program, &[args, &[file][..]].concat()).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chime_is_a_whole_wav_that_neither_clips_nor_clicks() {
        let wav = chime();
        let u32_at = |i: usize| u32::from_le_bytes(wav[i..i + 4].try_into().unwrap()) as usize;
        assert_eq!((&wav[..4], &wav[8..16], &wav[36..40]), (&b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
        assert_eq!((u32_at(4), u32_at(40)), (wav.len() - 8, wav.len() - 44));
        let samples: Vec<i16> = wav[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((5_000..30_000).contains(&peak), "peak {peak}");
        assert!(samples[0] == 0 && samples.last().unwrap().unsigned_abs() < 10);
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_or_failing_player_passes_to_the_next() {
        assert!(!play(&[], "x.wav"));
        assert!(!play(&[("ripple-no-such-player", &[]), ("false", &[])], "x.wav"));
        assert!(play(&[("ripple-no-such-player", &[]), ("false", &[]), ("true", &["-q"])], "x.wav"));
    }
}
