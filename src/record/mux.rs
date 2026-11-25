//! Escribe el clip a MP4 con el Sink Writer de Media Foundation.
//! El video se copia tal cual (sin recodificar); el audio PCM se comprime a AAC.

use std::path::{Path, PathBuf};

use anyhow::Result;
use windows::core::HSTRING;
use windows::Win32::Media::MediaFoundation::*;

use super::encoder::Packet;
use crate::mf::{self, time_of, Mf};

pub struct Job {
    pub path: PathBuf,
    pub video_type: Vec<u8>,
    pub packets: Vec<Packet>,
    pub base: i64,
    pub frame_dur: i64,
    pub audio: Option<Vec<i16>>,
}

/// Sink Writer de Media Foundation ya configurado: escribe video H.264 tal cual y audio PCM como AAC.
/// Lo usan el guardado del replay (de una vez) y la grabación de pantalla completa (en vivo).
pub struct SinkWriter {
    writer: IMFSinkWriter,
    video_stream: u32,
    audio_stream: Option<u32>,
}

impl SinkWriter {
    /// Abre `path` para escribir. `with_audio` agrega la pista de audio (PCM 48 kHz estéreo).
    pub fn open(path: &Path, video_type: &[u8], with_audio: bool) -> Result<Self> {
        unsafe {
            let vtype = MFCreateMediaType()?;
            MFInitAttributesFromBlob(&vtype, video_type)?;

            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.unwrap();
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;

            let url = HSTRING::from(path.as_os_str());
            let writer = MFCreateSinkWriterFromURL(&url, None, &attrs)?;
            let video_stream = writer.AddStream(&vtype)?;
            writer.SetInputMediaType(video_stream, &vtype, None)?;

            let audio_stream = if with_audio {
                let s = writer.AddStream(&mf::aac_type()?)?;
                writer.SetInputMediaType(s, &mf::pcm_type()?, None)?;
                Some(s)
            } else {
                None
            };

            writer.BeginWriting()?;
            Ok(Self { writer, video_stream, audio_stream })
        }
    }

    /// Escribe un paquete de video. `time` es relativo al comienzo del archivo.
    pub fn video(&self, data: &[u8], time: i64, dur: i64, key: bool) -> Result<()> {
        unsafe {
            let s = mf::sample(data, time, dur.max(1))?;
            if key {
                s.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            self.writer.WriteSample(self.video_stream, &s)?;
        }
        Ok(())
    }

    /// Escribe un tramo de audio PCM estéreo. `time` es relativo al comienzo del archivo.
    pub fn audio(&self, pcm: &[i16], time: i64) -> Result<()> {
        let Some(stream) = self.audio_stream else { return Ok(()) };
        if pcm.is_empty() {
            return Ok(());
        }
        unsafe {
            let bytes = std::slice::from_raw_parts(pcm.as_ptr() as *const u8, std::mem::size_of_val(pcm));
            self.writer.WriteSample(stream, &mf::pcm_sample(bytes, time)?)?;
        }
        Ok(())
    }

    /// Cierra el archivo (sin esto el MP4 queda incompleto).
    pub fn finish(self) -> Result<()> {
        unsafe {
            self.writer.Finalize()?;
        }
        Ok(())
    }
}

pub fn write(job: Job) -> Result<PathBuf> {
    let mf = Mf::init();
    let r = write_inner(&job);
    drop(mf);
    if r.is_err() {
        let _ = std::fs::remove_file(&job.path);
    } else {
        // Forma de onda y fotogramas clave listos para el editor (así abre el clip al instante).
        let wave = job.audio.as_deref().map(crate::clipcache::wave_from_pcm).unwrap_or_default();
        let kf: Vec<i64> = job.packets.iter().filter(|p| p.key).map(|p| p.pts - job.base).collect();
        crate::clipcache::save(&job.path, &wave, &kf);
    }
    r.map(|_| job.path)
}

fn write_inner(job: &Job) -> Result<()> {
    if let Some(dir) = job.path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let writer = SinkWriter::open(&job.path, &job.video_type, job.audio.is_some())?;

    const CHUNK: usize = 1024; // frames de audio por muestra
    let empty = Vec::new();
    let audio = job.audio.as_ref().unwrap_or(&empty);
    let total_af = audio.len() / 2;
    let n = job.packets.len();
    let (mut vi, mut ai) = (0usize, 0usize);
    loop {
        let vt = (vi < n).then(|| job.packets[vi].pts - job.base);
        let at = (job.audio.is_some() && ai < total_af).then(|| time_of(ai as i64));
        let write_audio = match (vt, at) {
            (None, None) => break,
            (Some(v), Some(a)) => a < v,
            (None, Some(_)) => true,
            (Some(_), None) => false,
        };
        if write_audio {
            let frames = CHUNK.min(total_af - ai);
            let bytes = &audio[ai * 2..(ai + frames) * 2];
            writer.audio(bytes, time_of(ai as i64))?;
            ai += frames;
        } else {
            let p = &job.packets[vi];
            let t = p.pts - job.base;
            let d = if vi + 1 < n { job.packets[vi + 1].pts - p.pts } else { job.frame_dur };
            writer.video(&p.data, t, d, p.key)?;
            vi += 1;
        }
    }
    writer.finish()
}
