//! Turns downloaded sound into an MP3 or WAV file.
//!
//! YouTube's sound is AAC. For players that don't take it, it is decoded here and either
//! encoded again as MP3 or left unpacked as WAV. Neither can sound better than what the site
//! had: the M4A choice keeps exactly that, untouched. Symphonia reads and decodes the AAC
//! (MPL-2.0), rusty_mp3 encodes the MP3 (Apache-2.0).

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

const NO_SOUND: &str = "The sound couldn't be converted: there is no sound in it";

fn write(e: std::io::Error) -> String {
    format!("Couldn't write the sound file: {e}")
}

/// Decodes the sound in `source` (an MP4 or M4A with AAC), handing it over piece by piece as
/// samples for each speaker in turn, with how many speakers there are and the rate.
fn decode(source: File, mut take: impl FnMut(&[f32], u16, u32) -> Result<(), String>) -> Result<(), String> {
    let bad = |what: &str| format!("The sound couldn't be converted: {what}");
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(&Hint::new(), stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| bad("its wrapping wasn't recognised"))?;
    let track = format.default_track(TrackType::Audio).ok_or(NO_SOUND)?;
    let track_id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| bad("its kind of sound isn't known"))?;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(params, &AudioDecoderOptions::default()).map_err(|_| bad("its kind of sound can't be decoded"))?;
    let mut samples: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => return Ok(()),
            Err(_) => return Err(bad("the downloaded sound is damaged")),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                samples.resize(decoded.samples_interleaved(), 0.0);
                decoded.copy_to_slice_interleaved(&mut samples);
                take(&samples, decoded.spec().channels().count() as u16, decoded.spec().rate())?;
            }
            // One bad packet is a click, not the end of the song.
            Err(Error::DecodeError(_)) => {}
            Err(_) => return Err(bad("the downloaded sound is damaged")),
        }
    }
}

/// Writes the sound in `source` to `out` as an MP3, at the most MP3 allows: every encoding
/// loses a little, and at 320 kbit/s this second one adds the least.
pub fn to_mp3(source: File, out: &Path) -> Result<(), String> {
    let mut encoder = rusty_mp3::Mp3Encoder::new(rusty_mp3::Mp3EncoderConfig { bitrate_kbps: 320, vbr_quality: None });
    let mut file = BufWriter::with_capacity(1 << 20, File::create(out).map_err(write)?);
    let drain = |encoder: &mut rusty_mp3::Mp3Encoder, file: &mut BufWriter<File>| -> Result<(), String> {
        while let Ok(packet) = encoder.next_packet() {
            file.write_all(&packet).map_err(write)?;
        }
        Ok(())
    };
    let mut heard = false;
    decode(source, |samples, channels, rate| {
        encoder.push_pcm_f32(samples, channels, rate).map_err(|_| "The sound couldn't be converted: this kind (channels or rate) doesn't fit in an MP3".to_string())?;
        heard = true;
        drain(&mut encoder, &mut file)
    })?;
    if !heard {
        return Err(NO_SOUND.to_string());
    }
    encoder.finish();
    drain(&mut encoder, &mut file)?;
    // The first frame was a placeholder: now that the length is known, the real one (which
    // tells players how long the song is and what to trim) goes in its place.
    let mut file = file.into_inner().map_err(|e| write(e.into_error()))?;
    if let Some(tag) = encoder.lame_tag_frame() {
        file.seek(SeekFrom::Start(0)).map_err(write)?;
        file.write_all(tag).map_err(write)?;
    }
    file.sync_all().map_err(write)
}

/// Writes the sound in `source` to `out` as a 16-bit WAV, the kind every player and editor takes.
pub fn to_wav(source: File, out: &Path) -> Result<(), String> {
    let mut file = BufWriter::with_capacity(1 << 20, File::create(out).map_err(write)?);
    file.write_all(&[0; 44]).map_err(write)?;
    let mut kind = None;
    let mut bytes = 0u64;
    decode(source, |samples, channels, rate| {
        if *kind.get_or_insert((channels, rate)) != (channels, rate) {
            return Err("The sound couldn't be converted: its rate changes partway".to_string());
        }
        bytes += samples.len() as u64 * 2;
        // A WAV counts its size in 32 bits.
        if bytes > u32::MAX as u64 - 36 {
            return Err("This is too long for a WAV file (about 6 hours at most). Choose M4A or MP3".to_string());
        }
        for sample in samples {
            file.write_all(&((sample.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes()).map_err(write)?;
        }
        Ok(())
    })?;
    let (channels, rate) = kind.ok_or(NO_SOUND)?;
    let (bytes, frame) = (bytes as u32, channels * 2);
    let mut head = Vec::with_capacity(44);
    head.extend(b"RIFF");
    head.extend((bytes + 36).to_le_bytes());
    head.extend(b"WAVEfmt ");
    head.extend(16u32.to_le_bytes());
    head.extend(1u16.to_le_bytes());
    head.extend(channels.to_le_bytes());
    head.extend(rate.to_le_bytes());
    head.extend((rate * frame as u32).to_le_bytes());
    head.extend(frame.to_le_bytes());
    head.extend(16u16.to_le_bytes());
    head.extend(b"data");
    head.extend(bytes.to_le_bytes());
    let mut file = file.into_inner().map_err(|e| write(e.into_error()))?;
    file.seek(SeekFrom::Start(0)).map_err(write)?;
    file.write_all(&head).map_err(write)?;
    file.sync_all().map_err(write)
}
