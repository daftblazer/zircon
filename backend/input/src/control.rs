//! The service's end of the local protocol ([`zircon_input::proto`]): a unix socket polled from
//! the service's one thread (no blocking: a slow client loses events, never holds up the pads).

use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use serde_json::Value;
use zircon_input::proto::{Event, Request};

/// A client that falls this far behind is dropped.
const MAX_BACKLOG: usize = 1 << 20;
/// A request line can't be longer than this.
const MAX_LINE: usize = 1 << 16;

pub struct Conn {
    pub id: u64,
    stream: UnixStream,
    rbuf: Vec<u8>,
    wbuf: Vec<u8>,
    /// Gets `pads`, `mouse`, `pointer` and `game` events.
    pub subscribed: bool,
    /// Gets `state` events of this player's pad.
    pub watch: Option<usize>,
    dead: bool,
}

/// What `poll` found.
pub enum Incoming {
    Request(u64, Request),
    /// A line that isn't a request.
    Bad(u64, String),
}

pub struct Server {
    listener: UnixListener,
    pub conns: Vec<Conn>,
    next_id: u64,
}

impl Server {
    /// Listens on `path` (a stale socket is replaced); anyone may connect.
    pub fn bind(path: &Path) -> io::Result<Server> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
        listener.set_nonblocking(true)?;
        Ok(Server {
            listener,
            conns: Vec::new(),
            next_id: 1,
        })
    }

    /// New connections, requests that arrived and unsent output; the ids of connections that
    /// closed come back as the second part.
    pub fn poll(&mut self) -> (Vec<Incoming>, Vec<u64>) {
        while let Ok((stream, _)) = self.listener.accept() {
            if stream.set_nonblocking(true).is_ok() {
                self.conns.push(Conn {
                    id: self.next_id,
                    stream,
                    rbuf: Vec::new(),
                    wbuf: Vec::new(),
                    subscribed: false,
                    watch: None,
                    dead: false,
                });
                self.next_id += 1;
            }
        }
        let mut incoming = Vec::new();
        for c in &mut self.conns {
            c.read(&mut incoming);
            c.flush();
        }
        let mut ended = Vec::new();
        self.conns.retain_mut(|c| {
            if c.dead {
                ended.push(c.id);
            }
            !c.dead
        });
        (incoming, ended)
    }

    pub fn conn(&mut self, id: u64) -> Option<&mut Conn> {
        self.conns.iter_mut().find(|c| c.id == id)
    }

    pub fn reply(&mut self, id: u64, v: &Value) {
        if let Some(c) = self.conn(id) {
            c.send(v);
        }
    }

    /// An event for every connection `to` picks.
    pub fn push(&mut self, ev: &Event, to: impl Fn(&Conn) -> bool) {
        let Ok(v) = serde_json::to_value(ev) else {
            return;
        };
        for c in self.conns.iter_mut().filter(|c| to(c)) {
            c.send(&v);
        }
    }
}

impl Conn {
    fn read(&mut self, incoming: &mut Vec<Incoming>) {
        let mut buf = [0u8; 4096];
        loop {
            match self.stream.read(&mut buf) {
                Ok(0) => {
                    self.dead = true;
                    break;
                }
                Ok(n) => self.rbuf.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.dead = true;
                    break;
                }
            }
        }
        while let Some(end) = self.rbuf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.rbuf.drain(..=end).collect();
            match serde_json::from_slice::<Request>(&line) {
                Ok(r) => incoming.push(Incoming::Request(self.id, r)),
                Err(e) => incoming.push(Incoming::Bad(self.id, e.to_string())),
            }
        }
        if self.rbuf.len() > MAX_LINE {
            self.dead = true;
        }
    }

    fn send(&mut self, v: &Value) {
        if self.dead {
            return;
        }
        let Ok(mut line) = serde_json::to_vec(v) else {
            return;
        };
        line.push(b'\n');
        self.wbuf.extend_from_slice(&line);
        self.flush();
    }

    fn flush(&mut self) {
        while !self.wbuf.is_empty() {
            match self.stream.write(&self.wbuf) {
                Ok(0) => break,
                Ok(n) => {
                    self.wbuf.drain(..n);
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.dead = true;
                    return;
                }
            }
        }
        if self.wbuf.len() > MAX_BACKLOG {
            self.dead = true;
        }
    }
}
