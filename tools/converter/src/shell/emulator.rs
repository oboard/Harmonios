//! Single-command transport for the desktop VPM backboardd socket.
use serde_json::{json, Value};
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::time::Duration;

fn input(args: &[&str], w: u32, h: u32) -> Result<Value, String> {
    let coord = |s: &str, limit: u32| {
        s.parse::<u32>()
            .ok()
            .filter(|&v| v < limit)
            .map(|v| f64::from(v) / f64::from(limit))
            .ok_or_else(|| format!("Expected pixel coordinate in 0..{limit}, got {s}"))
    };
    match args {
        ["input", kind @ ("tap" | "longpress"), x, y] => {
            let name = if *kind == "tap" { "tap" } else { "longPress" };
            Ok(json!({(name): [coord(x,w)?,coord(y,h)?]}))
        }
        ["input", "swipe", x, y, x2, y2, rest @ ..] if rest.len() <= 1 => {
            let ms = rest
                .first()
                .unwrap_or(&"240")
                .parse::<u64>()
                .ok()
                .filter(|ms| (60..=1200).contains(ms))
                .ok_or("Swipe duration must be 60..1200 ms")?;
            Ok(json!({"swipe":[coord(x,w)?,coord(y,h)?,coord(x2,w)?,coord(y2,h)?,ms]}))
        }
        ["input", "keyevent", key] => match key.to_ascii_uppercase().as_str() {
            key @ ("HOME" | "POWER" | "VOLUME_UP" | "VOLUME_DOWN" | "APP_SWITCH" | "SPOTLIGHT") => {
                Ok(json!({"key":key}))
            }
            _ => Err(format!("Unsupported emulator key {key}")),
        },
        _ => Err("Use wm size or input tap, longpress, swipe or keyevent".into()),
    }
}

pub(super) fn execute(dir: &str, cmd: &str) -> Result<String, String> {
    let dir = Path::new(dir);
    if !dir.is_absolute() {
        return Err("Use --device emulator:/absolute/path/to/ipc".into());
    }
    let meta = std::fs::read(dir.join("surfaces/surface_latest.json"))
        .map_err(|e| format!("Cannot read emulator display size ({e})"))?;
    let meta: Value = serde_json::from_slice(&meta).map_err(|e| e.to_string())?;
    let size = |key: &str| {
        meta[key]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v != 0)
            .ok_or_else(|| format!("Invalid display {key}"))
    };
    let (w, h) = (size("width")?, size("height")?);
    let args: Vec<_> = cmd.split_whitespace().collect();
    if args == ["wm", "size"] {
        return Ok(format!("Physical size: {w}x{h}\n"));
    }
    let event = input(&args, w, h)?.to_string();
    UnixDatagram::unbound()
        .and_then(|socket| {
            socket.set_write_timeout(Some(Duration::from_secs(1)))?;
            socket.send_to(event.as_bytes(), dir.join("hid.sock"))
        })
        .map_err(|e| format!("Cannot send emulator input ({e})"))?;
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn converts_pixels_and_preserves_duration() {
        let parse = |cmd: &str| input(&cmd.split_whitespace().collect::<Vec<_>>(), 100, 200);
        assert_eq!(
            parse("input swipe 75 50 0 100 300").unwrap(),
            json!({"swipe":[0.75,0.25,0.0,0.5,300]})
        );
        assert_eq!(
            parse("input longpress 50 100").unwrap(),
            json!({"longPress":[0.5,0.5]})
        );
        assert!(parse("input tap 100 10").is_err());
        assert!(parse("input keyevent UNKNOWN").is_err());
        assert!(parse("input swipe 0 0 2 3 0").is_err());
    }
}
