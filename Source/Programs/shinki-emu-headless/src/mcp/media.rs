use super::*;
use serde_json::json;

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub(super) struct Listen {
    /// Look back 1–5000 ms (default 2000).
    duration_ms: Option<u32>,
}
#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
pub(super) struct Clip {
    /// Sampling window 100–5000 ms (default 2000).
    duration_ms: Option<u32>,
    /// 2–8 frames including both endpoints (default 4).
    frames: Option<u32>,
}

fn wav(samples: &[i16]) -> Vec<u8> {
    let len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + len as usize);
    bytes.extend(b"RIFF");
    bytes.extend((36 + len).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    for v in [16u32, 0x00020001, 48000, 192000, 0x00100004] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend(b"data");
    bytes.extend(len.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    bytes
}
fn audio(samples: &[i16]) -> ContentBlock {
    ContentBlock::audio(STANDARD.encode(wav(samples)), "audio/wav")
}
pub(super) fn listen(t: &Timeline<'_>, a: Listen) -> Result<CallToolResult> {
    let ms = a.duration_ms.unwrap_or(2000);
    if !(1..=5000).contains(&ms) {
        return Err(err("duration_ms must be 1..5000"));
    }
    let (_, end, pcm) = t
        .session
        .capture_audio(ms as usize * 48)
        .ok_or_else(|| err("core has no host PCM output"))?;
    if pcm.is_empty() {
        return Err(err("no played PCM available yet"));
    }
    Ok(CallToolResult::success(vec![
        ContentBlock::text(
            json!({"played_end":end,"audio_frames":pcm.len()/2,"sample_rate":48000}).to_string(),
        ),
        audio(&pcm),
    ]))
}

pub(super) fn watch(
    t: &mut Timeline<'_>,
    a: Clip,
    with_audio: bool,
    tick: &mut u64,
    reply: &Reply,
) -> Result<CallToolResult> {
    let ms = a.duration_ms.unwrap_or(2000);
    let count = a.frames.unwrap_or(4);
    if !(100..=5000).contains(&ms) || !(2..=8).contains(&count) {
        return Err(err("expected duration_ms 100..5000 and frames 2..8"));
    }
    let duration = Duration::from_millis(ms.into());
    let mut thumbnails = Vec::new();
    let mut times = Vec::new();
    let mut first = None;
    let mut sound = "not_requested";
    let mut samples = Vec::new();
    let start = Instant::now();
    for i in 0..count {
        while start.elapsed() < duration * i / (count - 1) {
            if reply.is_closed() {
                return Err(err("cancelled"));
            }
            t.advance()?;
            *tick += 1;
        }
        t.poll()?;
        let elapsed = start.elapsed().as_millis();
        let mut offset = None;
        if with_audio {
            sound = "no_host_pcm";
            if let Some((generation, played, pcm)) =
                t.session
                    .capture_audio(if i + 1 == count { 48000 * 10 } else { 0 })
            {
                let (g, p) = *first.get_or_insert((generation, played));
                if g != generation {
                    sound = "audio_reset";
                } else {
                    let n = played.saturating_sub(p);
                    offset = Some(n);
                    if i + 1 == count {
                        sound = if n == 0 {
                            "no_played_pcm"
                        } else if n > (pcm.len() / 2) as u64 {
                            "incomplete_history"
                        } else {
                            samples.extend_from_slice(&pcm[pcm.len() - 2 * n as usize..]);
                            "ok"
                        };
                    }
                }
            }
        }
        let f = t.frame()?;
        let (w, h) = (f.info.width, f.info.height);
        times.push(json!({"ms":elapsed,"tick":*tick,"frame":t.acquired,"source_size":[w,h],"audio_frame":offset}));
        let img = image::RgbaImage::from_raw(w, h, capture::canonical(&f)?)
            .ok_or_else(|| err("invalid frame"))?;
        let thumb = image::DynamicImage::ImageRgba8(img)
            .thumbnail(w.min(640), h.min(360))
            .into_rgba8();
        thumbnails.push(thumb);
    }
    let state = t.session.state()?.state;
    let metadata = json!({
        "session_state":state, "frames":times, "audio":sound,
        "sample_rate":48000, "audio_frames":samples.len()/2
    });
    let mut blocks = vec![ContentBlock::text(metadata.to_string())];
    // Keep PNG compression outside the sampling interval.
    for thumb in thumbnails {
        if reply.is_closed() {
            return Err(err("cancelled"));
        }
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(
            &thumb,
            thumb.width(),
            thumb.height(),
            image::ExtendedColorType::Rgba8,
        )?;
        blocks.push(ContentBlock::image(STANDARD.encode(png), "image/png"));
    }
    if !samples.is_empty() {
        blocks.push(audio(&samples));
    }
    Ok(CallToolResult::success(blocks))
}

#[test]
fn wav_is_native_mcp_audio() {
    let block = serde_json::to_value(audio(&[-32768, 32767])).unwrap();
    assert_eq!(block["type"], "audio");
    assert_eq!(block["mimeType"], "audio/wav");
    let bytes = STANDARD.decode(block["data"].as_str().unwrap()).unwrap();
    assert_eq!(&bytes[..12], b"RIFF\x28\0\0\0WAVE");
    assert_eq!(&bytes[20..28], &[1, 0, 2, 0, 128, 187, 0, 0]);
    assert_eq!(&bytes[36..], b"data\x04\0\0\0\0\x80\xff\x7f");
}
