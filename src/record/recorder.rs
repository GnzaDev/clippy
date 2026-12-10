//! Hilo de grabación: captura -> NV12 -> encoder -> buffer en RAM. Guarda clips a pedido.
//! Se despierta exactamente `fps` veces por segundo con un temporizador de alta resolución.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};

use super::audio::{self, Audio, AudioBuf, Source};
use super::capture::{Aim, Capture};
use super::clock::{now_100ns, Timer};
use super::convert::Converter;
use super::encoder::{Device, Encoder, Packet};
use super::{game, live, mux};
use crate::i18n::tr;
use crate::config::{CaptureMode, Config};
use crate::log::{file_stamp, log};
use crate::mf::{frames_at, Mf};
use crate::ui_kit::sound;

pub enum Cmd {
    Save,
    /// Empezar a grabar la pantalla completa aparte (archivo en vivo).
    StartRecord,
    /// Terminar la grabación de pantalla completa.
    StopRecord,
    /// Cambios que no necesitan reiniciar el video (duración, audio, sonido, carpeta).
    Update(Config),
    Stop,
}

/// La bandeja solo usa algunos datos; los modos de prueba (`devtools`) los imprimen todos.
#[cfg_attr(not(feature = "devtools"), allow(dead_code))]
pub enum Event {
    /// Empezó a grabar, codificando con esto.
    Started(Device),
    Saved(std::path::PathBuf),
    SaveFailed(String),
    Error(String),
    /// Empezó la grabación de pantalla completa (archivo que se está escribiendo).
    RecordStarted(std::path::PathBuf),
    /// Terminó la grabación de pantalla completa.
    RecordStopped(std::path::PathBuf),
    RecordFailed(String),
    /// Cambió el juego detectado (nombre del ejecutable sin ".exe").
    Game(Option<String>),
}

pub type Notify = Arc<dyn Fn(Event) + Send + Sync>;

pub struct Recorder {
    tx: mpsc::Sender<Cmd>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Recorder {
    pub fn start(cfg: Config, notify: Notify) -> Self {
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("clippy-rec".into())
            .spawn(move || thread_main(cfg, rx, notify))
            .ok();
        Self { tx, handle }
    }

    pub fn save(&self) {
        let _ = self.tx.send(Cmd::Save);
    }

    pub fn start_record(&self) {
        let _ = self.tx.send(Cmd::StartRecord);
    }

    pub fn stop_record(&self) {
        let _ = self.tx.send(Cmd::StopRecord);
    }

    pub fn update(&self, cfg: Config) {
        let _ = self.tx.send(Cmd::Update(cfg));
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

enum End {
    Stop,
    /// Volver a empezar grabando este monitor (el del juego).
    Restart(HMONITOR),
}

/// Cada cuánto se vuelve a intentar grabar después de un error.
const RETRY: Duration = Duration::from_secs(3);

fn thread_main(mut cfg: Config, rx: Receiver<Cmd>, notify: Notify) {
    let _mf = Mf::init();
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
    let mut target = None;
    // El último error avisado: mientras se repita en cada reintento, no se vuelve a anotar ni avisar.
    let mut failing = None;
    // Una vez que el encoder rechazó un tamaño que no es múltiplo de 16, se graba siempre alineado.
    let mut align = false;
    loop {
        let monitor = target.take();
        let mut untested = None;
        match session(&mut cfg, &rx, &notify, monitor, &mut failing, align, &mut untested) {
            Ok(End::Stop) => break,
            Ok(End::Restart(m)) => target = Some(m),
            // Quick Sync acepta el tamaño al configurarse y falla con el primer cuadro si no está alineado: Intel pide
            // ancho múltiplo de 16 y algunos drivers de 2022 (HD 620) ancho y alto múltiplos de 4. 1366x768 no cumple
            // ninguno de los dos: se reintenta al toque, alineado a 16.
            Err(e) if untested.is_some_and(|s| align16(s) != s) => {
                let (w, h) = untested.unwrap();
                let (aw, ah) = align16((w, h));
                log(&format!("el encoder no acepta {w}x{h} ({e:?}): se graba a {aw}x{ah}"));
                align = true;
                target = monitor;
            }
            Err(e) => {
                let msg = e.to_string();
                if failing.as_ref() != Some(&msg) {
                    log(&format!("error de captura: {e:?} (se reintenta cada {} s)", RETRY.as_secs()));
                    notify(Event::Error(msg.clone()));
                    failing = Some(msg);
                }
                match rx.recv_timeout(RETRY) {
                    Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                    Ok(Cmd::Update(c)) => cfg = c,
                    Ok(Cmd::Save) => notify(Event::SaveFailed(tr!("Clippy no está grabando en este momento", "Clippy isn't recording right now", "O Clippy não está gravando agora").into())),
                    Ok(Cmd::StartRecord) => notify(Event::RecordFailed(tr!("Clippy no está grabando en este momento", "Clippy isn't recording right now", "O Clippy não está gravando agora").into())),
                    Ok(Cmd::StopRecord) => {}
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        }
    }
}

/// Lo que tarda el aviso de "clip guardado" en empezar a sonar y llegar a la captura (100 ns):
/// se silencia en el canal escritorio junto con el sonido.
const SOUND_LATENCY: i64 = 2_050_000;

/// Una fuente de audio que no se pudo abrir se reintenta cada 5 s.
const AUDIO_RETRY: i64 = 50_000_000;

/// Un canal de audio (juego, escritorio o micrófono) con su propio buffer.
#[derive(Default)]
struct Channel {
    audio: Option<Audio>,
    buf: AudioBuf,
    /// Fuentes que no se pudieron abrir y desde cuándo se pueden reintentar.
    failed: Vec<(Source, i64)>,
}

impl Channel {
    /// Deja abierta `want` o, si no se puede, `fallback`. La fuente nueva se abre antes de soltar
    /// la anterior: un reintento que falla no corta el audio que ya se estaba grabando.
    fn sync(&mut self, want: Option<Source>, fallback: Option<Source>, now: i64, name: &str) {
        let sources = [want, fallback];
        let sources = || sources.iter().flatten();
        if sources().next().is_none() {
            self.audio = None;
            self.buf = AudioBuf::default();
            return;
        }
        // Solo se recuerdan las fallas de lo que se pide ahora (no se acumulan juegos viejos).
        self.failed.retain(|(s, _)| sources().any(|w| w == s));
        for src in sources() {
            if self.audio.as_ref().is_some_and(|a| a.source == *src) {
                return;
            }
            if self.failed.iter().any(|(s, at)| s == src && now < *at) {
                continue;
            }
            match Audio::open(src.clone()) {
                Ok(a) => {
                    log(&format!("audio {name}: {src:?}"));
                    self.failed.retain(|(s, _)| s != src);
                    self.audio = Some(a);
                    return;
                }
                Err(e) => match self.failed.iter_mut().find(|(s, _)| s == src) {
                    Some(f) => f.1 = now + AUDIO_RETRY,
                    None => {
                        log(&format!("no se pudo abrir el audio {name} ({src:?}): {e}"));
                        self.failed.push((src.clone(), now + AUDIO_RETRY));
                    }
                },
            }
        }
        self.audio = None;
    }

    fn poll(&mut self, t0: i64) {
        if let Some(a) = self.audio.as_mut() {
            if let Err(e) = a.poll(&mut self.buf, t0) {
                log(&format!("audio: {e}"));
                self.audio = None;
            }
        }
    }
}

struct AudioState {
    game_ch: Channel,
    desktop: Channel,
    mic: Channel,
    game: game::Detector,
    next_check: i64,
    /// Ventanas (100 ns) donde sonó el aviso de "clip guardado": se silencian en el canal escritorio.
    masks: Vec<(i64, i64)>,
}

impl AudioState {
    fn sync(&mut self, cfg: &Config, now: i64) {
        if now >= self.next_check {
            self.next_check = now + 30_000_000;
            // Si cambió el dispositivo de salida por defecto, reabrir la captura del sistema.
            if let Some(a) = &self.desktop.audio {
                if a.source == Source::System && a.device_id != audio::current_default_id() {
                    self.desktop.audio = None;
                }
            }
        }
        let pid = self.game.pid();
        let game = pid.filter(|_| cfg.separate_game_audio()).map(Source::Only);
        self.game_ch.sync(game, None, now, "juego");
        self.mic.sync(cfg.mic_audio.then(|| Source::Mic(cfg.mic_device.clone())), None, now, "micrófono");
        // Escritorio = todo menos el juego; si no se puede excluir al juego, todo el sistema.
        let (desk, fallback) = desktop_sources(pid, &cfg.output_device);
        let on = cfg.desktop_audio;
        self.desktop.sync(on.then_some(desk), fallback.filter(|_| on), now, "escritorio");
    }
}

/// Una salida explícita nunca cae en otra: se reintenta si se desconecta.
fn desktop_sources(pid: Option<u32>, output: &str) -> (Source, Option<Source>) {
    if !output.is_empty() {
        (Source::Output(output.into()), None)
    } else {
        match pid {
            Some(p) => (Source::AllBut(p), Some(Source::System)),
            None => (Source::System, None),
        }
    }
}

/// Cada cuánto se revisa qué monitor grabar (100 ns).
const AIM_EVERY: i64 = 2_500_000;

/// Cuánto después de empezar a convertir un monitor se controla la imagen para el log (100 ns).
const PROBE_AFTER: i64 = 20_000_000;

/// El tamaño más grande que entra en `(w, h)` con los dos lados múltiplos de 16 (la imagen se encaja adentro).
fn align16((w, h): (u32, u32)) -> (u32, u32) {
    ((w & !15).max(16), (h & !15).max(16))
}

/// Margen que se deja entre "ahora" y el audio que se vuelca en vivo (100 ns): lo que la captura de audio
/// todavía no entregó no se escribe hasta que esté.
const AUDIO_SAFETY: i64 = 500_000;

/// Cuántos frames (100 ms) de audio se mandan juntos al hilo que escribe el MP4.
const AUDIO_CHUNK: i64 = 4_800;

/// Pedido de grabación de pantalla completa esperando el primer fotograma clave para arrancar limpio.
struct PendingRecord {
    path: PathBuf,
}

/// Grabación de pantalla completa en curso: el MP4 crece en disco mientras se graba.
struct LiveRecord {
    tx: mpsc::Sender<live::Msg>,
    handle: std::thread::JoinHandle<Result<PathBuf>>,
    /// Marca (100 ns) del primer fotograma; el audio arranca acá.
    base: i64,
    /// Fin (100 ns) del último fotograma entregado, para que el audio no quede más largo que el video.
    video_end: i64,
    /// Próximo frame de audio a escribir (índice absoluto desde `t0`).
    audio_from: i64,
}

/// Ruta libre en la carpeta del juego, con su nombre y la fecha (`<juego> <stamp>.mp4`, con sufijo si ya existe).
fn clip_path(root: &Path, game: &str) -> PathBuf {
    let dir = root.join(game);
    let stamp = file_stamp();
    let mut path = dir.join(format!("{game} {stamp}.mp4"));
    let mut i = 2;
    while path.exists() {
        path = dir.join(format!("{game} {stamp} ({i}).mp4"));
        i += 1;
    }
    path
}

/// Termina el archivo en vivo y avisa cómo salió.
fn finish_live(live: LiveRecord, notify: &Notify) {
    let _ = live.tx.send(live::Msg::Finish);
    drop(live.tx);
    match live.handle.join() {
        Ok(Ok(path)) => notify(Event::RecordStopped(path)),
        Ok(Err(e)) => {
            log(&format!("no se pudo terminar la grabación de pantalla: {e:?}"));
            notify(Event::RecordFailed(e.to_string()));
        }
        Err(_) => notify(Event::RecordFailed(
            tr!("la grabación de pantalla se cortó", "the screen recording crashed", "a gravação de tela travou").into(),
        )),
    }
}

/// Hasta qué frame hay audio disponible: el canal abierto más adelantado manda (los canales abiertos pero
/// callados no traban la escritura; lo que falte se completa con silencio al mezclar).
fn audio_available(cfg: &Config, au: &AudioState) -> i64 {
    let mut end: Option<i64> = None;
    let mut consider = |on: bool, ch: &Channel| {
        if on && ch.audio.is_some() {
            let e = ch.buf.end();
            end = Some(end.map_or(e, |m| m.max(e)));
        }
    };
    consider(cfg.game_audio, &au.game_ch);
    consider(cfg.desktop_audio, &au.desktop);
    consider(cfg.mic_audio, &au.mic);
    end.unwrap_or(i64::MAX)
}

/// Mezcla y manda al archivo en vivo el audio hasta el frame `to` (absoluto).
fn live_audio(live: &mut LiveRecord, cfg: &Config, au: &AudioState, to: i64) {
    if !cfg.audio_on() {
        return;
    }
    let base = frames_at(live.base);
    while live.audio_from < to {
        let chunk_to = (live.audio_from + AUDIO_CHUNK).min(to);
        let pcm = mixed_audio(cfg, au, live.audio_from, chunk_to);
        let at = live.audio_from - base;
        let _ = live.tx.send(live::Msg::Audio { pcm, at });
        live.audio_from = chunk_to;
    }
}

/// Entrega los paquetes nuevos al archivo en vivo. Si había un pedido esperando, arranca en el primer
/// fotograma clave (IDR) para que el MP4 empiece limpio y descarta lo anterior.
fn feed_live(pending: &mut Option<PendingRecord>, live: &mut Option<LiveRecord>, out: &[Packet], enc: &Encoder, cfg: &Config, frame_dur: i64, notify: &Notify) {
    for p in out {
        if let Some(l) = live.as_mut() {
            l.video_end = p.pts + frame_dur;
            let _ = l.tx.send(live::Msg::Video { data: p.data.clone(), pts: p.pts, key: p.key });
            continue;
        }
        let Some(pd) = pending.as_ref() else { continue };
        let Some(video_type) = (p.key).then(|| enc.type_blob()).flatten() else { continue };
        let base = p.pts;
        let path = pd.path.clone();
        let (tx, handle) = live::spawn(path.clone(), video_type, base, frame_dur, cfg.audio_on());
        log(&format!("grabación de pantalla completa: {}", path.display()));
        notify(Event::RecordStarted(path));
        *live = Some(LiveRecord { tx, handle, base, video_end: base + frame_dur, audio_from: frames_at(base) });
        *pending = None;
        if let Some(l) = live.as_ref() {
            let _ = l.tx.send(live::Msg::Video { data: p.data.clone(), pts: p.pts, key: p.key });
        }
    }
}

/// `restarted`: el monitor del juego que pidió reiniciar (ya se grabó a su resolución; no se vuelve a pedir).
/// `failing`: el error que se avisó; se olvida al volver a grabar.
/// `align`: grabar a un tamaño múltiplo de 16. `untested`: el tamaño del video mientras el encoder todavía no
/// entregó ningún cuadro (None hasta que se configura y otra vez cuando codifica).
fn session(
    cfg: &mut Config,
    rx: &Receiver<Cmd>,
    notify: &Notify,
    restarted: Option<HMONITOR>,
    failing: &mut Option<String>,
    align: bool,
    untested: &mut Option<(u32, u32)>,
) -> Result<End> {
    let mut game = game::Detector::default();
    game.poll(0);
    // Qué monitor grabar: el del juego; si no hay juego, el de la ventana activa; si no, el principal.
    let mut cap = Capture::new(restarted.or_else(|| game.monitor()).or_else(game::active_monitor))?;
    let mut size = cfg.video_size((cap.width, cap.height));
    if align {
        size = align16(size);
    }
    // Si ni se pudo configurar (no hay encoder, otra placa), no es por el tamaño: se avisa como siempre.
    let mut enc = Encoder::new(&cap.device, cap.luid, size.0, size.1, cfg.fps.max(1), cfg.bitrate_mbps * 1_000_000)?;
    // El encoder por procesador puede pedir menos que lo elegido.
    let (w, h, fps) = (enc.width, enc.height, enc.fps);
    let frame_dur = 10_000_000i64 / fps as i64;
    *untested = Some((w, h));
    // Prueba (CLIPPY_TEST_ALIGN16): un encoder que, como Quick Sync, falla en el primer cuadro si el tamaño no
    // es múltiplo de 16.
    #[cfg(feature = "devtools")]
    let reject = std::env::var_os("CLIPPY_TEST_ALIGN16").is_some() && align16((w, h)) != (w, h);
    log(&format!(
        "grabando {} a {w}x{h} @ {fps} fps, H.264 {} Mbps, buffer {} s (máximo en esta PC: {} s), encoder: {}",
        cap.describe(),
        cfg.bitrate_mbps,
        cfg.seconds,
        cfg.max_seconds(),
        enc.name
    ));
    *failing = None;
    notify(Event::Started(enc.device()));

    let mut conv: Option<Converter> = None;
    let timer = Timer::new();
    let t0 = now_100ns();
    let mut au = AudioState {
        game_ch: Channel::default(),
        desktop: Channel::default(),
        mic: Channel::default(),
        game,
        next_check: 0,
        masks: Vec::new(),
    };
    notify(Event::Game(au.game.name()));
    let mut game_monitor = restarted;
    let mut next_aim = 0i64;
    // Cuándo controlar la imagen del monitor actual (una vez por cada `Converter`).
    let mut probe_at: Option<i64> = None;
    au.sync(cfg, 0);
    let mut next_frame = 0i64;
    let mut packets: VecDeque<Packet> = VecDeque::new();
    let mut out = Vec::new();
    let mut pending: Option<PendingRecord> = None;
    let mut live: Option<LiveRecord> = None;

    loop {
        loop {
            match rx.try_recv() {
                Ok(Cmd::Stop) | Err(TryRecvError::Disconnected) => {
                    if let Some(mut l) = live.take() {
                        let now = now_100ns() - t0;
                        let to = frames_at(now).min(frames_at(l.video_end));
                        live_audio(&mut l, cfg, &au, to);
                        finish_live(l, notify);
                    }
                    return Ok(End::Stop);
                }
                Ok(Cmd::Save) => {
                    let now = now_100ns() - t0;
                    if save_clip(cfg, &packets, &enc, &au, now, frame_dur, notify) && cfg.sound_on_save {
                        sound::play_saved();
                        au.masks.push((now, now + sound::SAVED_LEN + SOUND_LATENCY));
                    }
                }
                Ok(Cmd::StartRecord) => {
                    if live.is_none() && pending.is_none() {
                        pending = Some(PendingRecord { path: clip_path(&cfg.output_dir, &au.game.folder_name()) });
                    }
                }
                Ok(Cmd::StopRecord) => {
                    if let Some(mut l) = live.take() {
                        let now = now_100ns() - t0;
                        let to = frames_at(now).min(frames_at(l.video_end));
                        live_audio(&mut l, cfg, &au, to);
                        finish_live(l, notify);
                    } else if pending.take().is_some() {
                        notify(Event::RecordFailed(
                            tr!("la grabación no llegó a empezar", "the recording didn't start", "a gravação não chegou a começar").into(),
                        ));
                    }
                }
                Ok(Cmd::Update(c)) => {
                    if cfg.output_device != c.output_device {
                        // No mezclar el audio anterior con el de otra salida (ni duplicar el juego).
                        au.desktop = Channel::default();
                        au.game_ch = Channel::default();
                    }
                    *cfg = c;
                    au.sync(cfg, now_100ns() - t0);
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        let keep = cfg.seconds as i64 * 10_000_000;

        let now = now_100ns() - t0;
        if au.game.poll(now) {
            let name = au.game.name();
            log(&format!("juego detectado: {}", name.as_deref().unwrap_or("ninguno")));
            notify(Event::Game(name));
        }
        if now >= next_aim {
            next_aim = now + AIM_EVERY;
            // Cuando el juego aparece o se muda de monitor, el video toma la resolución de ese monitor.
            let gm = au.game.monitor();
            let native = gm.is_some() && gm != game_monitor;
            game_monitor = gm;
            if let Some(m) = gm.or_else(game::active_monitor) {
                if let Aim::Restart = cap.aim(m, native) {
                    if let Some(mut l) = live.take() {
                        let to = frames_at(now).min(frames_at(l.video_end));
                        live_audio(&mut l, cfg, &au, to);
                        finish_live(l, notify);
                    }
                    return Ok(End::Restart(m));
                }
            }
        }
        cap.poll(now)?;
        if let Some(f) = &cap.latest {
            if !conv.as_ref().is_some_and(|c| c.is_for(f)) {
                conv = Some(Converter::new(&cap.device, &cap.context, f, w, h, fps, 8)?);
                probe_at = Some(now + PROBE_AFTER);
            }
        }
        au.sync(cfg, now);
        au.game_ch.poll(t0);
        au.desktop.poll(t0);
        au.mic.poll(t0);

        if let Some(l) = live.as_mut() {
            let to = frames_at(now - AUDIO_SAFETY).min(audio_available(cfg, &au));
            live_audio(l, cfg, &au, to);
        }

        enc.poll(&mut out)?;
        feed_live(&mut pending, &mut live, &out, &enc, cfg, frame_dur, notify);
        packets.extend(out.drain(..));
        if !packets.is_empty() {
            *untested = None;
        }

        if now >= next_frame {
            let pts = (now / frame_dur) * frame_dur;
            let visible = live.is_some() || pending.is_some() || cfg.capture_mode == CaptureMode::Screen || au.game.visible();
            if let Some(c) = conv.as_mut() {
                // Solo convertir si el encoder pidió otra imagen; si está ocupado se salta un cuadro.
                if enc.pending_input > 0 {
                    let tex = if visible { c.convert(cap.cursor())? } else { c.black() };
                    if visible && probe_at.is_some_and(|t| now >= t) {
                        probe_at = None;
                        log(&c.probe(&tex));
                    }
                    #[cfg(feature = "devtools")]
                    if reject {
                        anyhow::bail!("encoder de prueba: {w}x{h} no es múltiplo de 16 (0x80004005)");
                    }
                    enc.feed(&tex, pts, frame_dur)?;
                }
            }
            next_frame = pts + frame_dur;
        }

        trim_video(&mut packets, now - keep);
        let a_min = frames_at(now - keep - 20_000_000);
        au.game_ch.buf.trim_before(a_min);
        au.desktop.buf.trim_before(a_min);
        au.mic.buf.trim_before(a_min);
        au.masks.retain(|m| m.1 > now - keep - 20_000_000);

        timer.sleep(next_frame - (now_100ns() - t0));
    }
}

/// Descarta GOPs completos que ya quedaron fuera de la ventana.
fn trim_video(p: &mut VecDeque<Packet>, min_pts: i64) {
    while p.front().is_some_and(|f| !f.key) {
        p.pop_front();
    }
    while let Some(second) = p.iter().skip(1).position(|x| x.key).map(|i| i + 1) {
        if p[second].pts > min_pts {
            break;
        }
        p.drain(..second);
    }
}

/// Mezcla juego, micrófono y escritorio con sus volúmenes (el aviso de guardado se silencia en escritorio).
/// Corre en el hilo de grabación al apretar la tecla: va por tramos cortos para no frenar la captura
/// ni pedir otra copia del audio entero.
fn mixed_audio(cfg: &Config, au: &AudioState, from: i64, to: i64) -> Vec<i16> {
    const CHUNK: usize = 4096; // frames por tramo
    let n = (to - from).max(0) as usize;
    // Partes del canal escritorio donde no sonó el aviso de guardado (los avisos ya están en orden).
    let frame = |t: i64| ((frames_at(t) - from).max(0) as usize).min(n);
    let mut desktop = Vec::new();
    let mut at = 0;
    for (a, b) in au.masks.iter().map(|&(a, b)| (frame(a), frame(b))).chain([(n, n)]) {
        if a > at {
            desktop.push((at, a));
        }
        at = at.max(b);
    }

    let mut out = Vec::with_capacity(n * 2);
    let mut buf = [0f32; CHUNK * 2];
    for c0 in (0..n).step_by(CHUNK) {
        let c1 = (c0 + CHUNK).min(n);
        let mix = &mut buf[..(c1 - c0) * 2];
        mix.fill(0.0);
        let f = from + c0 as i64;
        if cfg.separate_game_audio() {
            au.game_ch.buf.mix_into(mix, f, cfg.game_volume as f32 / 100.0);
        }
        if cfg.mic_audio {
            au.mic.buf.mix_into(mix, f, cfg.mic_volume as f32 / 100.0);
        }
        if cfg.desktop_audio {
            for &(a, b) in &desktop {
                let (a, b) = (a.max(c0), b.min(c1));
                if a < b {
                    au.desktop.buf.mix_into(&mut mix[(a - c0) * 2..(b - c0) * 2], from + a as i64, cfg.desktop_volume as f32 / 100.0);
                }
            }
        }
        out.extend(mix.iter().map(|x| x.clamp(i16::MIN as f32, i16::MAX as f32) as i16));
    }
    out
}

/// Arma el trabajo de guardado y lo lanza en otro hilo. Devuelve false si no había nada que guardar.
fn save_clip(cfg: &Config, packets: &VecDeque<Packet>, enc: &Encoder, au: &AudioState, now: i64, frame_dur: i64, notify: &Notify) -> bool {
    let keep = cfg.seconds as i64 * 10_000_000;
    let no_video = || tr!("todavía no hay video en el buffer", "there's no video in the buffer yet", "ainda não há vídeo no buffer");
    let fail = |m: &str| {
        notify(Event::SaveFailed(m.into()));
        false
    };
    let Some(video_type) = enc.type_blob() else { return fail(no_video()) };
    let min = now - keep;
    let start = packets
        .iter()
        .rposition(|p| p.key && p.pts <= min)
        .or_else(|| packets.iter().position(|p| p.key));
    let Some(start) = start else { return fail(no_video()) };
    let pk: Vec<Packet> = packets.iter().skip(start).cloned().collect();
    log(&format!("clip: {} cuadros, {} fotogramas clave", pk.len(), pk.iter().filter(|p| p.key).count()));
    let base = pk[0].pts;
    let end = pk.last().map_or(base, |p| p.pts) + frame_dur;
    let audio = cfg.audio_on().then(|| mixed_audio(cfg, au, frames_at(base), frames_at(end)));
    if au.game.pid().is_none() {
        if cfg.separate_game_audio() {
            log("clip sin canal de juego: no se detectó ningún juego");
        }
        if cfg.capture_mode == CaptureMode::GamesOnly {
            log("clip en negro: el modo \"Solo juegos\" no detectó ningún juego en pantalla completa");
        }
    }

    let path = clip_path(&cfg.output_dir, &au.game.folder_name());
    let job = mux::Job { path, video_type, packets: pk, base, frame_dur, audio };
    let notify = notify.clone();
    std::thread::spawn(move || match mux::write(job) {
        Ok(p) => {
            log(&format!("clip guardado: {}", p.display()));
            notify(Event::Saved(p));
        }
        Err(e) => {
            log(&format!("no se pudo guardar el clip: {e:?}"));
            notify(Event::SaveFailed(e.to_string()));
        }
    });
    true
}

#[cfg(all(test, feature = "devtools"))]
mod tests {
    use super::*;

    #[test]
    fn default_output_preserves_process_routing() {
        assert_eq!(desktop_sources(Some(42), ""), (Source::AllBut(42), Some(Source::System)));
        assert_eq!(desktop_sources(None, ""), (Source::System, None));
    }

    #[test]
    fn explicit_output_never_falls_back_to_another_device() {
        for pid in [None, Some(42)] {
            assert_eq!(desktop_sources(pid, "headphones"), (Source::Output("headphones".into()), None));
        }
    }

    #[test]
    fn explicit_output_does_not_mix_game_twice_and_keeps_mic() {
        let mut au = AudioState {
            game_ch: Channel::default(), desktop: Channel::default(), mic: Channel::default(),
            game: game::Detector::default(), next_check: 0, masks: Vec::new(),
        };
        au.game_ch.buf.push_at(0, Some(&[1000, 1000]), 1);
        au.desktop.buf.push_at(0, Some(&[100, 100]), 1);
        au.mic.buf.push_at(0, Some(&[10, 10]), 1);
        let mut cfg = Config { mic_audio: true, ..Config::default() };
        assert_eq!(mixed_audio(&cfg, &au, 0, 1), vec![1110, 1110]);
        cfg.output_device = "headphones".into();
        assert_eq!(mixed_audio(&cfg, &au, 0, 1), vec![110, 110]);
        cfg.desktop_audio = false;
        assert_eq!(mixed_audio(&cfg, &au, 0, 1), vec![10, 10]);
    }
}
