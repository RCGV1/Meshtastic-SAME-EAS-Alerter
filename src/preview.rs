//! Choose a preview start without changing the audio retained for the final pass.
//! Analyze 100 ms at a time. There is no dependence on a station or transcript.
#[derive(Default)]
pub struct Onset {
    frames: usize,
    tones: usize,
    quiet: usize,
    floor: f64,
    start: Option<usize>,
}
impl Onset {
    // Return byte offset in mono s16le. The buffer grows from header confirmation.
    pub fn update(&mut self, pcm: &[u8], rate: usize) -> Option<usize> {
        if self.start.is_some() {
            return self.start;
        }
        let width = rate / 10 * 2;
        let coeff = 2. * (std::f64::consts::TAU * 1050. / rate as f64).cos();
        while pcm.len() >= (self.frames + 1) * width {
            let frame = &pcm[self.frames * width..(self.frames + 1) * width];
            self.frames += 1;
            let (mut a, mut b, mut energy) = (0., 0., 0.);
            for v in frame.as_chunks::<2>().0 {
                let x = f64::from(i16::from_le_bytes(*v));
                (a, b) = (x + coeff * a - b, a);
                energy += x * x;
            }
            let power = energy / (width / 2) as f64;
            let tone = 2. * (a * a + b * b - coeff * a * b) > 0.4 * energy * (width / 2) as f64;
            if self.tones < 4 {
                self.tones = if tone { self.tones + 1 } else { 0 };
                if self.frames >= 50 && self.tones == 0 {
                    self.start = Some(0);
                }
            } else if tone {
                self.quiet = 0;
                self.floor = 0.;
            } else {
                self.quiet += 1;
                if self.quiet == 2 {
                    self.floor = power
                }
                if self.quiet == 3 {
                    self.floor = (self.floor + power) * 0.5;
                }
                // Retain 300 ms of lead-in and fall back if the noise floor
                // never changes (including speech starting immediately).
                if self.quiet > 3 && power > (self.floor * 2.1).max(900.) {
                    self.start = Some((self.frames - 4) * width);
                } else if self.quiet >= 60 {
                    self.start = Some((self.frames - self.quiet) * width);
                } else if self.quiet > 3 {
                    self.floor = self.floor * 0.7 + power * 0.3;
                }
            }
            if self.frames >= 220 && self.start.is_none() {
                self.start = Some(0);
            }
            if self.start.is_some() {
                break;
            }
        }
        self.start
    }
}

pub fn sentence(text: &str) -> Option<&str> {
    let first = text
        .split_once(". ")
        .map_or(text, |(head, _)| &text[..head.len() + 1]);
    (first.split_whitespace().count() >= 3).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waits_for_voice_after_tone() {
        let rate = 16000;
        let mut pcm = vec![0; rate * 2];
        for i in 0..rate * 10 {
            let tone =
                (12000. * (std::f64::consts::TAU * 1050. * i as f64 / rate as f64).sin()) as i16;
            pcm.extend(tone.to_le_bytes());
        }
        let mut gate = Onset::default();
        assert_eq!(gate.update(&pcm, rate), None);
        pcm.extend(vec![0; rate * 4]);
        pcm.extend(vec![8; rate]);
        assert_eq!(gate.update(&pcm, rate), Some(127 * rate / 5));
    }
    #[test]
    fn no_tone_keeps_start() {
        assert_eq!(Onset::default().update(&[0; 80000], 8000), Some(0));
    }
    #[test]
    fn only_first_sentence() {
        assert_eq!(sentence("I"), None);
        assert_eq!(sentence("The End."), None);
        assert_eq!(
            sentence("Watch number 186. More."),
            Some("Watch number 186.")
        );
    }
}
