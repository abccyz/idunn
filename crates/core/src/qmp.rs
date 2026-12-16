// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal QEMU Machine Protocol client over a Unix socket.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;

#[cfg(unix)]
use std::os::unix::net::UnixStream;

use serde_json::{Value, json};

/// Transport to QEMU: a Unix socket on Unix hosts (preferred), or TCP.
enum Stream {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Stream {
    fn try_clone(&self) -> io::Result<Stream> {
        Ok(match self {
            #[cfg(unix)]
            Stream::Unix(stream) => Stream::Unix(stream.try_clone()?),
            Stream::Tcp(stream) => Stream::Tcp(stream.try_clone()?),
        })
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Stream::Unix(stream) => stream.read(buffer),
            Stream::Tcp(stream) => stream.read(buffer),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Stream::Unix(stream) => stream.write(buffer),
            Stream::Tcp(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Stream::Unix(stream) => stream.flush(),
            Stream::Tcp(stream) => stream.flush(),
        }
    }
}

pub struct Qmp {
    reader: BufReader<Stream>,
    writer: Stream,
}

impl Qmp {
    /// Connects over a Unix socket, reads the QMP greeting and negotiates
    /// capabilities. Only available on Unix platforms.
    pub fn connect(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            Self::handshake(Stream::Unix(UnixStream::connect(path)?))
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "QMP Unix socket 仅 Unix 平台支持，请使用 connect_tcp",
            ))
        }
    }

    /// Connects over TCP (`-qmp tcp:host:port,server=on,wait=off`).
    pub fn connect_tcp(address: &str) -> io::Result<Self> {
        Self::handshake(Stream::Tcp(TcpStream::connect(address)?))
    }

    fn handshake(stream: Stream) -> io::Result<Self> {
        let writer = stream.try_clone()?;
        let mut qmp = Qmp {
            reader: BufReader::new(stream),
            writer,
        };
        let _greeting = qmp.read_message()?;
        qmp.execute("qmp_capabilities", None)?;
        Ok(qmp)
    }

    /// Runs a QMP command and returns its `return` value.
    pub fn execute(&mut self, command: &str, arguments: Option<Value>) -> io::Result<Value> {
        let request = match arguments {
            Some(arguments) => json!({ "execute": command, "arguments": arguments }),
            None => json!({ "execute": command }),
        };
        let mut line = request.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes())?;
        self.writer.flush()?;
        loop {
            let message = self.read_message()?;
            if let Some(error) = message.get("error") {
                return Err(io::Error::other(error.to_string()));
            }
            if let Some(result) = message.get("return") {
                return Ok(result.clone());
            }
        }
    }

    fn read_message(&mut self) -> io::Result<Value> {
        loop {
            let mut line = String::new();
            if self.reader.read_line(&mut line)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "QMP connection closed",
                ));
            }
            let message: Value = serde_json::from_str(line.trim())
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            // Skip asynchronous events; callers wait for the reply.
            if message.get("event").is_some() {
                continue;
            }
            return Ok(message);
        }
    }

    /// The VM's run state, e.g. `running`, `paused` or `shutdown`.
    pub fn status(&mut self) -> io::Result<String> {
        let result = self.execute("query-status", None)?;
        Ok(result["status"].as_str().unwrap_or("unknown").to_string())
    }

    /// Runs an HMP command through QMP and returns its text output.
    pub fn human_monitor(&mut self, command: &str) -> io::Result<String> {
        let result = self.execute(
            "human-monitor-command",
            Some(json!({ "command-line": command })),
        )?;
        Ok(result.as_str().unwrap_or_default().to_string())
    }

    /// Pauses the VM (`stop`).
    pub fn stop(&mut self) -> io::Result<()> {
        self.execute("stop", None).map(|_| ())
    }

    /// Resumes a paused VM (`cont`).
    pub fn cont(&mut self) -> io::Result<()> {
        self.execute("cont", None).map(|_| ())
    }

    /// Deletes a disk-only internal snapshot from a block device.
    pub fn snapshot_internal_delete_sync(&mut self, device: &str, name: &str) -> io::Result<()> {
        self.execute(
            "blockdev-snapshot-delete-internal-sync",
            Some(json!({ "device": device, "name": name })),
        )
        .map(|_| ())
    }

    /// Creates a disk-only internal snapshot on a block device.
    pub fn snapshot_internal_sync(&mut self, device: &str, name: &str) -> io::Result<()> {
        self.execute(
            "blockdev-snapshot-internal-sync",
            Some(json!({ "device": device, "name": name })),
        )
        .map(|_| ())
    }

    pub fn quit(&mut self) -> io::Result<()> {
        self.execute("quit", None).map(|_| ())
    }
}
