use crate::CwXmlError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fps(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FrameTime(pub u32);

impl FrameTime {
    pub fn seconds(self, fps: Fps) -> f64 {
        self.0 as f64 / fps.0 as f64
    }
}

pub fn parse_time(value: &str, fps: Fps) -> Result<FrameTime, CwXmlError> {
    let value = value.trim();
    if value.is_empty() {
        return invalid(value, "time value is empty");
    }
    if fps.0 == 0 {
        return invalid(value, "fps must be greater than zero");
    }

    if let Some(frames) = value.strip_suffix('f') {
        let frames = frames.parse::<u32>().map_err(|_| CwXmlError::InvalidTime {
            value: value.to_string(),
            reason: "frame values must be unsigned integers like 12f".to_string(),
        })?;
        return Ok(FrameTime(frames));
    }

    if let Some(seconds) = value.strip_suffix('s') {
        return parse_seconds(value, seconds, fps);
    }

    if value.matches(':').count() == 3 {
        return parse_timecode(value, fps);
    }

    invalid(
        value,
        "expected frames (12f), seconds (4s), or timecode (00:00:04:12)",
    )
}

fn parse_seconds(original: &str, seconds: &str, fps: Fps) -> Result<FrameTime, CwXmlError> {
    let (whole, frac) = seconds.split_once('.').unwrap_or((seconds, ""));
    if whole.is_empty() || !whole.chars().all(|c| c.is_ascii_digit()) {
        return invalid(original, "seconds must be a non-negative decimal number");
    }
    if !frac.chars().all(|c| c.is_ascii_digit()) {
        return invalid(original, "seconds must be a non-negative decimal number");
    }

    let whole_frames = whole
        .parse::<u128>()
        .ok()
        .and_then(|v| v.checked_mul(fps.0 as u128))
        .ok_or_else(|| CwXmlError::InvalidTime {
            value: original.to_string(),
            reason: "seconds value overflows frame range".to_string(),
        })?;

    let frac_frames = if frac.is_empty() {
        0
    } else {
        let numerator = frac.parse::<u128>().map_err(|_| CwXmlError::InvalidTime {
            value: original.to_string(),
            reason: "seconds fraction is too large".to_string(),
        })?;
        let denominator =
            10u128
                .checked_pow(frac.len() as u32)
                .ok_or_else(|| CwXmlError::InvalidTime {
                    value: original.to_string(),
                    reason: "seconds fraction is too precise".to_string(),
                })?;
        let scaled =
            numerator
                .checked_mul(fps.0 as u128)
                .ok_or_else(|| CwXmlError::InvalidTime {
                    value: original.to_string(),
                    reason: "seconds value overflows frame range".to_string(),
                })?;
        if scaled % denominator != 0 {
            return invalid(
                original,
                "seconds must resolve exactly to whole frames at this fps",
            );
        }
        scaled / denominator
    };

    let frames = whole_frames
        .checked_add(frac_frames)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| CwXmlError::InvalidTime {
            value: original.to_string(),
            reason: "time value overflows frame range".to_string(),
        })?;
    Ok(FrameTime(frames))
}

fn parse_timecode(value: &str, fps: Fps) -> Result<FrameTime, CwXmlError> {
    let parts: Vec<_> = value.split(':').collect();
    let [hh, mm, ss, ff]: [&str; 4] = parts.try_into().map_err(|_| CwXmlError::InvalidTime {
        value: value.to_string(),
        reason: "timecode must have four fields".to_string(),
    })?;
    let hours = parse_tc_part(value, hh, "hours")?;
    let minutes = parse_tc_part(value, mm, "minutes")?;
    let seconds = parse_tc_part(value, ss, "seconds")?;
    let frames = parse_tc_part(value, ff, "frames")?;

    if minutes >= 60 || seconds >= 60 {
        return invalid(value, "timecode minutes and seconds must be less than 60");
    }
    if frames >= fps.0 {
        return invalid(value, "timecode frame component must be less than fps");
    }

    let total_seconds = (hours as u128)
        .checked_mul(3600)
        .and_then(|v| v.checked_add(minutes as u128 * 60))
        .and_then(|v| v.checked_add(seconds as u128))
        .ok_or_else(|| CwXmlError::InvalidTime {
            value: value.to_string(),
            reason: "timecode overflows frame range".to_string(),
        })?;
    let total_frames = total_seconds
        .checked_mul(fps.0 as u128)
        .and_then(|v| v.checked_add(frames as u128))
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| CwXmlError::InvalidTime {
            value: value.to_string(),
            reason: "timecode overflows frame range".to_string(),
        })?;

    Ok(FrameTime(total_frames))
}

fn parse_tc_part(value: &str, part: &str, label: &str) -> Result<u32, CwXmlError> {
    if part.len() != 2 || !part.chars().all(|c| c.is_ascii_digit()) {
        return invalid(value, &format!("timecode {label} must be two digits"));
    }
    part.parse::<u32>().map_err(|_| CwXmlError::InvalidTime {
        value: value.to_string(),
        reason: format!("timecode {label} is invalid"),
    })
}

fn invalid<T>(value: &str, reason: &str) -> Result<T, CwXmlError> {
    Err(CwXmlError::InvalidTime {
        value: value.to_string(),
        reason: reason.to_string(),
    })
}
