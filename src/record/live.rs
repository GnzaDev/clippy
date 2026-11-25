//! Grabación de pantalla completa en vivo: escribe el MP4 mientras graba, en su propio hilo,
//! para no frenar la captura. Recibe los paquetes ya codificados y el audio PCM mezclado.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::Result;

use super::mux::SinkWriter;
use crate::clipcache::WaveBuilder;
use crate::log::log;
use crate::mf::{time_of, Mf};

/// Lo que recibe el hilo que escribe el archivo en vivo.
pub enum Msg {
    /// Paquete H.264 con su marca de tiempo absoluta (desde el inicio de la sesión).
    Video { data: Arc<[u8]>, pts: i64, key: bool },
    /// Tramo de audio PCM estéreo y su primer frame, relativo al comienzo del archivo.
    Audio { pcm: Vec<i16>, at: i64 },
    Finish,
}

/// Arranca el hilo que escribe el archivo. `base` es la marca (100 ns) del primer fotograma;
/// `frame_dur` es la duración nominal de un cuadro, para el último paquete.
pub fn spawn(path: PathBuf, video_type: Vec<u8>, base: i64, frame_dur: i64, with_audio: bool) -> (Sender<Msg>, JoinHandle<Result<PathBuf>>) {
    let (tx, rx) = mpsc::channel();
    let p = path.clone();
    let handle = std::thread::spawn(move || write_thread(p, video_type, base, frame_dur, with_audio, rx));
    (tx, handle)
}

fn write_thread(path: PathBuf, video_type: Vec<u8>, base: i64, frame_dur: i64, with_audio: bool, rx: Receiver<Msg>) -> Result<PathBuf> {
    let mf = Mf::init();
    let r = write_live(&path, &video_type, base, frame_dur, with_audio, &rx);
    drop(mf);
    if r.is_err() {
        let _ = std::fs::remove_file(&path);
        return r.map(|_| path);
    }
    log(&format!("grabación de pantalla guardada: {}", path.display()));
    Ok(path)
}

fn write_live(path: &std::path::Path, video_type: &[u8], base: i64, frame_dur: i64, with_audio: bool, rx: &Receiver<Msg>) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let writer = SinkWriter::open(path, video_type, with_audio)?;
    let mut wave = WaveBuilder::new();
    let mut keys: Vec<i64> = Vec::new();
    // Un paquete de video se escribe recién cuando llega el siguiente: así su duración es la real.
    let mut pending: Option<(Arc<[u8]>, i64, bool)> = None;
    let mut fail: Option<anyhow::Error> = None;
    // Si el emisor se corta (por un error o al cerrar), se cierra el archivo igual.
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Video { data, pts, key } => {
                let t = pts - base;
                if let Some((pdata, ppts, pkey)) = pending.take() {
                    if let Err(e) = writer.video(&pdata, ppts - base, (t - (ppts - base)).max(1), pkey) {
                        fail = Some(e);
                        break;
                    }
                }
                if key {
                    keys.push(t);
                }
                pending = Some((data, pts, key));
            }
            Msg::Audio { pcm, at } => {
                wave.pad_to_time(time_of(at));
                for c in pcm.as_chunks::<2>().0 {
                    wave.push(c[0], c[1]);
                }
                if let Err(e) = writer.audio(&pcm, time_of(at)) {
                    fail = Some(e);
                    break;
                }
            }
            Msg::Finish => break,
        }
    }
    if let Some(e) = fail {
        return Err(e);
    }
    if let Some((data, pts, key)) = pending {
        writer.video(&data, pts - base, frame_dur, key)?;
    }
    writer.finish()?;
    crate::clipcache::save(path, &wave.finish(), &keys);
    Ok(())
}
