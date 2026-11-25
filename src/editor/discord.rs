//! Presupuesto y formato del preset Discord. No cambia la duración de la edición.

pub(super) const MAX_BYTES: u64 = 9_500_000;
pub(super) const AUDIO_BITRATE: u32 = 128_000;
pub(super) const MIN_BITRATE: u32 = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Options {
    /// 0 = automática; las demás son el lado corto, sin ampliar el original.
    pub height: u32,
    pub fps: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self { height: 0, fps: 60 }
    }
}

impl Options {
    pub fn normalized(self) -> Self {
        Self {
            height: if [0, 1080, 720, 480].contains(&self.height) { self.height } else { 0 },
            fps: if self.fps == 30 { 30 } else { 60 },
        }
    }
}

pub(super) struct Settings {
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

pub(super) fn settings(seconds: f64, canvas: (u32, u32), source_fps: f64, options: Options) -> Option<Settings> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let budget = MAX_BYTES as f64 * 8.0 * 0.94 / seconds - AUDIO_BITRATE as f64;
    if budget < MIN_BITRATE as f64 {
        return None;
    }
    let bitrate = budget.min(80_000_000.0) as u32;
    let short = canvas.0.min(canvas.1).max(2);
    let options = options.normalized();
    let fps = (source_fps.round() as u32).clamp(1, options.fps);
    if options.height != 0 {
        return Some(Settings { height: options.height.min(short) & !1, fps, bitrate });
    }
    // Los FPS elegidos se respetan: en automático baja la resolución, nunca los FPS.
    for height in [1080, 720, 540, 480, 360] {
        let height = height.min(short) & !1;
        let pixels = canvas.0 as f64 * canvas.1 as f64 * (height as f64 / short as f64).powi(2);
        if bitrate as f64 / (pixels * fps as f64) >= 0.07 || height <= 360 {
            return Some(Settings { height, fps, bitrate });
        }
    }
    None
}

/// Reintentos acotados: siempre baja el bitrate y nunca se entrega un archivo pasado de peso.
pub(super) fn retry_bitrate(bitrate: u32, actual_bytes: u64) -> Option<u32> {
    let next = (bitrate as f64 * MAX_BYTES as f64 / actual_bytes.max(1) as f64 * 0.85) as u32;
    (next >= MIN_BITRATE && next < bitrate).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_minute_fits_with_audio_and_uses_smaller_frames() {
        let s = settings(60.0, (1920, 1080), 60.0, Options::default()).unwrap();
        assert!(s.height < 1080);
        assert!((s.bitrate as f64 + AUDIO_BITRATE as f64) * 60.0 / 8.0 < MAX_BYTES as f64);
        assert!(s.fps <= 60);
    }

    #[test]
    fn short_clip_keeps_resolution_without_upscaling() {
        let s = settings(5.0, (1280, 720), 30.0, Options::default()).unwrap();
        assert_eq!((s.height, s.fps), (720, 30));
    }

    #[test]
    fn portrait_and_landscape_have_the_same_budget() {
        let a = settings(60.0, (1920, 1080), 60.0, Options::default()).unwrap();
        let b = settings(60.0, (1080, 1920), 60.0, Options::default()).unwrap();
        assert_eq!((a.height, a.fps, a.bitrate), (b.height, b.fps, b.bitrate));
    }

    #[test]
    fn impossible_duration_is_rejected_instead_of_exceeding_limit() {
        assert!(settings(600.0, (1920, 1080), 60.0, Options::default()).is_none());
        assert!(settings(f64::NAN, (1920, 1080), 60.0, Options::default()).is_none());
        assert!(settings(0.0, (1920, 1080), 60.0, Options::default()).is_none());
    }

    #[test]
    fn sixty_fps_never_silently_falls_back_to_thirty() {
        let s = settings(60.0, (1920, 1080), 60.0, Options { height: 0, fps: 60 }).unwrap();
        assert_eq!(s.fps, 60);
        assert!(s.height <= 480);
    }

    #[test]
    fn manual_resolution_is_not_replaced_by_automatic_resolution() {
        let s = settings(60.0, (1920, 1080), 60.0, Options { height: 1080, fps: 60 }).unwrap();
        assert_eq!((s.height, s.fps), (1080, 60));
    }

    #[test]
    fn thirty_fps_can_keep_more_detail_than_sixty() {
        let a = settings(30.0, (1920, 1080), 60.0, Options { height: 0, fps: 30 }).unwrap();
        let b = settings(30.0, (1920, 1080), 60.0, Options { height: 0, fps: 60 }).unwrap();
        assert_eq!((a.fps, b.fps), (30, 60));
        assert!(a.height >= b.height);
        assert_eq!(a.bitrate, b.bitrate);
    }

    #[test]
    fn does_not_invent_source_resolution_or_frames() {
        let s = settings(10.0, (640, 360), 24.0, Options { height: 1080, fps: 60 }).unwrap();
        assert_eq!((s.height, s.fps), (360, 24));
    }

    #[test]
    fn ntsc_source_does_not_drop_to_fifty_nine_fps() {
        let s = settings(15.0, (1920, 1080), 59.94, Options::default()).unwrap();
        assert_eq!(s.fps, 60);
    }

    #[test]
    fn invalid_saved_options_are_normalized() {
        assert_eq!(Options { height: 9999, fps: 0 }.normalized(), Options::default());
    }

    #[test]
    fn retries_reduce_bitrate_but_stop_at_floor() {
        assert!(retry_bitrate(1_000_000, 11_000_000).unwrap() < 1_000_000);
        assert!(retry_bitrate(MIN_BITRATE, 11_000_000).is_none());
    }
}
