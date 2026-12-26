//! Makes a file fit for WhatsApp: the right format, a small preview, its length and its shape.
//! Pictures are handled here. Sound and video need `ffmpeg`, and files that already fit are sent without it.

use std::io::Cursor;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageDecoder, ImageReader};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::content::Content;
use crate::core::ApiError;
use crate::media::{MediaStore, kind_of};
use crate::ops::types::{Facts, Media};

/// Conversions take whole processor cores, and requests must stay fast while they run.
static PREVIEWS: Semaphore = Semaphore::const_new(2);
static WORKERS: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(std::thread::available_parallelism().map_or(2, |n| (n.get() / 4).clamp(1, 4))));

/// A small file can hold a picture that takes gigabytes once it is unpacked.
const MOST_PIXELS: u64 = 100_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Want {
    Image,
    SmallImage,
    Video,
    SmallVideo,
    Loop,
    Note,
    Voice,
    Audio,
    Document,
    Sticker,
    /// An image or a video, whichever it is.
    Either,
    /// The picture of a link preview.
    Preview,
}

/// What a conversion made. It is kept next to the original, so sending one file to many people converts it once.
#[derive(Serialize, Deserialize)]
struct Made {
    id: String,
    mime: String,
    facts: Facts,
}

fn unsupported(what: &str) -> ApiError {
    let text = format!("This file is not {what} that WhatsApp can show. Send it as a document instead.");
    ApiError::new(415, "MEDIA_UNSUPPORTED", text)
}

fn broken(what: &str) -> ApiError {
    ApiError::new(422, "MEDIA_BROKEN", format!("This {what} cannot be read. The file may be damaged or incomplete."))
}

fn needs_ffmpeg() -> ApiError {
    let text = "This file has to be converted, and ffmpeg is not installed next to the gateway. \
                Install ffmpeg, or send MP4 (H.264), OGG (Opus) or WebP.";
    ApiError::new(501, "MEDIA_NEEDS_FFMPEG", text)
}

fn internal(e: impl Into<anyhow::Error>) -> ApiError {
    e.into().into()
}

/// How ffmpeg must read each type. Naming the reader keeps it away from formats, such as playlists, that open other
/// files on this machine.
fn reader(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "image/jpeg" => "jpeg_pipe",
        "image/png" => "png_pipe",
        "image/webp" => "webp_pipe",
        "image/gif" => "gif",
        "video/mp4" | "video/quicktime" | "video/3gpp" | "audio/mp4" => "mov",
        "video/webm" => "matroska",
        "audio/ogg; codecs=opus" | "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/wav" => "wav",
        "audio/flac" => "flac",
        "audio/aac" => "aac",
        "audio/amr" => "amr",
        _ => return None,
    })
}

async fn run(program: &str, args: Vec<String>, what: &str) -> Result<Vec<u8>, ApiError> {
    let child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(needs_ffmpeg()),
        other => other.map_err(internal)?,
    };
    let done = tokio::time::timeout(Duration::from_secs(180), child.wait_with_output()).await;
    let done = done
        .map_err(|_| ApiError::new(422, "MEDIA_TOO_LONG", "Converting this file takes longer than three minutes."))?
        .map_err(internal)?;
    if !done.status.success() {
        tracing::info!(program, error = %String::from_utf8_lossy(&done.stderr).trim(), "a file could not be converted");
        return Err(broken(what));
    }
    Ok(done.stdout)
}

/// Runs ffmpeg on a stored file. Without `extension` the answer is what it wrote to its output.
async fn ffmpeg(
    store: &MediaStore,
    from: &Path,
    kind: &str,
    what: &str,
    options: &str,
    extension: Option<&str>,
) -> Result<Vec<u8>, ApiError> {
    let format = reader(kind).ok_or_else(|| unsupported(what))?;
    let mut args: Vec<String> = "-nostdin -hide_banner -loglevel error -y -threads 4 -protocol_whitelist file"
        .split(' ')
        .map(String::from)
        .collect();
    args.extend([
        "-max_pixels".into(),
        MOST_PIXELS.to_string(),
        "-f".into(),
        format.into(),
        "-i".into(),
        from.display().to_string(),
    ]);
    args.extend(options.split_whitespace().map(String::from));
    let Some(extension) = extension else {
        args.push("-".into());
        // Its own output is a pipe, which the list of allowed inputs does not cover.
        return run("ffmpeg", args, what).await;
    };
    let out = store.part().with_extension(extension);
    args.push(out.display().to_string());
    let ran = run("ffmpeg", args, what).await;
    let bytes = match ran {
        Ok(_) => tokio::fs::read(&out).await.map_err(internal),
        Err(e) => Err(e),
    };
    let _ = tokio::fs::remove_file(&out).await;
    bytes
}

#[derive(Default)]
struct Probe {
    seconds: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    video: Option<String>,
    audio: Option<String>,
}

async fn probe(path: &Path, kind: &str, what: &str) -> Result<Probe, ApiError> {
    let format = reader(kind).ok_or_else(|| unsupported(what))?;
    let mut args: Vec<String> =
        "-v error -protocol_whitelist file -show_entries format=duration:stream=codec_type,codec_name,width,height:stream_side_data=rotation -of json -f"
            .split(' ')
            .map(String::from)
            .collect();
    args.extend([format.into(), path.display().to_string()]);
    let text = run("ffprobe", args, what).await?;
    let found: Value = serde_json::from_slice(&text).map_err(internal)?;
    let mut probe = Probe {
        seconds: found["format"]["duration"]
            .as_str()
            .and_then(|d| d.parse::<f64>().ok())
            .map(|d| d.round().max(1.0) as u32),
        ..Probe::default()
    };
    for stream in found["streams"].as_array().into_iter().flatten() {
        let codec = stream["codec_name"].as_str().map(str::to_owned);
        match stream["codec_type"].as_str() {
            Some("video") if probe.video.is_none() => {
                let side = |name: &str| stream[name].as_u64().map(|v| v as u32);
                (probe.width, probe.height, probe.video) = (side("width"), side("height"), codec);
                let turned = stream["side_data_list"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|s| s["rotation"].as_i64().is_some_and(|angle| angle.rem_euclid(180) == 90));
                if turned {
                    std::mem::swap(&mut probe.width, &mut probe.height);
                }
            }
            Some("audio") if probe.audio.is_none() => probe.audio = codec,
            _ => {}
        }
    }
    Ok(probe)
}

fn jpeg(picture: &DynamicImage, quality: u8) -> Result<Vec<u8>, ApiError> {
    let mut out = Vec::new();
    // JPEG has no transparency. Without this, see-through parts of a logo turn black.
    let flat = if picture.color().has_alpha() {
        let mut white = image::RgbaImage::from_pixel(picture.width(), picture.height(), image::Rgba([255; 4]));
        image::imageops::overlay(&mut white, &picture.to_rgba8(), 0, 0);
        DynamicImage::ImageRgba8(white).to_rgb8()
    } else {
        picture.to_rgb8()
    };
    JpegEncoder::new_with_quality(&mut out, quality).encode_image(&flat).map_err(internal)?;
    Ok(out)
}

/// Reads a picture the way up its camera held it.
fn picture(bytes: &[u8]) -> Result<DynamicImage, ApiError> {
    let bad = |_| broken("image");
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(internal)?;
    let mut decoder = reader.into_decoder().map_err(bad)?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MOST_PIXELS {
        let text = format!("This image is {width} by {height} pixels. The most is 100 megapixels.");
        return Err(ApiError::new(413, "MEDIA_TOO_LARGE", text));
    }
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).map_err(bad)?;
    picture.apply_orientation(orientation);
    Ok(picture)
}

fn small(picture: &DynamicImage, side: u32) -> Result<String, ApiError> {
    let small =
        if picture.width().max(picture.height()) > side { picture.thumbnail(side, side) } else { picture.clone() };
    Ok(STANDARD.encode(jpeg(&small, 70)?))
}

/// Animated pictures in WebP have a flag for it in their extended header.
fn moves(kind: &str, bytes: &[u8]) -> bool {
    match kind {
        "image/webp" => bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|flags| flags & 2 != 0),
        "image/gif" | "video/mp4" | "video/webm" | "video/quicktime" | "video/3gpp" => true,
        _ => false,
    }
}

/// 64 steps of loudness from 0 to 100, which the phone draws under a voice note.
fn waveform(samples: &[i16]) -> Vec<u8> {
    let step = samples.len().div_ceil(64).max(1);
    let mut loud: Vec<f64> = samples
        .chunks(step)
        .map(|part| (part.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / part.len() as f64).sqrt())
        .collect();
    loud.resize(64, 0.0);
    let most = loud.iter().copied().fold(1.0, f64::max);
    loud.iter().map(|l| (l / most * 100.0) as u8).collect()
}

struct Job<'a> {
    store: &'a MediaStore,
    path: &'a Path,
    kind: &'a str,
    id: String,
    size: u64,
}

impl Job<'_> {
    async fn keep(&self, bytes: Vec<u8>, mime: &str, facts: Facts) -> Result<Made, ApiError> {
        let size = bytes.len() as u64;
        Ok(Made { id: self.store.put(&bytes).await?, mime: mime.into(), facts: Facts { size, ..facts } })
    }

    fn same(&self, mime: &str, facts: Facts) -> Made {
        Made { id: self.id.clone(), mime: mime.into(), facts: Facts { size: self.size, ..facts } }
    }

    async fn image(&self, side: Option<u32>, preview: u32) -> Result<Made, ApiError> {
        if !matches!(self.kind, "image/jpeg" | "image/png" | "image/webp" | "image/gif") {
            return Err(unsupported("an image"));
        }
        let bytes = tokio::fs::read(self.path).await.map_err(internal)?;
        let fits = matches!(self.kind, "image/jpeg" | "image/png") && side.is_none();
        let work = tokio::task::spawn_blocking(move || {
            let mut picture = picture(&bytes)?;
            if let Some(side) = side
                && picture.width().max(picture.height()) > side
            {
                picture = picture.resize(side, side, image::imageops::FilterType::CatmullRom);
            }
            let facts = Facts {
                width: Some(picture.width()),
                height: Some(picture.height()),
                thumbnail: Some(small(&picture, preview)?),
                ..Facts::default()
            };
            Ok::<_, ApiError>((if fits { None } else { Some(jpeg(&picture, 82)?) }, facts))
        });
        match work.await.map_err(internal)?? {
            (None, facts) => Ok(self.same(self.kind, facts)),
            (Some(bytes), facts) => self.keep(bytes, "image/jpeg", facts).await,
        }
    }

    async fn frame(&self, path: &Path, kind: &str) -> Result<String, ApiError> {
        let options = "-frames:v 1 -vf scale=100:100:force_original_aspect_ratio=decrease -c:v mjpeg -f mjpeg";
        let frame = ffmpeg(self.store, path, kind, "video", options, Some("jpg")).await?;
        Ok(STANDARD.encode(frame))
    }

    async fn video(&self, want: Want) -> Result<Made, ApiError> {
        let video = self.kind.starts_with("video/") || (self.kind == "image/gif" && want != Want::Video);
        if !video {
            return Err(unsupported("a video"));
        }
        let probe = match probe(self.path, self.kind, "video").await {
            // Without ffmpeg an MP4 still goes out, only without a preview.
            Err(e) if e.code == "MEDIA_NEEDS_FFMPEG" && self.kind == "video/mp4" => {
                return Ok(self.same(self.kind, Facts::default()));
            }
            other => other?,
        };
        if probe.video.is_none() {
            return Err(unsupported("a video"));
        }
        let plain = self.kind == "video/mp4"
            && probe.video.as_deref() == Some("h264")
            && probe.audio.as_deref().is_none_or(|a| a == "aac");
        let mut facts = Facts { seconds: probe.seconds, ..Facts::default() };
        if plain && matches!(want, Want::Video | Want::Loop) {
            (facts.width, facts.height) = (probe.width, probe.height);
            facts.thumbnail = Some(self.frame(self.path, self.kind).await?);
            return Ok(self.same("video/mp4", facts));
        }
        // H.264 needs even sides.
        let shape = match want {
            Want::Note => "crop='min(iw,ih)':'min(iw,ih)',scale=640:640",
            Want::SmallVideo => {
                "scale='min(1280,iw)':'min(1280,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2"
            }
            _ => "scale=trunc(iw/2)*2:trunc(ih/2)*2",
        };
        let sound = if want == Want::Loop { "-an" } else { "-c:a aac -b:a 128k" };
        let quality = if want == Want::SmallVideo { 28 } else { 24 };
        let options = format!(
            "-vf {shape} -c:v libx264 -preset veryfast -crf {quality} -pix_fmt yuv420p {sound} -movflags +faststart -f mp4"
        );
        let bytes = ffmpeg(self.store, self.path, self.kind, "video", &options, Some("mp4")).await?;
        let mut made = self.keep(bytes, "video/mp4", facts).await?;
        let path = self.store.path(&made.id).unwrap_or_default();
        let after = self::probe(&path, "video/mp4", "video").await?;
        (made.facts.width, made.facts.height) = (after.width, after.height);
        made.facts.thumbnail = Some(self.frame(&path, "video/mp4").await?);
        Ok(made)
    }

    async fn voice(&self) -> Result<Made, ApiError> {
        if !self.kind.starts_with("audio/") && !self.kind.starts_with("video/") {
            return Err(unsupported("a sound"));
        }
        let mut made = if self.kind == "audio/ogg; codecs=opus" {
            self.same(self.kind, Facts::default())
        } else {
            let options = "-vn -c:a libopus -b:a 32k -ar 48000 -ac 1 -application voip -map_metadata -1 -f ogg";
            let bytes = ffmpeg(self.store, self.path, self.kind, "sound", options, Some("ogg")).await?;
            self.keep(bytes, "audio/ogg; codecs=opus", Facts::default()).await?
        };
        let path = self.store.path(&made.id).unwrap_or_default();
        let options = "-ac 1 -ar 8000 -c:a pcm_s16le -f s16le";
        match ffmpeg(self.store, &path, "audio/ogg; codecs=opus", "sound", options, None).await {
            Err(e) if e.code == "MEDIA_NEEDS_FFMPEG" => {}
            Err(e) => return Err(e),
            Ok(sound) => {
                let samples: Vec<i16> = sound.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
                made.facts.seconds = Some((samples.len() as u32).div_ceil(8000).max(1));
                made.facts.waveform = Some(STANDARD.encode(waveform(&samples)));
            }
        }
        Ok(made)
    }

    async fn audio(&self) -> Result<Made, ApiError> {
        if !self.kind.starts_with("audio/") && !self.kind.starts_with("video/") {
            return Err(unsupported("a sound"));
        }
        if matches!(self.kind, "audio/mpeg" | "audio/mp4" | "audio/aac" | "audio/amr" | "audio/ogg; codecs=opus") {
            let seconds = match probe(self.path, self.kind, "sound").await {
                Err(e) if e.code == "MEDIA_NEEDS_FFMPEG" => None,
                other => other?.seconds,
            };
            return Ok(self.same(self.kind, Facts { seconds, ..Facts::default() }));
        }
        let options = "-vn -c:a aac -b:a 128k -movflags +faststart -f ipod";
        let bytes = ffmpeg(self.store, self.path, self.kind, "sound", options, Some("m4a")).await?;
        let mut made = self.keep(bytes, "audio/mp4", Facts::default()).await?;
        let path = self.store.path(&made.id).unwrap_or_default();
        made.facts.seconds = probe(&path, "audio/mp4", "sound").await?.seconds;
        Ok(made)
    }

    async fn sticker(&self) -> Result<Made, ApiError> {
        if !self.kind.starts_with("image/") && !self.kind.starts_with("video/") {
            return Err(unsupported("an image"));
        }
        let facts = |animated| Facts { width: Some(512), height: Some(512), animated, ..Facts::default() };
        let bytes = tokio::fs::read(self.path).await.map_err(internal)?;
        let animated = moves(self.kind, &bytes);
        if self.kind == "image/webp" {
            let square = ImageReader::with_format(Cursor::new(&bytes), image::ImageFormat::WebP).into_dimensions();
            // ffmpeg cannot read animated WebP, and it already is what WhatsApp wants.
            if animated || square.is_ok_and(|side| side == (512, 512)) {
                return Ok(self.same("image/webp", facts(animated)));
            }
        }
        let fit = "scale=512:512:force_original_aspect_ratio=decrease,format=rgba,pad=512:512:-1:-1:color=#00000000";
        if !animated {
            let options = format!("-frames:v 1 -vf {fit} -c:v libwebp -quality 80 -f webp");
            let made = ffmpeg(self.store, self.path, self.kind, "image", &options, Some("webp")).await?;
            return self.keep(made, "image/webp", facts(false)).await;
        }
        // WhatsApp drops animated stickers above 500 KB.
        let mut made = Vec::new();
        for (fps, quality) in [(15, 60), (12, 35), (8, 15)] {
            let options = format!("-t 8 -an -vf fps={fps},{fit} -c:v libwebp_anim -loop 0 -quality {quality} -f webp");
            made = ffmpeg(self.store, self.path, self.kind, "video", &options, Some("webp")).await?;
            if made.len() <= 500_000 {
                return self.keep(made, "image/webp", facts(true)).await;
            }
        }
        let size = made.len() / 1000;
        let text =
            format!("The sticker is {size} KB after compressing. WhatsApp allows 500 KB, so use a shorter clip.");
        Err(ApiError::new(413, "MEDIA_TOO_LARGE", text))
    }

    async fn make(&self, want: Want) -> Result<Made, ApiError> {
        match want {
            Want::Image => self.image(None, 100).await,
            Want::SmallImage => self.image(Some(1600), 100).await,
            Want::Preview => self.image(Some(1200), 300).await,
            Want::Either if self.kind.starts_with("image/") => self.image(None, 100).await,
            Want::Either => self.video(Want::Video).await,
            Want::Video | Want::SmallVideo | Want::Loop | Want::Note => self.video(want).await,
            Want::Voice => self.voice().await,
            Want::Audio => self.audio().await,
            Want::Sticker => self.sticker().await,
            Want::Document => Ok(self.same(self.kind, Facts::default())),
        }
    }
}

/// Any sound or video as the samples of a call: 16 kHz, mono.
pub async fn sound(store: &MediaStore, media: &Media, longest: usize) -> Result<Vec<i16>, ApiError> {
    let path = media.file.as_deref().ok_or_else(|| unsupported("a sound"))?;
    let kind = media.mime.as_deref().unwrap_or_default();
    if !kind.starts_with("audio/") && !kind.starts_with("video/") {
        return Err(unsupported("a sound"));
    }
    let options = format!("-vn -t {} -ac 1 -ar 16000 -c:a pcm_s16le -f s16le", longest + 1);
    let sound = ffmpeg(store, path, kind, "sound", &options, None).await?;
    if sound.len() > longest * 32_000 {
        let why = format!("A call can play at most {} minutes at once.", longest / 60);
        return Err(ApiError::new(422, "MEDIA_TOO_LONG", why));
    }
    Ok(sound.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect())
}

async fn ready(store: &MediaStore, media: &mut Media, want: Want) -> Result<(), ApiError> {
    let asked = media.mime.clone();
    store.fill(media).await?;
    let (id, path) = (media.id.clone().unwrap_or_default(), media.file.clone().unwrap_or_default());
    let size = tokio::fs::metadata(&path).await.map_err(internal)?.len();
    if want == Want::Document {
        // The person who sends a document knows its type better than its first bytes do.
        media.facts = Some(Facts { size, ..Facts::default() });
        media.mime = asked.or_else(|| media.mime.take());
        if media.name.as_ref().is_none_or(|n| n.trim().is_empty()) {
            media.name = Some(format!("file.{}", extension(media.mime.as_deref().unwrap_or_default())));
        }
        return Ok(());
    }
    let note = path.with_extension(format!("{want:?}").to_lowercase());
    let earlier = tokio::fs::read(&note).await.ok().and_then(|text| serde_json::from_slice::<Made>(&text).ok());
    let made = match earlier.filter(|made| store.path(&made.id).is_some_and(|p| p.is_file())) {
        Some(made) => made,
        None => {
            // The picture of a link takes a moment, so it never waits for the videos of others.
            let workers = if want == Want::Preview { &PREVIEWS } else { &WORKERS };
            let _turn = workers.acquire().await.map_err(internal)?;
            let kind = crate::media::kind(&path).await?.ok_or_else(|| unsupported("a kind of file"))?;
            let made = Job { store, path: &path, kind, id, size }.make(want).await?;
            tokio::fs::write(&note, serde_json::to_vec(&made).map_err(internal)?).await.map_err(internal)?;
            made
        }
    };
    media.file = store.path(&made.id);
    (media.id, media.mime, media.facts) = (Some(made.id), Some(made.mime), Some(made.facts));
    Ok(())
}

pub fn extension(mime: &str) -> &'static str {
    match mime.split(';').next().unwrap_or_default() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/3gpp" => "3gp",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        "audio/wav" => "wav",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "application/json" => "json",
        "text/plain" => "txt",
        "text/csv" => "csv",
        _ => "bin",
    }
}

/// Fetches, converts and measures every file of a message.
pub async fn prepare(store: &MediaStore, content: &mut Content) -> Result<(), ApiError> {
    let want = match content {
        Content::Image { compress, .. } => {
            if *compress {
                Want::SmallImage
            } else {
                Want::Image
            }
        }
        Content::Video { compress, .. } => {
            if *compress {
                Want::SmallVideo
            } else {
                Want::Video
            }
        }
        Content::Gif { .. } => Want::Loop,
        Content::VideoNote { .. } => Want::Note,
        Content::Voice { .. } => Want::Voice,
        Content::Audio { .. } => Want::Audio,
        Content::Document { .. } => Want::Document,
        Content::Sticker { .. } => Want::Sticker,
        Content::Link { .. } => Want::Preview,
        Content::Location { picture, .. } | Content::LiveLocation { picture, .. } => {
            // One that arrived has its small picture only, and is passed on with it.
            if let Some(p) = picture
                && [&p.id, &p.url, &p.base64].iter().all(|v| v.is_none())
            {
                p.base64 = p.facts.take().and_then(|f| f.thumbnail);
            }
            Want::Preview
        }
        Content::Product { .. } => Want::Image,
        _ => Want::Either,
    };
    for file in content.files() {
        ready(store, file, want).await?;
    }
    Ok(())
}

/// The picture has until `end` to arrive. Making it small is our own work and has its own time.
pub async fn preview_picture(store: &MediaStore, url: String, end: tokio::time::Instant) -> Result<Media, ApiError> {
    let late = |_| ApiError::new(422, "MEDIA_UNREACHABLE", "The picture did not come in time.");
    let mut media = Media { url: Some(url), ..Media::default() };
    tokio::time::timeout_at(end, store.fill(&mut media)).await.map_err(late)??;
    ready(store, &mut media, Want::Preview).await?;
    Ok(media)
}

/// The type of a stored file from its content.
pub fn kind_in(head: &[u8]) -> Option<&'static str> {
    match kind_of(head) {
        // OGG is only a container. WhatsApp plays Opus inside it and nothing else.
        Some("audio/ogg; codecs=opus") if !head.windows(8).any(|w| w == b"OpusHead") => Some("audio/ogg"),
        kind => kind,
    }
}
