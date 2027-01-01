//! Shared RGBA framebuffer, pure-Rust BMP encoder, and localhost HTTP mirror
//! server for desktop Harmonios simulator frontends.
//!
//! Matches the mirroring pattern used by `tools/inspector`: the frontend polls
//! metadata and renders double-buffered frames from `http://127.0.0.1:<port>/frame.bmp?seq=<N>`.
//! Using uncompressed 24-bit BMP keeps encoding zero-dependency and near-instant
//! while being natively decoded by macOS ImageIO and `nsh` `<Image />`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

/// A simple CPU-backed RGBA8 framebuffer that can render standby / status
/// screens and touch overlays before a full GPU swapchain is attached.
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pixels: Vec<u8>,
    seq: u64,
    bmp_cache: Arc<Vec<u8>>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        Self {
            width: w,
            height: h,
            pixels,
            seq: 0,
            bmp_cache: Arc::default(),
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return;
        }
        self.width = w;
        self.height = h;
        self.pixels.resize((w as usize) * (h as usize) * 4, 0);
        self.bmp_cache = Arc::default();
    }

    pub fn clear(&mut self, r: u8, g: u8, b: u8) {
        for chunk in self.pixels.chunks_exact_mut(4) {
            chunk[0] = r;
            chunk[1] = g;
            chunk[2] = b;
            chunk[3] = 255;
        }
    }

    pub fn fill_vertical_gradient(&mut self, top: (u8, u8, u8), bottom: (u8, u8, u8)) {
        let w = self.width as usize;
        let h = self.height.max(1) as usize;
        for y in 0..h {
            let t = y as f32 / (h.saturating_sub(1).max(1)) as f32;
            let r = lerp_u8(top.0, bottom.0, t);
            let g = lerp_u8(top.1, bottom.1, t);
            let b = lerp_u8(top.2, bottom.2, t);
            let row = &mut self.pixels[y * w * 4..(y + 1) * w * 4];
            for px in row.chunks_exact_mut(4) {
                px[0] = r;
                px[1] = g;
                px[2] = b;
                px[3] = 255;
            }
        }
    }

    #[inline]
    pub fn set_pixel(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a: u8) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        if a == 255 {
            self.pixels[idx] = r;
            self.pixels[idx + 1] = g;
            self.pixels[idx + 2] = b;
            self.pixels[idx + 3] = 255;
        } else if a > 0 {
            let af = a as f32 / 255.0;
            let inv = 1.0 - af;
            self.pixels[idx] = (r as f32 * af + self.pixels[idx] as f32 * inv) as u8;
            self.pixels[idx + 1] = (g as f32 * af + self.pixels[idx + 1] as f32 * inv) as u8;
            self.pixels[idx + 2] = (b as f32 * af + self.pixels[idx + 2] as f32 * inv) as u8;
            self.pixels[idx + 3] = 255;
        }
    }

    pub fn fill_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        rgba: (u8, u8, u8, u8),
    ) {
        let r = radius.max(0).min(w / 2).min(h / 2);
        let r2 = (r * r) as f32;
        for py in y..(y + h) {
            for px in x..(x + w) {
                let mut inside = true;
                if r > 0 {
                    let dx = if px < x + r {
                        x + r - px
                    } else if px >= x + w - r {
                        px - (x + w - r - 1)
                    } else {
                        0
                    };
                    let dy = if py < y + r {
                        y + r - py
                    } else if py >= y + h - r {
                        py - (y + h - r - 1)
                    } else {
                        0
                    };
                    if dx > 0 && dy > 0 && (dx * dx + dy * dy) as f32 > r2 {
                        inside = false;
                    }
                }
                if inside {
                    self.set_pixel(px, py, rgba.0, rgba.1, rgba.2, rgba.3);
                }
            }
        }
    }

    pub fn draw_circle(&mut self, cx: i32, cy: i32, radius: i32, rgba: (u8, u8, u8, u8)) {
        let r2 = radius * radius;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy <= r2 {
                    self.set_pixel(cx + dx, cy + dy, rgba.0, rgba.1, rgba.2, rgba.3);
                }
            }
        }
    }

    pub fn draw_text(&mut self, x: i32, y: i32, scale: i32, text: &str, rgba: (u8, u8, u8, u8)) {
        let s = scale.max(1);
        let mut cursor_x = x;
        for ch in text.chars() {
            if ch == '\n' {
                cursor_x = x;
                continue;
            }
            let glyph = glyph_5x7(ch);
            for (row_idx, row_bits) in glyph.iter().enumerate() {
                for col_idx in 0..5 {
                    if (row_bits >> (4 - col_idx)) & 1 != 0 {
                        for sy in 0..s {
                            for sx in 0..s {
                                self.set_pixel(
                                    cursor_x + col_idx * s + sx,
                                    y + row_idx as i32 * s + sy,
                                    rgba.0,
                                    rgba.1,
                                    rgba.2,
                                    rgba.3,
                                );
                            }
                        }
                    }
                }
            }
            cursor_x += 6 * s;
        }
    }

    /// Upload an external RGBA8 image buffer and publish a new frame sequence.
    pub fn upload_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) {
        let expected = (width as usize) * (height as usize) * 4;
        if rgba.len() < expected {
            return;
        }
        self.resize(width, height);
        self.pixels.copy_from_slice(&rgba[..expected]);
        self.commit();
    }

    /// Scale and blit a BGRA8888 or Apple BGR10_XR (`'w30r'`) `IOSurface`
    /// buffer (e.g. from `backboardd` / `SpringBoard`) into this framebuffer
    /// and publish a new BMP frame sequence for `MirrorServer`.
    pub fn blit_iosurface_bgra(
        &mut self,
        src_width: u32,
        src_height: u32,
        bytes_per_row: u32,
        bgra: &[u8],
    ) -> bool {
        if src_width == 0 || src_height == 0 || self.width == 0 || self.height == 0 {
            return false;
        }
        let stride = bytes_per_row as usize;
        let min_row = src_width as usize * 4;
        if stride < min_row || bgra.len() < stride.saturating_mul(src_height as usize) {
            return false;
        }

        // Detect Apple MTLPixelFormatBGR10_XR ('w30r') / BGRA10_XR ('w40a'):
        // 10-bit extended-range channels B=[0..10), G=[10..20), R=[20..30)
        // where 0.0 = 384 (0x180) and 1.0 = 894 (0x37E), and top 2 bits [30..32)
        // may be 0x00 (BGR10_XR) or 0xC0 (2-bit alpha = 1.0).
        // Pure XR10 black is 0x18060180 or 0xD8060180; pure XR10 white is
        // 0x37EDFB7E or 0xF7EDFB7E.
        let is_bgr10_xr = {
            let mut xr_like = 0u32;
            let mut bgra_alpha_ff = 0u32;
            let mut samples = 0u32;
            for gy in 0..8usize {
                let sy = (gy * src_height as usize) / 8;
                let row = &bgra[sy * stride..sy * stride + min_row];
                for gx in 0..8usize {
                    let sx = (gx * src_width as usize) / 8;
                    let sp = sx * 4;
                    let word = u32::from_le_bytes([
                        row[sp],
                        row[sp + 1],
                        row[sp + 2],
                        row[sp + 3],
                    ]);
                    samples += 1;
                    let top = row[sp + 3];
                    if top == 0xFF {
                        bgra_alpha_ff += 1;
                    }
                    let b10 = word & 0x3FF;
                    let g10 = (word >> 10) & 0x3FF;
                    let r10 = (word >> 20) & 0x3FF;
                    if (350..=920).contains(&b10)
                        && (350..=920).contains(&g10)
                        && (350..=920).contains(&r10)
                        && top != 0xFF
                    {
                        xr_like += 1;
                    }
                }
            }
            samples > 0 && bgra_alpha_ff * 2 < samples && xr_like * 10 >= samples * 7
        };

        // Auto-match preview framebuffer dimensions to the exact guest surface
        // aspect ratio at crisp ~2x Retina preview resolution (capped at 720px
        // wide for fast BMP streaming) so text & icons are never stretched or blurry.
        let (target_w, target_h) = if src_width > 720 {
            let tw = (src_width / 2).max(1);
            let th = (src_height / 2).max(1);
            (tw, th)
        } else {
            (src_width, src_height)
        };
        if self.width != target_w || self.height != target_h {
            self.resize(target_w, target_h);
        }

        let dw = self.width as usize;
        let dh = self.height as usize;
        let sw = src_width as usize;
        let sh = src_height as usize;
        let box2x = sw == dw * 2 && sh == dh * 2;

        #[inline]
        fn decode_px(src: &[u8], sp: usize, is_xr: bool) -> (u16, u16, u16) {
            if is_xr {
                let word = u32::from_le_bytes([src[sp], src[sp + 1], src[sp + 2], src[sp + 3]]);
                let r = (((word >> 20) & 0x3FF).saturating_sub(384).min(510) + 1) >> 1;
                let g = (((word >> 10) & 0x3FF).saturating_sub(384).min(510) + 1) >> 1;
                let b = ((word & 0x3FF).saturating_sub(384).min(510) + 1) >> 1;
                (r.min(255) as u16, g.min(255) as u16, b.min(255) as u16)
            } else {
                (src[sp + 2] as u16, src[sp + 1] as u16, src[sp] as u16)
            }
        }

        // Keep the hot half-resolution loop independent of format detection
        // and indexing checks. Each output pixel consumes two adjacent pairs.
        fn half_row<const XR: bool>(dst: &mut [u8], top: &[u8], bottom: &[u8]) {
            let (top, _) = top.as_chunks::<8>();
            let (bottom, _) = bottom.as_chunks::<8>();
            let (dst, _) = dst.as_chunks_mut::<4>();
            for ((out, a), b) in dst.iter_mut().zip(top).zip(bottom) {
                let (ra, ga, ba) = decode_px(a, 0, XR);
                let (rb, gb, bb) = decode_px(a, 4, XR);
                let (rc, gc, bc) = decode_px(b, 0, XR);
                let (rd, gd, bd) = decode_px(b, 4, XR);
                *out = [
                    ((ra + rb + rc + rd + 2) >> 2) as u8,
                    ((ga + gb + gc + gd + 2) >> 2) as u8,
                    ((ba + bb + bc + bd + 2) >> 2) as u8,
                    255,
                ];
            }
        }

        for dy in 0..dh {
            let dst_row = &mut self.pixels[dy * dw * 4..(dy + 1) * dw * 4];
            if box2x {
                let start = dy * 2 * stride;
                let top = &bgra[start..start + min_row];
                let bottom = &bgra[start + stride..start + stride + min_row];
                if is_bgr10_xr {
                    half_row::<true>(dst_row, top, bottom);
                } else {
                    half_row::<false>(dst_row, top, bottom);
                }
            } else {
                let sy = (dy as u64 * src_height as u64 / dh as u64) as usize;
                let src_row = &bgra[sy * stride..sy * stride + min_row];
                for dx in 0..dw {
                    let sx = (dx as u64 * src_width as u64 / dw as u64) as usize;
                    let (r, g, b) = decode_px(src_row, sx * 4, is_bgr10_xr);
                    let dp = dx * 4;
                    dst_row[dp] = r as u8;
                    dst_row[dp + 1] = g as u8;
                    dst_row[dp + 2] = b as u8;
                    dst_row[dp + 3] = 255;
                }
            }
        }
        self.commit();
        true
    }

    /// Encode the current RGBA pixels into an uncompressed 24-bit bottom-up BMP
    /// and advance the frame sequence number.
    pub fn commit(&mut self) -> u64 {
        let w = self.width as usize;
        let h = self.height as usize;
        let row_bytes = w * 3;
        let padded_row = (row_bytes + 3) & !3;
        let pixel_bytes = padded_row * h;
        let file_size = 54 + pixel_bytes;
        // HTTP and capture workers keep immutable snapshots while encoding or
        // writing. Reuse the allocation when no reader still holds this BMP.
        if Arc::get_mut(&mut self.bmp_cache).is_none() {
            self.bmp_cache = Arc::default();
        }
        let bmp = Arc::get_mut(&mut self.bmp_cache).unwrap();
        if bmp.is_empty() {
            bmp.reserve(file_size);

            // BITMAPFILEHEADER (14 bytes)
            bmp.extend_from_slice(b"BM");
            bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&54u32.to_le_bytes());

            // BITMAPINFOHEADER (40 bytes)
            bmp.extend_from_slice(&40u32.to_le_bytes());
            bmp.extend_from_slice(&(self.width as i32).to_le_bytes());
            bmp.extend_from_slice(&(self.height as i32).to_le_bytes());
            bmp.extend_from_slice(&1u16.to_le_bytes()); // planes
            bmp.extend_from_slice(&24u16.to_le_bytes()); // bpp
            bmp.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
            bmp.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
            bmp.extend_from_slice(&2835u32.to_le_bytes());
            bmp.extend_from_slice(&2835u32.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());

            bmp.resize(file_size, 0);
        }
        for (row, out) in self
            .pixels
            .chunks_exact(w * 4)
            .rev()
            .zip(bmp[54..].chunks_exact_mut(padded_row))
        {
            for (px, bgr) in row
                .chunks_exact(4)
                .zip(out[..row_bytes].chunks_exact_mut(3))
            {
                bgr.copy_from_slice(&[px[2], px[1], px[0]]);
            }
        }
        self.seq += 1;
        self.seq
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn shared_bmp(&self) -> Arc<Vec<u8>> {
        Arc::clone(&self.bmp_cache)
    }

    pub fn bmp_bytes(&self) -> &[u8] {
        &self.bmp_cache
    }
}

/// Shared handle around a `Framebuffer` plus an embedded localhost HTTP server.
pub struct MirrorServer {
    base_url: String,
    frame: Arc<Mutex<Framebuffer>>,
    stop: Arc<AtomicBool>,
}

impl MirrorServer {
    pub fn start(frame: Arc<Mutex<Framebuffer>>) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("bind mirror server: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("mirror local_addr: {e}"))?
            .port();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let frame_bg = Arc::clone(&frame);
        thread::Builder::new()
            .name("hm-mirror-http".into())
            .spawn(move || serve_loop(listener, frame_bg, stop_bg))
            .map_err(|e| format!("spawn mirror server: {e}"))?;

        Ok(Self {
            base_url: format!("http://127.0.0.1:{port}"),
            frame,
            stop,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn frame(&self) -> &Arc<Mutex<Framebuffer>> {
        &self.frame
    }
}

impl Drop for MirrorServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake blocking accept without polling a timer when the GUI is idle.
        let _ = TcpStream::connect(self.base_url.trim_start_matches("http://"));
    }
}

fn serve_loop(listener: TcpListener, frame: Arc<Mutex<Framebuffer>>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                handle_client(&mut stream, &frame);
            }
            Err(_) => {
                thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
}

fn handle_client(stream: &mut TcpStream, frame: &Arc<Mutex<Framebuffer>>) {
    // On macOS, accepted sockets inherit O_NONBLOCK from a non-blocking
    // listener. Switch back to blocking mode so large BMP writes never
    // truncate with WouldBlock.
    let _ = stream.set_nonblocking(false);
    let mut buf = [0u8; 1024];
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
    let Ok(n) = stream.read(&mut buf) else { return };
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let path = req
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");

    if path.starts_with("/meta.json") {
        let (w, h, seq, bytes) = frame
            .lock()
            .map(|fb| (fb.width, fb.height, fb.seq(), fb.bmp_bytes().len()))
            .unwrap_or((0, 0, 0, 0));
        let body = format!(
            "{{\"width\":{w},\"height\":{h},\"seq\":{seq},\"bytes\":{bytes}}}"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        return;
    }

    if path.starts_with("/frame.bmp") {
        let bytes = frame.lock().map(|fb| fb.shared_bmp()).unwrap_or_default();
        if bytes.is_empty() {
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
            return;
        }
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: image/bmp\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&bytes);
        let _ = stream.flush();
        return;
    }

    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
}

#[inline]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).clamp(0.0, 255.0) as u8
}

/// Minimal 5x7 uppercase/ASCII bitmap font for status & diagnostic frames.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b10000, 0b11110, 0b00001, 0b00001, 0b11110],
        '6' => [0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000],
        '>' => [0b10000, 0b01000, 0b00100, 0b00010, 0b00100, 0b01000, 0b10000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        _ => [0; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_bmp_header() {
        let mut fb = Framebuffer::new(16, 8);
        fb.clear(10, 20, 30);
        let seq = fb.commit();
        assert_eq!(seq, 1);
        let bytes = fb.bmp_bytes();
        assert_eq!(&bytes[0..2], b"BM");
        assert_eq!(bytes.len(), 54 + 16 * 3 * 8);
        assert_eq!(u32::from_le_bytes(bytes[18..22].try_into().unwrap()), 16);
        assert_eq!(u32::from_le_bytes(bytes[22..26].try_into().unwrap()), 8);
    }

    #[test]
    fn downsample_padded_bgra_and_xr_rows() {
        let mut fb = Framebuffer::new(1, 1);
        let width = 722;
        let stride = width * 4 + 8;
        let mut pixels = vec![0; stride * 2];
        for xr in [false, true] {
            for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
                for (x, px) in row[..width * 4].chunks_exact_mut(4).enumerate() {
                    let value = if xr {
                        let c = 384 + 2 * (10 * y + x % 2) as u32;
                        (0xc0000000 | (c + 4) << 20 | (c + 2) << 10 | c).to_le_bytes()
                    } else {
                        let c = (10 * y + x % 2) as u8;
                        [c, c + 1, c + 2, 255]
                    };
                    px.copy_from_slice(&value);
                }
            }
            assert!(fb.blit_iosurface_bgra(width as u32, 2, stride as u32, &pixels));
            assert_eq!((fb.width, fb.height), (361, 1));
            assert!(fb.bmp_bytes()[54..54 + 361 * 3]
                .chunks_exact(3)
                .all(|p| p == [6, 7, 8]));
        }
    }

    #[test]
    fn shared_frame_survives_next_publish_and_resize() {
        let mut fb = Framebuffer::new(1, 2);
        fb.upload_rgba(1, 2, &[1, 2, 3, 255, 4, 5, 6, 255]);
        let first = fb.shared_bmp();
        fb.clear(7, 8, 9);
        fb.commit();
        assert_eq!(&fb.bmp_bytes()[54..], &[9, 8, 7, 0, 9, 8, 7, 0]);
        fb.resize(2, 1);
        fb.commit();
        assert_eq!(&first[54..], &[6, 5, 4, 0, 3, 2, 1, 0]);
        assert_eq!(fb.bmp_bytes()[18], 2);
    }

    #[test]
    fn serves_complete_mirror_frame() {
        let frame = Arc::new(Mutex::new(Framebuffer::new(636, 1430)));
        frame.lock().unwrap().commit();
        let mirror = MirrorServer::start(frame.clone()).unwrap();
        let mut socket =
            TcpStream::connect(mirror.base_url().trim_start_matches("http://")).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        socket
            .write_all(b"GET /frame.bmp?seq=1 HTTP/1.0\r\n\r\n")
            .unwrap();
        let mut response = vec![];
        socket.read_to_end(&mut response).unwrap();
        let offset = response.windows(4).position(|s| s == b"\r\n\r\n").unwrap() + 4;
        assert_eq!(&response[offset..], frame.lock().unwrap().bmp_bytes());
    }

    #[test]
    #[ignore = "release-mode preview throughput measurement"]
    fn preview_benchmark() {
        use std::{hint::black_box, time::Instant};
        let (w, h) = (1272, 2860);
        let mut fb = Framebuffer::new(1, 1);
        for color in [0xff2299aau32, 0xd8060180] {
            let data = color.to_le_bytes().repeat((w * h) as usize);
            let mut times = Vec::new();
            for i in 0..111 {
                let start = Instant::now();
                assert!(fb.blit_iosurface_bgra(w, h, w * 4, black_box(&data)));
                black_box(fb.bmp_bytes());
                if i >= 10 {
                    times.push(start.elapsed());
                }
            }
            times.sort();
            eprintln!("{color:x} median {:?}, p95 {:?}", times[50], times[95]);
        }
    }
}
