//! Talking to the service from the launcher and the shell (blocking, small): see [`crate::proto`].

use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use serde_json::Value;

use crate::proto::{Event, Request, socket_path};

/// How long a request waits for the service. It answers in well under a millisecond; this only
/// bounds a wedged one so a game launch never hangs on it.
const TIMEOUT: Duration = Duration::from_millis(500);

fn connect() -> io::Result<UnixStream> {
    let s = UnixStream::connect(socket_path())?;
    s.set_read_timeout(Some(TIMEOUT))?;
    s.set_write_timeout(Some(TIMEOUT))?;
    Ok(s)
}

fn send(s: &mut UnixStream, req: &Request) -> io::Result<()> {
    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    s.write_all(&line)
}

/// The next reply line (`ok` present) on a connection, skipping event lines.
fn read_reply(r: &mut impl BufRead) -> io::Result<Value> {
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let v: Value = serde_json::from_str(&line)?;
        if v.get("ok").is_some() {
            return if v["ok"] == true {
                Ok(v)
            } else {
                Err(io::Error::other(
                    v["error"].as_str().unwrap_or("refused").to_string(),
                ))
            };
        }
    }
}

/// One request on a connection of its own; the reply's fields.
pub fn request(req: &Request) -> io::Result<Value> {
    let mut s = connect()?;
    send(&mut s, req)?;
    read_reply(&mut BufReader::new(s))
}

/// A running game as the service knows it: while this lives (and its connection is open) the
/// game's layout applies.
pub struct Lease {
    /// The game reads the real pads itself.
    pub passthrough: bool,
    _stream: UnixStream,
}

/// Tells the service that game `id` starts. `None` without a service (the game then gets the
/// default environment).
pub fn begin_game(id: &str) -> Option<Lease> {
    let mut s = connect().ok()?;
    send(
        &mut s,
        &Request::Game {
            id: Some(id.into()),
        },
    )
    .ok()?;
    let reply = read_reply(&mut BufReader::new(s.try_clone().ok()?)).ok()?;
    Some(Lease {
        passthrough: reply["passthrough"] == true,
        _stream: s,
    })
}

/// The sending half of an [`Events`] connection.
pub struct Sender(UnixStream);

impl Sender {
    pub fn send(&mut self, req: &Request) -> io::Result<()> {
        send(&mut self.0, req)
    }
}

/// A stream of the service's events.
pub struct Events {
    reader: BufReader<UnixStream>,
}

impl Events {
    /// Connects and sends `requests` (`Subscribe`, `Watch`...). Reads then block without a limit.
    pub fn connect(requests: &[Request]) -> io::Result<Events> {
        let mut s = connect()?;
        for r in requests {
            send(&mut s, r)?;
        }
        s.set_read_timeout(None)?;
        Ok(Events {
            reader: BufReader::new(s),
        })
    }

    /// Sends another request (a `Watch` for another player); its reply is skipped by `next`.
    pub fn send(&mut self, req: &Request) -> io::Result<()> {
        send(self.reader.get_mut(), req)
    }

    /// A second handle on the connection for sending from another thread.
    pub fn sender(&self) -> io::Result<Sender> {
        Ok(Sender(self.reader.get_ref().try_clone()?))
    }

    /// The next event (replies to the requests are skipped); an error when the service is gone.
    pub fn recv(&mut self) -> io::Result<Event> {
        loop {
            let mut line = String::new();
            if self.reader.read_line(&mut line)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if let Ok(e) = serde_json::from_str::<Event>(&line) {
                return Ok(e);
            }
        }
    }
}
