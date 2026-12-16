// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal RFB (VNC) client for QEMU's built-in VNC server: reads raw
//! framebuffer updates and encodes pointer/keyboard events. No password auth,
//! 32 bpp true colour, raw encoding only.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::TcpStream;

const RFB_VERSION: &[u8; 12] = b"RFB 003.008\n";

#[derive(Debug)]
pub enum VncError {
    Io(io::Error),
    Protocol(String),
}

impl fmt::Display for VncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VncError::Io(error) => write!(f, "VNC 网络错误：{error}"),
            VncError::Protocol(message) => write!(f, "VNC 协议错误：{message}"),
        }
    }
}

impl std::error::Error for VncError {}

impl From<io::Error> for VncError {
    fn from(error: io::Error) -> Self {
        VncError::Io(error)
    }
}

/// Pixel format the server uses (from ServerInit).
#[derive(Debug, Clone, Copy)]
struct PixelFormat {
    bits_per_pixel: u8,
    big_endian: bool,
    true_colour: bool,
    red_max: u16,
    green_max: u16,
    blue_max: u16,
    red_shift: u8,
    green_shift: u8,
    blue_shift: u8,
}

impl PixelFormat {
    fn parse(bytes: &[u8; 16]) -> Result<Self, VncError> {
        let format = PixelFormat {
            bits_per_pixel: bytes[0],
            big_endian: bytes[2] != 0,
            true_colour: bytes[3] != 0,
            red_max: u16::from_be_bytes([bytes[4], bytes[5]]),
            green_max: u16::from_be_bytes([bytes[6], bytes[7]]),
            blue_max: u16::from_be_bytes([bytes[8], bytes[9]]),
            red_shift: bytes[10],
            green_shift: bytes[11],
            blue_shift: bytes[12],
        };
        if !format.true_colour || !matches!(format.bits_per_pixel, 16 | 32) {
            return Err(VncError::Protocol(format!(
                "不支持的服务器像素格式：{} bpp true_colour={}",
                format.bits_per_pixel, format.true_colour
            )));
        }
        Ok(format)
    }

    fn decode(&self, data: &[u8], offset: usize) -> [u8; 4] {
        let value = if self.bits_per_pixel == 16 {
            let raw = [data[offset], data[offset + 1]];
            if self.big_endian {
                u16::from_be_bytes(raw) as u32
            } else {
                u16::from_le_bytes(raw) as u32
            }
        } else {
            let raw = [
                data[offset],
                data[offset + 1],
                data[offset + 2],
                data[offset + 3],
            ];
            if self.big_endian {
                u32::from_be_bytes(raw)
            } else {
                u32::from_le_bytes(raw)
            }
        };
        let channel = |shift: u8, max: u16| -> u8 {
            if max == 0 {
                0
            } else {
                (((value >> shift) & max as u32) * 255 / max as u32) as u8
            }
        };
        [
            channel(self.red_shift, self.red_max),
            channel(self.green_shift, self.green_max),
            channel(self.blue_shift, self.blue_max),
            255,
        ]
    }
}

/// A connected VNC client. `read_update` blocks until the server sends a
/// framebuffer update; get a second stream with [`VncClient::input`] for
/// pointer/keyboard events.
pub struct VncClient {
    reader: TcpStream,
    writer: TcpStream,
    width: u16,
    height: u16,
    name: String,
    pixels: Vec<u8>,
    format: PixelFormat,
    /// Whether the last `read_update` carried pixel changes.
    dirty: bool,
}

impl VncClient {
    /// Connects to `addr` (host:port), negotiates RFB 3.8 with no
    /// authentication and configures raw 32 bpp RGBA frames.
    pub fn connect(addr: &str) -> Result<Self, VncError> {
        let mut reader = TcpStream::connect(addr)?;
        reader.set_nodelay(true)?;
        let writer = reader.try_clone()?;

        let mut banner = [0u8; 12];
        reader.read_exact(&mut banner)?;
        if &banner != RFB_VERSION && !banner.starts_with(b"RFB 003.00") {
            return Err(VncError::Protocol(format!(
                "不支持的 VNC 版本：{}",
                String::from_utf8_lossy(&banner).trim()
            )));
        }
        if &banner != RFB_VERSION {
            return Err(VncError::Protocol(format!(
                "需要 RFB 3.8，服务器版本：{}",
                String::from_utf8_lossy(&banner).trim()
            )));
        }
        reader.write_all(RFB_VERSION)?;

        // Security types.
        let mut count = [0u8; 1];
        reader.read_exact(&mut count)?;
        if count[0] == 0 {
            let reason = read_reason(&mut reader)?;
            return Err(VncError::Protocol(format!("服务器拒绝连接：{reason}")));
        }
        let mut types = vec![0u8; count[0] as usize];
        reader.read_exact(&mut types)?;
        if !types.contains(&1) {
            return Err(VncError::Protocol(format!(
                "服务器不提供无密码认证（类型 {:?}）",
                types
            )));
        }
        reader.write_all(&[1])?;
        read_security_result(&mut reader)?;

        // ClientInit: shared session.
        reader.write_all(&[1])?;

        // ServerInit.
        let mut init = [0u8; 4];
        reader.read_exact(&mut init)?;
        let width = u16::from_be_bytes([init[0], init[1]]);
        let height = u16::from_be_bytes([init[2], init[3]]);
        // PIXEL_FORMAT is 16 bytes: 4 mode bytes, 6 max bytes, 3 shift bytes
        // and 3 padding bytes.
        let mut server_format = [0u8; 16];
        reader.read_exact(&mut server_format)?;
        let format = PixelFormat::parse(&server_format)?;
        let mut name_len = [0u8; 4];
        reader.read_exact(&mut name_len)?;
        let name_len = u32::from_be_bytes(name_len) as usize;
        let mut name = vec![0u8; name_len.min(4096)];
        reader.read_exact(&mut name)?;
        let name = String::from_utf8_lossy(&name).into_owned();

        let mut client = VncClient {
            reader,
            writer,
            width,
            height,
            name,
            pixels: vec![0u8; width as usize * height as usize * 4],
            format,
            dirty: false,
        };
        client.set_encodings()?;
        Ok(client)
    }

    fn set_encodings(&mut self) -> Result<(), VncError> {
        let mut message = Vec::with_capacity(12);
        message.extend_from_slice(&[2, 0]); // type 2, padding
        message.extend_from_slice(&2u16.to_be_bytes());
        message.extend_from_slice(&0i32.to_be_bytes()); // Raw
        message.extend_from_slice(&(-223i32).to_be_bytes()); // DesktopSize
        self.writer.write_all(&message)?;
        Ok(())
    }

    /// Asks for a framebuffer update of the whole screen.
    pub fn request_update(&mut self, incremental: bool) -> Result<(), VncError> {
        let mut message = [0u8; 10];
        message[0] = 3; // FramebufferUpdateRequest
        message[1] = u8::from(incremental);
        message[2..4].copy_from_slice(&0u16.to_be_bytes());
        message[4..6].copy_from_slice(&0u16.to_be_bytes());
        message[6..8].copy_from_slice(&self.width.to_be_bytes());
        message[8..10].copy_from_slice(&self.height.to_be_bytes());
        self.writer.write_all(&message)?;
        Ok(())
    }

    /// Reads one server message, applying framebuffer updates to `pixels`.
    /// Other server messages (bell, colour map, cut text) are consumed.
    pub fn read_update(&mut self) -> Result<(), VncError> {
        self.dirty = false;
        let mut message_type = [0u8; 1];
        self.reader.read_exact(&mut message_type)?;
        match message_type[0] {
            0 => {
                let mut header = [0u8; 3];
                self.reader.read_exact(&mut header)?;
                let count = u16::from_be_bytes([header[1], header[2]]);
                for _ in 0..count {
                    let mut rect = [0u8; 12];
                    self.reader.read_exact(&mut rect)?;
                    let x = u16::from_be_bytes([rect[0], rect[1]]);
                    let y = u16::from_be_bytes([rect[2], rect[3]]);
                    let w = u16::from_be_bytes([rect[4], rect[5]]);
                    let h = u16::from_be_bytes([rect[6], rect[7]]);
                    let encoding = i32::from_be_bytes([rect[8], rect[9], rect[10], rect[11]]);
                    match encoding {
                        0 => {
                            let bpp = (self.format.bits_per_pixel / 8) as usize;
                            let mut data = vec![0u8; w as usize * h as usize * bpp];
                            self.reader.read_exact(&mut data)?;
                            self.blit(x, y, w, h, &data);
                            self.dirty = true;
                        }
                        -223 => {
                            // DesktopSize pseudo-encoding: resize and clear.
                            self.width = w;
                            self.height = h;
                            self.pixels = vec![0u8; w as usize * h as usize * 4];
                            self.dirty = true;
                        }
                        other => {
                            return Err(VncError::Protocol(format!("不支持的编码 {other}")));
                        }
                    }
                }
            }
            1 => {
                // SetColourMapEntries.
                let mut header = [0u8; 5];
                self.reader.read_exact(&mut header)?;
                let count = u16::from_be_bytes([header[3], header[4]]);
                let mut body = vec![0u8; count as usize * 6];
                self.reader.read_exact(&mut body)?;
            }
            2 => {} // Bell
            3 => {
                // ServerCutText.
                let mut header = [0u8; 7];
                self.reader.read_exact(&mut header)?;
                let len = u32::from_be_bytes([header[3], header[4], header[5], header[6]]);
                let mut remaining = len as usize;
                let mut scratch = [0u8; 4096];
                while remaining > 0 {
                    let want = remaining.min(scratch.len());
                    self.reader.read_exact(&mut scratch[..want])?;
                    remaining -= want;
                }
            }
            other => {
                return Err(VncError::Protocol(format!("未知的服务器消息类型 {other}")));
            }
        }
        Ok(())
    }

    fn blit(&mut self, x: u16, y: u16, w: u16, h: u16, data: &[u8]) {
        let (fb_w, fb_h) = (self.width as usize, self.height as usize);
        let bytes_per_pixel = (self.format.bits_per_pixel / 8) as usize;
        for row in 0..h as usize {
            let dest_y = y as usize + row;
            if dest_y >= fb_h {
                break;
            }
            for col in 0..w as usize {
                let dest_x = x as usize + col;
                if dest_x >= fb_w {
                    break;
                }
                let src = (row * w as usize + col) * bytes_per_pixel;
                let rgba = self.format.decode(data, src);
                let dest = (dest_y * fb_w + dest_x) * 4;
                self.pixels[dest..dest + 4].copy_from_slice(&rgba);
            }
        }
    }

    /// Returns whether the last `read_update` changed pixels (or resized the
    /// framebuffer). Empty/auxiliary updates return false, letting the UI skip
    /// expensive full-frame redraws.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.dirty, false)
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// RGBA pixels, `width * height * 4` bytes.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// A second connection handle for sending input events.
    pub fn input(&self) -> io::Result<VncInput> {
        Ok(VncInput {
            writer: self.writer.try_clone()?,
        })
    }
}

/// Writer half used by the UI to send pointer and keyboard events.
pub struct VncInput {
    writer: TcpStream,
}

impl VncInput {
    /// Sends a pointer event. Button bits: 1 left, 2 middle, 4 right.
    pub fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> io::Result<()> {
        self.writer.write_all(&encode_pointer(x, y, buttons))
    }

    /// Sends a key press/release with an X11 keysym.
    pub fn key(&mut self, keysym: u32, down: bool) -> io::Result<()> {
        self.writer.write_all(&encode_key(keysym, down))
    }
}

/// RFB PointerEvent (type 5).
pub fn encode_pointer(x: u16, y: u16, buttons: u8) -> [u8; 6] {
    let mut message = [0u8; 6];
    message[0] = 5;
    message[1] = buttons;
    message[2..4].copy_from_slice(&x.to_be_bytes());
    message[4..6].copy_from_slice(&y.to_be_bytes());
    message
}

/// RFB KeyEvent (type 4).
pub fn encode_key(keysym: u32, down: bool) -> [u8; 8] {
    let mut message = [0u8; 8];
    message[0] = 4;
    message[1] = u8::from(down);
    message[4..8].copy_from_slice(&keysym.to_be_bytes());
    message
}

fn read_security_result(reader: &mut TcpStream) -> Result<(), VncError> {
    let mut result = [0u8; 4];
    reader.read_exact(&mut result)?;
    if u32::from_be_bytes(result) == 0 {
        Ok(())
    } else {
        Err(VncError::Protocol(format!(
            "认证失败：{}",
            read_reason(reader)?
        )))
    }
}

fn read_reason(reader: &mut TcpStream) -> Result<String, VncError> {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    let mut buf = vec![0u8; len.min(4096)];
    reader.read_exact(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_qemu_server_pixel_format() {
        // QEMU ServerInit: 32 bpp, little endian, R at 16, G at 8, B at 0.
        let bytes = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0];
        let format = PixelFormat::parse(&bytes).unwrap();
        assert_eq!(
            format.decode(&[0xff, 0xff, 0xff, 0x00], 0),
            [255, 255, 255, 255]
        );
        assert_eq!(
            format.decode(&[0xff, 0x00, 0x00, 0x00], 0),
            [0, 0, 255, 255]
        );
    }

    #[test]
    fn pointer_encoding_matches_rfb() {
        assert_eq!(
            encode_pointer(0x1234, 0xabcd, 1),
            [5, 1, 0x12, 0x34, 0xab, 0xcd]
        );
    }

    #[test]
    fn key_encoding_matches_rfb() {
        assert_eq!(encode_key(0xff0d, true), [4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
        assert_eq!(encode_key(0x61, false), [4, 0, 0, 0, 0, 0, 0, 0x61]);
    }

    #[test]
    fn handshake_against_qemu_gets_a_frame() {
        if !std::path::Path::new("/dev/kvm").exists() {
            return;
        }
        let Ok(version) = std::process::Command::new("qemu-system-x86_64")
            .arg("--version")
            .output()
        else {
            return;
        };
        if !version.status.success() {
            return;
        }

        // Find a free VNC display in 10..99 (port 5900+display).
        let mut display = None;
        for candidate in 10..99u16 {
            if std::net::TcpListener::bind(("127.0.0.1", 5900 + candidate)).is_ok() {
                display = Some(candidate);
                break;
            }
        }
        let Some(display) = display else {
            return;
        };

        let mut child = std::process::Command::new("qemu-system-x86_64")
            .args([
                "-machine",
                "q35,accel=kvm",
                "-m",
                "128",
                "-display",
                "none",
                "-monitor",
                "none",
                "-nodefaults",
                "-vga",
                "std",
                "-vnc",
                &format!("127.0.0.1:{display}"),
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();

        let addr = format!("127.0.0.1:{}", 5900 + display);
        let mut client = None;
        for _ in 0..100 {
            match VncClient::connect(&addr) {
                Ok(connection) => {
                    client = Some(connection);
                    break;
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        }
        let mut client = client.expect("could not connect to QEMU VNC");

        assert!(client.width() > 0 && client.height() > 0);
        client.request_update(false).unwrap();
        // QEMU can send an initial update before ours; read until a rectangle
        // has been painted.
        for _ in 0..3 {
            client.read_update().unwrap();
            if client.pixels().iter().any(|&byte| byte != 0) {
                break;
            }
        }
        let (w, h) = (client.width() as usize, client.height() as usize);
        assert_eq!(client.pixels().len(), w * h * 4);
        assert!(
            client.pixels().iter().any(|&byte| byte != 0),
            "no framebuffer content received"
        );

        let _ = child.kill();
        let _ = child.wait();
    }
}
