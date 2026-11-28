//! Mono microphone audio to the 16 kHz the speech model wants.

/// Linear resampling; when shrinking, each output sample averages the input it covers so
/// high frequencies don't fold back as noise.
pub fn resample(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if input.is_empty() || from_rate == 0 || to_rate == 0 || from_rate == to_rate {
        return input.to_vec();
    }
    let step = f64::from(from_rate) / f64::from(to_rate);
    let len = (input.len() as f64 / step).floor() as usize;
    let last = input.len() - 1;
    (0..len)
        .map(|index| {
            let start = index as f64 * step;
            if step > 1.0 {
                let from = start.floor() as usize;
                let to = ((start + step).floor() as usize).clamp(from + 1, input.len());
                input[from..to].iter().sum::<f32>() / (to - from) as f32
            } else {
                let at = (start.floor() as usize).min(last);
                let frac = (start - at as f64) as f32;
                let next = input[(at + 1).min(last)];
                input[at] + (next - input[at]) * frac
            }
        })
        .collect()
}

/// Averages interleaved channels into one.
pub fn mono(interleaved: &[f32], channels: usize) -> impl Iterator<Item = f32> + '_ {
    let channels = channels.max(1);
    interleaved
        .chunks(channels)
        .map(move |frame| frame.iter().sum::<f32>() / frame.len() as f32)
}

#[cfg(test)]
mod tests {
    use super::{mono, resample};

    #[test]
    fn keeps_length_in_proportion_and_level_intact() {
        let tone = vec![0.5; 48_000];
        let out = resample(&tone, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-6));
        assert_eq!(resample(&tone, 44_100, 16_000).len(), 17_414);
        assert_eq!(resample(&[], 48_000, 16_000), Vec::<f32>::new());
        assert_eq!(resample(&[0.1, 0.2], 16_000, 16_000), vec![0.1, 0.2]);
    }

    #[test]
    fn shrinking_averages_and_growing_interpolates() {
        assert_eq!(
            resample(&[0.0, 0.3, 0.6, 0.9, 1.2, 1.5], 48_000, 16_000).len(),
            2
        );
        let down = resample(&[0.0, 0.3, 0.6, 0.9, 1.2, 1.5], 48_000, 16_000);
        assert!(
            (down[0] - 0.3).abs() < 1e-6 && (down[1] - 1.2).abs() < 1e-6,
            "{down:?}"
        );
        let up = resample(&[0.0, 1.0], 8_000, 16_000);
        assert_eq!(up, vec![0.0, 0.5, 1.0, 1.0]);
    }

    #[test]
    fn mixes_channels_down() {
        let out: Vec<f32> = mono(&[1.0, 0.0, 0.5, 0.5, 0.2], 2).collect();
        assert_eq!(out, vec![0.5, 0.5, 0.2]);
        let same: Vec<f32> = mono(&[0.1, 0.2], 1).collect();
        assert_eq!(same, vec![0.1, 0.2]);
    }
}
